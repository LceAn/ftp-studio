"""FastAPI 管理 API。"""
from __future__ import annotations

import asyncio
import json
import os
import shutil
import time
from datetime import datetime
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException
from fastapi.responses import FileResponse, StreamingResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel

from .config import (
    AppConfig,
    CONFIG_PATH,
    Grant,
    Share,
    User,
    hash_password,
    new_user_id,
    normalize_permissions,
)
from .server import EventBus, FTPManager

WEB_DIR = Path(__file__).parent / "web"


class UserInput(BaseModel):
    username: str
    password: str | None = None
    disabled: bool = False
    description: str = ""


class GrantInput(BaseModel):
    user_id: str
    permissions: str = "elradfmw"


class ShareInput(BaseModel):
    name: str
    path: str
    enabled: bool = True
    description: str = ""
    grants: list[GrantInput] = []


class SettingsInput(BaseModel):
    server: dict[str, Any] | None = None
    ui: dict[str, Any] | None = None
    log_level: str | None = None


def create_app(cfg: AppConfig, manager: FTPManager, bus: EventBus) -> FastAPI:
    app = FastAPI(title="FTP Studio API", version="1.0.0")
    state = {"cfg": cfg, "manager": manager, "bus": bus}

    def save() -> None:
        cfg.save()
        # 告诉 watcher 这是我们自己写的，别误判为外部修改
        if _watch_config is not None:
            _watch_config.mark_saved()

    def _check_port_available(host: str, port: int) -> None:
        """保存前预检端口，避免保存了一个起不来的配置。"""
        import socket

        # 0.0.0.0 用本机地址探测；具体 IP 直接探测
        probe_host = "127.0.0.1" if host in ("0.0.0.0", "", "::") else host
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            # 不要 SO_REUSEADDR：Windows 上它会让 bind 放过已占用的端口，
            # 真正 listen 时才失败，预检就失去意义。
            try:
                s.bind((probe_host, port))
            except OSError as exc:
                raise HTTPException(
                    400,
                    f"端口 {port} 不可用（被占用或无权限）: {exc}。配置未保存。",
                ) from exc

    _last_good_endpoint: list[str | int] = [cfg.server.host, cfg.server.port]

    def apply_if_running() -> None:
        """配置变更后，若服务在跑则热重载；失败要让用户看见。"""
        if manager.running:
            fallback = (str(_last_good_endpoint[0]), int(_last_good_endpoint[1]))
            try:
                manager.restart(fallback=fallback)
            except HTTPException:
                raise
            except Exception as exc:
                # 回退后内存里的 endpoint 已恢复，写回文件保持一致
                cfg.server.host, cfg.server.port = fallback
                save()
                _watch_config.mark_saved()
                raise HTTPException(500, f"服务重启失败，已回退到 {fallback[1]} 端口；配置未变更: {exc}") from exc
        _last_good_endpoint[0], _last_good_endpoint[1] = cfg.server.host, cfg.server.port

    def reload_from_file() -> bool:
        """从磁盘重新加载配置并应用。返回是否真的变了。"""
        try:
            fresh = AppConfig.load(CONFIG_PATH)
        except Exception as exc:
            bus.publish("error", message=f"配置重载失败: {exc}")
            raise HTTPException(400, f"配置重载失败: {exc}") from exc
        old_hash = cfg.model_dump_json()
        new_hash = fresh.model_dump_json()
        if old_hash == new_hash:
            return False
        # 原地更新，保持外部持有的 cfg 引用有效
        cfg.server = fresh.server
        cfg.ui = fresh.ui
        cfg.users = fresh.users
        cfg.shares = fresh.shares
        cfg.log_level = fresh.log_level
        cfg.version = fresh.version
        apply_if_running()
        bus.publish("server", state="reloaded", message="配置已从文件重新加载")
        return True

    @app.on_event("startup")
    async def _startup() -> None:
        bus.bind_loop(asyncio.get_running_loop())
        _watch_config.start()

    @app.on_event("shutdown")
    async def _shutdown() -> None:
        _watch_config.stop()

    # 文件变更监听：外部改 config.json 时自动重载
    class _ConfigWatcher:
        def __init__(self) -> None:
            self._mtime = CONFIG_PATH.stat().st_mtime if CONFIG_PATH.exists() else 0
            self._last_save = 0.0  # 自己写文件时的时间戳，避免自触发
            self._task: asyncio.Task | None = None
            self._running = False

        def mark_saved(self) -> None:
            self._mtime = CONFIG_PATH.stat().st_mtime if CONFIG_PATH.exists() else 0
            self._last_save = time.time()

        def start(self) -> None:
            self._running = True
            self._task = asyncio.create_task(self._loop())

        def stop(self) -> None:
            self._running = False
            if self._task:
                self._task.cancel()

        async def _loop(self) -> None:
            import time as _t

            while self._running:
                await asyncio.sleep(1.0)
                if not CONFIG_PATH.exists():
                    continue
                mtime = CONFIG_PATH.stat().st_mtime
                if mtime == self._mtime:
                    continue
                self._mtime = mtime
                # 自己刚写的，跳过（给 1 秒窗口）
                if _t.time() - self._last_save < 1.5:
                    continue
                try:
                    changed = reload_from_file()
                    if changed:
                        bus.publish(
                            "server",
                            state="reloaded",
                            message="检测到 config.json 外部修改，已自动重载",
                        )
                except Exception as exc:
                    bus.publish("error", message=f"自动重载失败: {exc}")

    _watch_config = _ConfigWatcher()

    @app.get("/api/status")
    def status() -> dict[str, Any]:
        s = manager.snapshot()
        s["config_path"] = str(CONFIG_PATH)
        s["version"] = "1.0.0"
        return s

    @app.post("/api/server/start")
    def start_server() -> dict[str, Any]:
        if manager.running:
            return {"ok": True, "message": "服务已在运行"}
        try:
            manager.start()
        except Exception as exc:
            raise HTTPException(500, f"启动失败: {exc}") from exc
        return {"ok": True}

    @app.post("/api/server/stop")
    def stop_server() -> dict[str, Any]:
        manager.stop()
        return {"ok": True}

    @app.post("/api/server/restart")
    def restart_server() -> dict[str, Any]:
        try:
            manager.restart()
        except Exception as exc:
            raise HTTPException(500, f"重启失败: {exc}") from exc
        return {"ok": True}

    @app.post("/api/config/reload")
    def reload_config() -> dict[str, Any]:
        """手动从磁盘重新加载配置（改了 config.json 后用）。"""
        changed = reload_from_file()
        _watch_config.mark_saved()
        return {"ok": True, "changed": changed, "port": cfg.server.port}

    @app.get("/api/connections")
    def connections() -> list[dict[str, Any]]:
        return manager.connections()

    @app.get("/api/transfers")
    def transfers() -> list[dict[str, Any]]:
        import time

        now = time.time()
        return [
            t for t in manager.snapshot().get("transfers", [])
            if now - t.get("started_at", 0) < 120
        ]

    @app.get("/api/events")
    async def events():
        q = bus.subscribe()

        async def gen():
            try:
                yield "data: " + json.dumps({"type": "hello", "ts": ""}, ensure_ascii=False) + "\n\n"
                while True:
                    try:
                        ev = await asyncio.wait_for(q.get(), timeout=15)
                        yield "data: " + json.dumps(ev, ensure_ascii=False) + "\n\n"
                    except asyncio.TimeoutError:
                        yield ": keepalive\n\n"
            finally:
                bus.unsubscribe(q)

        return StreamingResponse(
            gen(),
            media_type="text/event-stream",
            headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
        )

    @app.get("/api/events/history")
    def event_history(limit: int = 100) -> list[dict[str, Any]]:
        return bus.history(limit)

    # --- FTP 账号映射（只读）---
    @app.get("/api/accounts")
    def list_accounts() -> list[dict[str, Any]]:
        """展示最终 FTP 登录名 → 目录 → 权限的映射。"""
        return [
            {k: v for k, v in a.items() if k != "password_hash"}
            for a in cfg.ftp_accounts()
        ]

    # --- 用户管理（只管身份）---
    def _user_view(u: User) -> dict[str, Any]:
        shares = [
            {"id": s.id, "name": s.name}
            for s in cfg.shares
            if any(g.user_id == u.id for g in s.grants)
        ]
        return {
            **{k: v for k, v in u.model_dump().items() if k not in ("password_hash", "salt")},
            "has_password": bool(u.password_hash),
            "shares": shares,
        }

    @app.get("/api/users")
    def list_users() -> list[dict[str, Any]]:
        return [_user_view(u) for u in cfg.users]

    @app.post("/api/users")
    def create_user(body: UserInput) -> dict[str, Any]:
        if any(u.username == body.username for u in cfg.users):
            raise HTTPException(400, "用户名已存在")
        if not body.password:
            raise HTTPException(400, "密码不能为空")
        digest, salt = hash_password(body.password)
        user = User(
            id=new_user_id(),
            username=body.username,
            password_hash=digest,
            salt=salt,
            disabled=body.disabled,
            description=body.description,
        )
        cfg.users.append(user)
        save()
        return {"ok": True, "id": user.id}

    @app.put("/api/users/{user_id}")
    def update_user(user_id: str, body: UserInput) -> dict[str, Any]:
        user = cfg.user(user_id)
        if not user:
            raise HTTPException(404, "用户不存在")
        if any(u.username == body.username and u.id != user_id for u in cfg.users):
            raise HTTPException(400, "用户名已存在")
        user.username = body.username
        user.disabled = body.disabled
        user.description = body.description
        if body.password:
            user.password_hash, user.salt = hash_password(body.password)
        save()
        apply_if_running()
        return {"ok": True}

    @app.delete("/api/users/{user_id}")
    def delete_user(user_id: str) -> dict[str, Any]:
        if not cfg.user(user_id):
            raise HTTPException(404, "用户不存在")
        cfg.users = [u for u in cfg.users if u.id != user_id]
        # 同时清理所有目录上对该账号的授权
        for s in cfg.shares:
            s.grants = [g for g in s.grants if g.user_id != user_id]
        save()
        apply_if_running()
        return {"ok": True}

    # --- 共享目录管理（主体）---
    @app.get("/api/shares")
    def list_shares() -> list[dict[str, Any]]:
        result = []
        for s in cfg.shares:
            grants = []
            for g in s.grants:
                user = cfg.user(g.user_id)
                grants.append(
                    {
                        "user_id": g.user_id,
                        "username": user.username if user else "(已删除账号)",
                        "permissions": g.permissions,
                    }
                )
            exists = os.path.isdir(s.path)
            result.append({**s.model_dump(), "grants": grants, "path_exists": exists})
        return result

    @app.post("/api/shares")
    def create_share(body: ShareInput) -> dict[str, Any]:
        if not body.path.strip():
            raise HTTPException(400, "路径不能为空")
        if not body.name.strip():
            raise HTTPException(400, "名称不能为空")
        if not os.path.isdir(body.path):
            raise HTTPException(400, "目录不存在")
        share = Share(
            id=new_user_id(),
            name=body.name.strip(),
            path=body.path,
            enabled=body.enabled,
            description=body.description,
            grants=[
                Grant(user_id=g.user_id, permissions=normalize_permissions(g.permissions))
                for g in body.grants
                if cfg.user(g.user_id)
            ],
        )
        cfg.shares.append(share)
        save()
        apply_if_running()
        return {"ok": True, "id": share.id}

    @app.put("/api/shares/{share_id}")
    def update_share(share_id: str, body: ShareInput) -> dict[str, Any]:
        share = cfg.share(share_id)
        if not share:
            raise HTTPException(404, "共享目录不存在")
        if not os.path.isdir(body.path):
            raise HTTPException(400, "目录不存在")
        share.name = body.name.strip()
        share.path = body.path
        share.enabled = body.enabled
        share.description = body.description
        share.grants = [
            Grant(user_id=g.user_id, permissions=normalize_permissions(g.permissions))
            for g in body.grants
            if cfg.user(g.user_id)
        ]
        save()
        apply_if_running()
        return {"ok": True}

    @app.delete("/api/shares/{share_id}")
    def delete_share(share_id: str) -> dict[str, Any]:
        if not cfg.share(share_id):
            raise HTTPException(404, "共享目录不存在")
        cfg.shares = [s for s in cfg.shares if s.id != share_id]
        save()
        apply_if_running()
        return {"ok": True}

    # --- 设置 ---
    @app.get("/api/settings")
    def get_settings() -> dict[str, Any]:
        return cfg.model_dump()

    @app.put("/api/settings")
    def put_settings(body: SettingsInput) -> dict[str, Any]:
        old_host, old_port = cfg.server.host, cfg.server.port
        new_host, new_port = old_host, old_port
        if body.server is not None:
            s = cfg.server.model_dump()
            s.update(body.server)
            validated = type(cfg.server).model_validate(s)
            new_host, new_port = validated.host, validated.port
        # 端口/host 变了才预检（没变时自己正占着，会误报）
        if (new_host, new_port) != (old_host, old_port):
            _check_port_available(new_host, new_port)
        if body.server is not None:
            cfg.server = type(cfg.server).model_validate(s)
        if body.ui is not None:
            u = cfg.ui.model_dump()
            u.update(body.ui)
            cfg.ui = type(cfg.ui).model_validate(u)
        if body.log_level is not None:
            cfg.log_level = body.log_level
        save()
        apply_if_running()
        return {"ok": True}

    # --- 目录浏览（供 UI 选择共享目录） ---
    def _drives() -> list[str]:
        import string

        return [f"{c}:\\" for c in string.ascii_uppercase if os.path.exists(f"{c}:\\")]

    @app.get("/api/fs/drives")
    def fs_drives() -> list[str]:
        return _drives()

    @app.get("/api/fs/list")
    def fs_list(path: str = "") -> dict[str, Any]:
        """列出目录内容。path 为空时返回盘符根目录列表。"""
        if not path:
            return {
                "current": "",
                "parent": None,
                "is_root": True,
                "drives": _drives(),
                "items": [],
            }
        try:
            p = Path(path)
        except Exception as exc:
            raise HTTPException(400, f"路径无效: {exc}") from exc
        if not p.exists():
            raise HTTPException(404, "目录不存在")
        if not p.is_dir():
            raise HTTPException(400, "这不是一个目录")
        try:
            items = []
            for x in p.iterdir():
                try:
                    items.append({"name": x.name, "path": str(x), "is_dir": x.is_dir()})
                except OSError:
                    continue
        except PermissionError as exc:
            raise HTTPException(403, f"没有权限访问此目录: {exc}") from exc
        # 目录在前、文件在后；同类按名称排序
        items.sort(key=lambda i: (not i["is_dir"], i["name"].lower()))
        # 盘符根的 parent 是自己 → 用哨兵让前端能退回「盘符选择」层
        parent = str(p.parent) if p.parent != p else "__DRIVES__"
        return {
            "current": str(p),
            "parent": parent,
            "is_root": parent == "__DRIVES__",
            "drives": _drives(),
            "items": items,
        }

    # --- 备份 / 恢复 ---
    @app.get("/api/backup")
    def backup():
        ts = datetime.now().strftime("%Y%m%d-%H%M%S")
        path = CONFIG_PATH.parent / f"config.backup-{ts}.json"
        shutil.copy2(CONFIG_PATH, path)
        return FileResponse(path, filename=path.name)

    @app.post("/api/restore")
    async def restore(file: Any) -> dict[str, Any]:
        # 由 UI 读取文件内容后以 JSON 提交，避免 multipart 依赖
        data = await file.json()
        try:
            new_cfg = AppConfig.model_validate(data)
        except Exception as exc:
            raise HTTPException(400, f"配置格式无效: {exc}") from exc
        new_cfg.save()
        cfg.server = new_cfg.server
        cfg.ui = new_cfg.ui
        cfg.users = new_cfg.users
        cfg.log_level = new_cfg.log_level
        apply_if_running()
        return {"ok": True}

    app.mount("/", StaticFiles(directory=WEB_DIR, html=True), name="web")
    return app
