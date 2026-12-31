"""FastAPI 管理 API。"""
from __future__ import annotations

import asyncio
import json
import os
from contextlib import asynccontextmanager, suppress
from functools import wraps
import time
from datetime import datetime
from pathlib import Path
from typing import Any

from fastapi import FastAPI, HTTPException, Response
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse, StreamingResponse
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
from .recovery import ApplyError, ConfigConflict, ConfigStore, summary
from .config import ConfigError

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


def create_app(
    cfg: AppConfig, manager: FTPManager, bus: EventBus, *, config_path: Path = CONFIG_PATH
) -> FastAPI:
    store = ConfigStore(config_path, cfg, manager)

    def serialized(fn):
        @wraps(fn)
        def execute(*args, **kwargs):
            with store.lock:
                try:
                    return fn(*args, **kwargs)
                except ConfigConflict as exc:
                    raise HTTPException(409, str(exc)) from exc
                except ConfigError as exc:
                    raise HTTPException(400, str(exc)) from exc
                except ValueError as exc:
                    raise HTTPException(400, "设置无效，请检查端口、账号和权限") from exc
                except ApplyError as exc:
                    raise HTTPException(500, str(exc)) from exc
                except OSError as exc:
                    raise HTTPException(500, "无法读写配置，请检查目录和文件权限") from exc
        return execute

    async def watch():
        while True:
            await asyncio.sleep(1)
            try:
                if await asyncio.to_thread(store.reload):
                    bus.publish("server", state="reloaded", message="已应用外部配置")
            except (ConfigError, ConfigConflict, ApplyError) as exc:
                bus.publish("error", message=str(exc))
            except OSError:
                bus.publish("error", message="外部配置读取失败，请检查文件权限")

    @asynccontextmanager
    async def lifespan(app):
        bus.bind_loop(asyncio.get_running_loop())
        watcher = asyncio.create_task(watch())
        try:
            yield
        finally:
            watcher.cancel()
            with suppress(asyncio.CancelledError):
                await watcher

    app = FastAPI(title="FTP Studio API", version="1.0.0", lifespan=lifespan)

    @app.exception_handler(RequestValidationError)
    async def invalid_request(request, exc):
        # 不把原始备份或登录字段回送给浏览器。
        return JSONResponse({"detail": "请求格式无效，请检查输入字段"}, status_code=422)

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

    @app.get("/api/status")
    @serialized
    def status() -> dict[str, Any]:
        s = manager.snapshot()
        s["config_path"] = str(config_path)
        s["version"] = "1.0.0"
        return s

    @app.post("/api/server/start")
    @serialized
    def start_server() -> dict[str, Any]:
        if manager.running:
            return {"ok": True, "message": "服务已在运行"}
        try:
            manager.start()
        except Exception as exc:
            raise HTTPException(500, f"启动失败: {exc}") from exc
        return {"ok": True}

    @app.post("/api/server/stop")
    @serialized
    def stop_server() -> dict[str, Any]:
        manager.stop()
        return {"ok": True}

    @app.post("/api/server/restart")
    @serialized
    def restart_server() -> dict[str, Any]:
        try:
            manager.restart()
        except Exception as exc:
            raise HTTPException(500, f"重启失败: {exc}") from exc
        return {"ok": True}

    @app.post("/api/config/reload")
    @serialized
    def reload_config() -> dict[str, Any]:
        """手动从磁盘重新加载配置（改了 config.json 后用）。"""
        changed = store.reload(manual=True)
        if changed:
            bus.publish("server", state="reloaded", message="已从文件重新加载配置")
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
    @serialized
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
    @serialized
    def list_users() -> list[dict[str, Any]]:
        return [_user_view(u) for u in cfg.users]

    @app.post("/api/users")
    @serialized
    def create_user(body: UserInput) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
        if any(u.username == body.username for u in draft.users):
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
        draft.users.append(user)
        store.apply(draft)
        return {"ok": True, "id": user.id}

    @app.put("/api/users/{user_id}")
    @serialized
    def update_user(user_id: str, body: UserInput) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
        user = draft.user(user_id)
        if not user:
            raise HTTPException(404, "用户不存在")
        if any(u.username == body.username and u.id != user_id for u in draft.users):
            raise HTTPException(400, "用户名已存在")
        user.username = body.username
        user.disabled = body.disabled
        user.description = body.description
        if body.password:
            user.password_hash, user.salt = hash_password(body.password)
        store.apply(draft)
        return {"ok": True}

    @app.delete("/api/users/{user_id}")
    @serialized
    def delete_user(user_id: str) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
        if not draft.user(user_id):
            raise HTTPException(404, "用户不存在")
        draft.users = [u for u in draft.users if u.id != user_id]
        # 同时清理所有目录上对该账号的授权
        for s in draft.shares:
            s.grants = [g for g in s.grants if g.user_id != user_id]
        store.apply(draft)
        return {"ok": True}

    # --- 共享目录管理（主体）---
    @app.get("/api/shares")
    @serialized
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
    @serialized
    def create_share(body: ShareInput) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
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
            ],
        )
        draft.shares.append(share)
        store.apply(draft)
        return {"ok": True, "id": share.id}

    @app.put("/api/shares/{share_id}")
    @serialized
    def update_share(share_id: str, body: ShareInput) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
        share = draft.share(share_id)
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
        ]
        store.apply(draft)
        return {"ok": True}

    @app.delete("/api/shares/{share_id}")
    @serialized
    def delete_share(share_id: str) -> dict[str, Any]:
        draft = cfg.model_copy(deep=True)
        if not draft.share(share_id):
            raise HTTPException(404, "共享目录不存在")
        draft.shares = [s for s in draft.shares if s.id != share_id]
        store.apply(draft)
        return {"ok": True}

    # --- 设置 ---
    @app.get("/api/settings")
    @serialized
    def get_settings() -> dict[str, Any]:
        return cfg.model_dump(include={"version", "server", "ui", "log_level"})

    @app.put("/api/settings")
    @serialized
    def put_settings(body: SettingsInput) -> dict[str, Any]:
        values = cfg.model_dump()
        for section in ("server", "ui"):
            patch = getattr(body, section)
            if patch is not None:
                values[section].update(patch)
        if body.log_level is not None:
            values["log_level"] = body.log_level
        candidate = AppConfig.from_data(values)
        if (candidate.server.host, candidate.server.port) != (cfg.server.host, cfg.server.port):
            if not manager.running or candidate.server.port != cfg.server.port:
                _check_port_available(candidate.server.host, candidate.server.port)
        return store.apply(candidate)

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
    @serialized
    def backup():
        store.check_disk()
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        return Response(
            content=store.current if store.current is not None else cfg.serialized(),
            media_type="application/json",
            headers={
                "Content-Disposition": f'attachment; filename="config.backup-{stamp}.json"',
                "Cache-Control": "no-store",
            },
        )

    @app.post("/api/restore/preview")
    @serialized
    def preview_restore(body: dict[str, Any]) -> dict[str, Any]:
        store.check_disk()
        candidate = AppConfig.from_data(body, backup=True)
        return {
            "before": summary(cfg), "after": summary(candidate),
            "restart": store.needs_restart(candidate), "revision": store.revision,
        }

    @app.post("/api/restore")
    @serialized
    def restore(body: dict[str, Any], revision: int | None = None) -> dict[str, Any]:
        if revision is not None and revision != store.revision:
            raise ConfigConflict("预览后配置已变化，请重新选择备份并核对")
        return store.apply(AppConfig.from_data(body, backup=True), restore=True)

    app.mount("/", StaticFiles(directory=WEB_DIR, html=True), name="web")
    return app
