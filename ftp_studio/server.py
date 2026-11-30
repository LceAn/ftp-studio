"""FTP 服务器管理：生命周期、认证钩子、实时事件与封禁。

pyftpdlib 是单线程异步架构，事件钩子在它自己的 IO 循环中触发。
事件通过 loop.call_soon_threadsafe 投递到 asyncio，供 SSE 推送。
"""
from __future__ import annotations

import asyncio
import ipaddress
import ssl
import threading
import time
from collections import defaultdict, deque
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Callable

from pyftpdlib.authorizers import AuthenticationFailed, DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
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

    def publish(self, kind: str, **data: Any) -> None:
        ev = Event(type=kind, ts=_now(), data=data)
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
        self.aliases: dict[str, str] = {}  # 带后缀账号 -> 原始用户 id
        for user in cfg.users:
            if user.disabled:
                continue
            dirs = [d for d in user.directories if d]
            if not dirs:
                continue
            for idx, directory in enumerate(dirs):
                name = user.username if idx == 0 else f"{user.username}_{idx + 1}"
                try:
                    self.add_user(
                        name,
                        user.password_hash,  # 占位，实际校验走 validate_authentication
                        directory,
                        perm=user.permissions,
                        msg_login=f"Welcome {user.username}",
                    )
                except Exception as exc:
                    self.manager.bus.publish(
                        "error",
                        message=f"账号 {name} 的目录 {directory} 无法加载: {exc}",
                    )
                    continue
                # 只有 add_user 成功才登记 alias，避免认证通过却拿不到 home 目录
                self.aliases[name] = user.id

    def validate_authentication(self, username: str, password: str, handler: Any) -> None:
        uid = self.aliases.get(username)
        if not uid:
            raise AuthenticationFailed("用户不存在")
        user = next((u for u in self.cfg.users if u.id == uid), None)
        if not user or user.disabled:
            raise AuthenticationFailed("用户已禁用")
        if not verify_password(password, user):
            raise AuthenticationFailed("密码错误")


class StudioHandler(FTPHandler):
    manager: "FTPManager"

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

    def on_cmd(self, cmd: str, arg: str) -> None:
        self.manager.on_command(self, cmd, arg)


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
                self.respond("500 PORT/EPRT 已被服务器禁用")

            handler.handle_PORT = deny_port
            handler.handle_EPRT = deny_port

        if cfg.tls_enabled and cfg.tls_cert and cfg.tls_key:
            import os

            if os.path.exists(cfg.tls_cert) and os.path.exists(cfg.tls_key):
                ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                ctx.load_cert_chain(cfg.tls_cert, cfg.tls_key)
                handler.ssl_context = ctx
                handler.auth_protected("/")
            else:
                self.bus.publish("warning", message="TLS 证书/密钥路径不存在，已跳过 FTPS")

        handler.manager = self

    def start(self) -> None:
        if self.running:
            return
        cfg = self.cfg.server
        self._setup_handler()
        try:
            self.server = FTPServer((cfg.host, cfg.port), self._handler_cls)
        except OSError as exc:
            self.server = None
            self.bus.publish("error", message=f"启动失败: {exc}")
            raise
        self.server.max_connections = cfg.max_connections or 0
        self.server.max_connections_per_ip = cfg.max_connections_per_ip or 0
        self.stats["started_at"] = time.time()
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True, name="ftp-server")
        self._thread.start()
        self.bus.publish("server", state="running", message=f"FTP 服务已启动 {cfg.host}:{cfg.port}")

    def stop(self) -> None:
        if not self.running:
            return
        server = self.server
        self.server = None
        try:
            server.close_all()
        except Exception:
            pass
        self.bus.publish("server", state="stopped", message="FTP 服务已停止")
        self.stats["started_at"] = None

    def restart(self) -> None:
        self.stop()
        self.start()

    # --- 事件钩子 ---
    def on_connect(self, handler: Any) -> None:
        ip = handler.remote_ip
        if self.is_banned(ip):
            self.bus.publish("security", ip=ip, message=f"已封禁 IP {ip} 尝试连接")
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

    def on_transfer(self, handler: Any, kind: str, file: str) -> None:
        size = getattr(handler, "bytes_transferred", 0) or 0
        if kind == "upload":
            self.stats["bytes_in"] += size
            self.stats["files_in"] += 1
        else:
            self.stats["bytes_out"] += size
            self.stats["files_out"] += 1
        self.bus.publish("transfer", kind=kind, file=file, ip=handler.remote_ip, size=size)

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
            for c in self._connections.values()
        ]

    def snapshot(self) -> dict[str, Any]:
        uptime = None
        if self.stats["started_at"]:
            uptime = round(time.time() - self.stats["started_at"], 1)
        return {
            "running": self.running,
            "uptime": uptime,
            "connections": len(self._connections),
            "stats": {**self.stats, "banned_ips": len(self._banned)},
            "banned": [
                {"ip": ip, "until": datetime.fromtimestamp(ts).strftime("%H:%M:%S")}
                for ip, ts in self._banned.items()
                if ts > time.time()
            ],
        }
