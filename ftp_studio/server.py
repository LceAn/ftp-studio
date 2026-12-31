"""FTP 服务器管理：生命周期、认证钩子、实时事件与封禁。

pyftpdlib 是单线程异步架构，事件钩子在它自己的 IO 循环中触发。
事件通过 loop.call_soon_threadsafe 投递到 asyncio，供 SSE 推送。
"""
from __future__ import annotations

import asyncio
import ipaddress
import threading
import time
from collections import defaultdict, deque
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Callable

from pyftpdlib.authorizers import AuthenticationFailed, DummyAuthorizer
from pyftpdlib.handlers import DTPHandler, FTPHandler
from pyftpdlib.ioloop import IOLoop
from pyftpdlib.servers import FTPServer

from .config import AppConfig, User, verify_password


@dataclass
class Event:
    type: str
    ts: str
    data: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {"type": self.type, "ts": self.ts, **self.data}


def _now() -> str:
    return datetime.now().strftime("%H:%M:%S")


class EventBus:
    """线程安全的发布 / 异步订阅。"""

    def __init__(self) -> None:
        self._subs: list[asyncio.Queue] = []
        self._loop: asyncio.AbstractEventLoop | None = None
        self._history: deque[Event] = deque(maxlen=500)
        self._lock = threading.Lock()

    def bind_loop(self, loop: asyncio.AbstractEventLoop) -> None:
        self._loop = loop

    def publish(self, event_type: str, **data: Any) -> None:
        ev = Event(type=event_type, ts=_now(), data=data)
        with self._lock:
            self._history.append(ev)
            subs = list(self._subs)
        if self._loop and not self._loop.is_closed():
            for q in subs:
                self._loop.call_soon_threadsafe(self._put, q, ev)

    @staticmethod
    def _put(q: asyncio.Queue, ev: Event) -> None:
        try:
            q.put_nowait(ev.to_dict())
        except asyncio.QueueFull:
            pass

    def subscribe(self) -> asyncio.Queue:
        q: asyncio.Queue = asyncio.Queue(maxsize=200)
        for ev in list(self._history)[-100:]:
            try:
                q.put_nowait(ev.to_dict())
            except asyncio.QueueFull:
                break
        self._subs.append(q)
        return q

    def unsubscribe(self, q: asyncio.Queue) -> None:
        with self._lock:
            if q in self._subs:
                self._subs.remove(q)

    def history(self, limit: int = 100) -> list[dict[str, Any]]:
        return [e.to_dict() for e in list(self._history)[-limit:]]


class StudioAuthorizer(DummyAuthorizer):
    """支持 PBKDF2 密码、多目录映射、失败封禁。"""

    def __init__(self, cfg: AppConfig, manager: "FTPManager") -> None:
        super().__init__()
        self.cfg = cfg
        self.manager = manager
        self.aliases: dict[str, str] = {}  # ftp 登录名 -> 原始用户 id
        # 以「目录 × 账号」授权为准展开账号
        for account in cfg.ftp_accounts():
            name = account["ftp_username"]
            if name in self.aliases:
                continue
            try:
                self.add_user(
                    name,
                    account["password_hash"],  # 占位，实际校验走 validate_authentication
                    account["path"],
                    perm=account["permissions"],
                    msg_login=f"Welcome {account['username']}",
                )
            except Exception as exc:
                self.manager.bus.publish(
                    "error",
                    message=f"账号 {name} 的目录 {account['path']} 无法加载: {exc}",
                )
                continue
            # 只有 add_user 成功才登记 alias，避免认证通过却拿不到 home 目录
            self.aliases[name] = account["user_id"]

    def validate_authentication(self, username: str, password: str, handler: Any) -> None:
        uid = self.aliases.get(username)
        if not uid:
            raise AuthenticationFailed("用户不存在")
        user = self.cfg.user(uid)
        if not user or user.disabled:
            raise AuthenticationFailed("用户已禁用")
        if not verify_password(password, user):
            raise AuthenticationFailed("密码错误")


class StudioDTP(DTPHandler):
    """在数据通道上采样传输进度。

    pyftpdlib 是事件驱动的单线程模型：上传时 handle_read() 每次读一块，
    下载时 initiate_send() 每次发一块。我们在这两个入口累加字节数，
    按固定间隔向 EventBus 推进度事件，避免每条数据都发事件刷屏。
    """

    PROGRESS_INTERVAL = 0.08  # 秒，80ms 刷新对 UI 足够流畅

    def _report(self, direction: str) -> None:
        handler = self.cmd_channel
        manager = getattr(handler, "manager", None)
        if manager is None:
            return
        now = time.monotonic()
        if now - getattr(self, "_last_report", 0) < self.PROGRESS_INTERVAL:
            return
        self._last_report = now
        transferred = (
            self.tot_bytes_received if direction == "upload" else self.tot_bytes_sent
        )
        total = getattr(handler, "_transfer_total", 0) or 0
        manager.on_progress(handler, direction, transferred, total)

    def handle_read(self) -> None:
        super().handle_read()
        self._report("upload")

    # pyftpdlib 2.0 把 handle_read_event 在类定义时绑定到 handle_read，
    # 直接覆写 handle_read 不会生效，必须同步覆写这个别名。
    handle_read_event = handle_read

    def initiate_send(self) -> None:
        super().initiate_send()
        self._report("download")

    def handle_close(self) -> None:
        # 传输结束时补发一次 100%（或实际字节数），让前端进度条收尾
        try:
            handler = self.cmd_channel
            manager = getattr(handler, "manager", None)
            if manager is not None:
                direction = "upload" if self.receive else "download"
                total = getattr(handler, "_transfer_total", 0) or 0
                transferred = (
                    self.tot_bytes_received
                    if direction == "upload"
                    else self.tot_bytes_sent
                )
                manager.on_progress(
                    handler, direction, transferred, total, done=True
                )
        finally:
            super().handle_close()


class StudioHandler(FTPHandler):
    manager: "FTPManager"
    dtp_handler = StudioDTP

    def on_connect(self) -> None:
        self.manager.on_connect(self)

    def on_disconnect(self) -> None:
        self.manager.on_disconnect(self)

    def on_login(self, username: str) -> None:
        self.manager.on_login(self, username, ok=True)

    def on_login_failed(self, username: str, password: str) -> None:
        self.manager.on_login(self, username, ok=False)

    def on_logout(self, username: str) -> None:
        self.manager.on_logout(self, username)

    def on_file_sent(self, file: str) -> None:
        self.manager.on_transfer(self, "download", file)

    def on_file_received(self, file: str) -> None:
        self.manager.on_transfer(self, "upload", file)

    def on_incomplete_file_received(self, file: str) -> None:
        self.manager.on_transfer(self, "upload_incomplete", file)

    def on_incomplete_file_sent(self, file: str) -> None:
        self.manager.on_transfer(self, "download_incomplete", file)

    def on_cmd(self, cmd: str, arg: str) -> None:
        self.manager.on_command(self, cmd, arg)

    # --- 传输大小追踪 ---
    def ftp_ALLO(self, line: str) -> None:
        """客户端声明即将上传的字节数（FileZilla 等会发）。"""
        try:
            self._transfer_total = int(line.strip())
        except (ValueError, AttributeError):
            self._transfer_total = 0
        super().ftp_ALLO(line)

    def ftp_STOR(self, file: str, mode: str = "w") -> None:
        # STOR 时 ALLO 可能没发过，用 0 表示未知，进度条显示已传字节
        if not getattr(self, "_transfer_total", 0):
            self._transfer_total = 0
        self._transfer_file = file
        return super().ftp_STOR(file, mode)

    def ftp_RETR(self, file: str):
        """下载时从文件系统取大小，进度条能给出百分比。"""
        try:
            self._transfer_total = int(self.fs.getsize(file))
        except Exception:
            self._transfer_total = 0
        self._transfer_file = file
        return super().ftp_RETR(file)

    def log_transfer(
        self, cmd: str, filename: str, receive: bool,
        completed: bool, elapsed: float, bytes: int,
    ) -> None:
        """pyftpdlib 2.0 传输完成回调，bytes 是准确字节数。"""
        self._last_transfer_bytes = bytes
        super().log_transfer(cmd, filename, receive, completed, elapsed, bytes)


class FTPManager:
    def __init__(self, cfg: AppConfig, bus: EventBus) -> None:
        self.cfg = cfg
        self.bus = bus
        self.server: FTPServer | None = None
        self._thread: threading.Thread | None = None
        self._handler_cls: type[StudioHandler] | None = None
        self._failures: dict[str, list[float]] = defaultdict(list)
        self._banned: dict[str, float] = {}
        self._connections: dict[int, dict[str, Any]] = {}
        self._transfers: dict[int, dict[str, Any]] = {}  # 活跃传输，key = handler id
        self.stats: dict[str, Any] = {
            "started_at": None,
            "bytes_in": 0,
            "bytes_out": 0,
            "files_in": 0,
            "files_out": 0,
            "failed_logins": 0,
            "banned_ips": 0,
        }

    @property
    def running(self) -> bool:
        return self.server is not None

    def _is_local(self, ip: str) -> bool:
        try:
            addr = ipaddress.ip_address(ip)
            return addr.is_loopback or addr.is_private or addr.is_link_local
        except ValueError:
            return False

    def is_banned(self, ip: str) -> bool:
        until = self._banned.get(ip)
        if until is None:
            return False
        if time.time() > until:
            self._banned.pop(ip, None)
            return False
        return True

    def _setup_handler(self) -> None:
        cfg = self.cfg.server
        authorizer = StudioAuthorizer(self.cfg, self)

        handler = type(
            "RuntimeFTPHandler",
            (StudioHandler,),
            {
                "authorizer": authorizer,
                "timeout": cfg.idle_timeout or 300,
                "banner": cfg.banner,
                "use_gmt_for_mdtm": True,
            },
        )
        self._handler_cls = handler

        if cfg.passive_ports:
            try:
                start, end = cfg.passive_ports.split("-", 1)
                handler.passive_ports = range(int(start), int(end) + 1)
            except (ValueError, TypeError):
                self.bus.publish("warning", message=f"被动端口段格式错误: {cfg.passive_ports}")

        if not cfg.active_mode:
            def deny_port(self, line: str) -> None:
                self.respond("502 Active mode disabled.")

            handler.ftp_PORT = deny_port
            handler.ftp_EPRT = deny_port

        if cfg.tls_enabled:
            if not (cfg.tls_cert and cfg.tls_key):
                raise ValueError("启用 FTPS 需要证书和私钥")
            try:
                from pyftpdlib.handlers import TLS_FTPHandler
                from OpenSSL import SSL
            except ImportError as exc:
                raise RuntimeError("FTPS 需要 pyOpenSSL，请更新 requirements.txt 中的依赖") from exc

            # 保留 Studio 事件钩子，控制和数据通道均由库的 TLS 实现接管。
            class SecureTransfer(TLS_FTPHandler.dtp_handler, StudioDTP):
                pass

            class SecureHandler(handler, TLS_FTPHandler):
                dtp_handler = SecureTransfer
                certfile = cfg.tls_cert
                keyfile = cfg.tls_key
                tls_control_required = True
                tls_data_required = True

            try:
                context = SecureHandler.get_ssl_context()
                context.check_privatekey()
                context.set_min_proto_version(SSL.TLS1_2_VERSION)
            except Exception as exc:
                raise ValueError("FTPS 证书或私钥未能加载，请检查文件和配对关系") from exc
            handler = SecureHandler
            self._handler_cls = handler

        handler.manager = self

    def start(self) -> None:
        if self.running:
            return
        cfg = self.cfg.server
        self._setup_handler()
        loop = IOLoop.factory()
        try:
            server = FTPServer((cfg.host, cfg.port), self._handler_cls, ioloop=loop)
        except Exception as exc:
            loop.close()
            self.bus.publish("error", message=f"启动失败: {exc}")
            raise
        server.max_cons = cfg.max_connections
        server.max_cons_per_ip = cfg.max_connections_per_ip
        stop = threading.Event()

        def serve() -> None:
            try:
                while not stop.is_set():
                    loop.loop(timeout=0.2, blocking=False)
            finally:
                server.close_all()
                if self.server is server:
                    self.server = None

        self.server = server
        self._stop = stop
        self._thread = threading.Thread(target=serve, daemon=True, name="ftp-server")
        try:
            self._thread.start()
        except Exception:
            self.server = None
            server.close_all()
            raise
        self.stats["started_at"] = time.time()
        self.bus.publish("server", state="running", message=f"FTP 服务已启动 {cfg.host}:{cfg.port}")

    def stop(self) -> None:
        if not self.running:
            return
        # 由轮询线程释放套接字，避免快速重启时旧循环接手新监听器。
        self._stop.set()
        if self._thread and self._thread is not threading.current_thread():
            self._thread.join(timeout=5)
            if self._thread.is_alive():
                raise RuntimeError("FTP 服务仍在停止，请稍后重试")
        self._thread = None
        self._transfers.clear()
        self._connections.clear()
        self.bus.publish("server", state="stopped", message="FTP 服务已停止")
        self.stats["started_at"] = None

    def restart(self, fallback: tuple[str, int] | None = None) -> None:
        """重启服务。新配置起不来时自动回退到旧端口，避免服务彻底停摆。

        fallback: (host, port)，由调用方在改配置前记下旧值传入。
        """
        was_running = self.running
        self.stop()
        try:
            self.start()
        except Exception:
            if was_running and fallback:
                try:
                    self.cfg.server.host, self.cfg.server.port = fallback
                    self.start()
                    self.bus.publish(
                        "error",
                        message=f"新配置无法启动，已回退到 {fallback[0]}:{fallback[1]}",
                    )
                except Exception as exc:
                    self.bus.publish("error", message=f"回退也失败: {exc}")
            raise

    # --- 事件钩子 ---
    def on_connect(self, handler: Any) -> None:
        ip = handler.remote_ip
        if self.is_banned(ip):
            self.bus.publish("security", ip=ip, message=f"已封禁 IP {ip} 尝试连接")
            handler.respond("421 Too many failed logins.")
            handler.close_when_done()
            return
        self._connections[id(handler)] = {
            "id": id(handler),
            "ip": ip,
            "user": None,
            "connected_at": time.time(),
            "command": "-",
        }
        self.bus.publish("connect", ip=ip)

    def on_disconnect(self, handler: Any) -> None:
        self._connections.pop(id(handler), None)
        self.bus.publish("disconnect", ip=handler.remote_ip)

    def on_login(self, handler: Any, username: str, ok: bool) -> None:
        info = self._connections.get(id(handler))
        if info is not None:
            info["user"] = username
        if ok:
            self._failures.pop(handler.remote_ip, None)
        self.bus.publish("login" if ok else "login_failed", user=username, ip=handler.remote_ip, ok=ok)
        if not ok:
            self._record_failure(handler.remote_ip)

    def on_logout(self, handler: Any, username: str) -> None:
        self.bus.publish("logout", user=username, ip=handler.remote_ip)

    def _record_failure(self, ip: str) -> None:
        if self._is_local(ip):
            return
        self.stats["failed_logins"] += 1
        now = time.time()
        attempts = [t for t in self._failures[ip] if now - t < 300]
        attempts.append(now)
        self._failures[ip] = attempts
        if len(attempts) >= 5:
            self._banned[ip] = now + 900
            self.stats["banned_ips"] = len(self._banned)
            self.bus.publish("security", ip=ip, message=f"IP {ip} 连续登录失败 5 次，封禁 15 分钟")

    def on_progress(
        self,
        handler: Any,
        direction: str,
        transferred: int,
        total: int,
        done: bool = False,
    ) -> None:
        """DTP 数据块采样回调，节流后推送给前端。"""
        # 清理异常断开遗留的僵死记录（客户端断连时 done 可能丢失）
        now0 = time.time()
        stale = [
            k for k, t in self._transfers.items()
            if now0 - t.get("_last_time", t.get("started_at", 0)) > 120
        ]
        for k in stale:
            self._transfers.pop(k, None)

        key = id(handler)
        info = self._transfers.setdefault(
            key,
            {
                "id": key,
                "user": getattr(handler, "username", "") or "",
                "ip": handler.remote_ip,
                "direction": direction,
                "file": getattr(handler, "_transfer_file", "") or "",
                "started_at": time.time(),
                "_last_bytes": 0,
                "_last_time": time.time(),
                "_speed_history": [],
            },
        )
        now = time.time()
        delta_bytes = max(transferred - info["_last_bytes"], 0)
        delta_time = max(now - info["_last_time"], 0.001)
        info["_last_bytes"] = transferred
        info["_last_time"] = now
        # 滑动平均：避免第一帧瞬时值爆表，也平滑网络抖动
        instant = delta_bytes / delta_time
        history = info["_speed_history"]
        history.append(instant)
        if len(history) > 5:
            history.pop(0)
        info["speed"] = round(sum(history) / len(history), 1)
        info["transferred"] = transferred
        info["total"] = total
        elapsed = max(now - info["started_at"], 0.001)
        if total > 0:
            info["percent"] = min(round(transferred / total * 100, 1), 100.0)
        else:
            info["percent"] = 0.0  # 总大小未知，前端走不确定进度条

        public = {k: v for k, v in info.items() if not k.startswith("_")}
        self.bus.publish(
            "progress",
            transfer={
                **public,
                "duration": round(elapsed, 1),
                "done": done,
            },
        )
        if done:
            self._transfers.pop(key, None)

    def on_transfer(self, handler: Any, kind: str, file: str) -> None:
        size = getattr(handler, "_last_transfer_bytes", 0) or 0
        if kind == "upload":
            self.stats["bytes_in"] += size
            self.stats["files_in"] += 1
        elif kind == "download":
            self.stats["bytes_out"] += size
            self.stats["files_out"] += 1
        self.bus.publish("transfer", kind=kind, file=file, ip=handler.remote_ip, size=size)
        # 传输完成回调后清理进度状态
        self._transfers.pop(id(handler), None)

    def on_command(self, handler: Any, cmd: str, arg: str) -> None:
        info = self._connections.get(id(handler))
        if info is not None:
            info["command"] = cmd

    def connections(self) -> list[dict[str, Any]]:
        now = time.time()
        return [
            {
                **c,
                "duration": round(now - c["connected_at"], 1),
            }
            for c in list(self._connections.values())
        ]

    def snapshot(self) -> dict[str, Any]:
        active_bans = {ip: ts for ip, ts in self._banned.copy().items() if ts > time.time()}
        uptime = None
        if self.stats["started_at"]:
            uptime = round(time.time() - self.stats["started_at"], 1)
        return {
            "running": self.running,
            "uptime": uptime,
            "connections": len(self._connections),
            "transfers": list(self._transfers.values()),
            "stats": {**self.stats, "banned_ips": len(active_bans)},
            "banned": [
                {"ip": ip, "until": datetime.fromtimestamp(ts).strftime("%H:%M:%S")}
                for ip, ts in active_bans.items()
            ],
        }
