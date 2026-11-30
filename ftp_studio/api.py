"""FastAPI 管理 API。"""
from __future__ import annotations

import asyncio
import json
import os
import shutil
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

    def apply_if_running() -> None:
        """配置变更后，若服务在跑则热重载。"""
        if manager.running:
            try:
                manager.restart()
            except Exception:
                pass

    @app.on_event("startup")
    async def _startup() -> None:
        bus.bind_loop(asyncio.get_running_loop())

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
        manager.start()
        return {"ok": True}

    @app.post("/api/server/stop")
    def stop_server() -> dict[str, Any]:
        manager.stop()
        return {"ok": True}

    @app.post("/api/server/restart")
    def restart_server() -> dict[str, Any]:
        manager.restart()
        return {"ok": True}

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
        if body.server is not None:
            s = cfg.server.model_dump()
            s.update(body.server)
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
    @app.get("/api/fs/list")
    def fs_list(path: str = "") -> dict[str, Any]:
        p = Path(path) if path else Path(os.path.expanduser("~"))
        if not p.exists() or not p.is_dir():
            raise HTTPException(400, "目录不存在")
        try:
            items = [
                {"name": x.name, "path": str(x), "is_dir": x.is_dir()}
                for x in p.iterdir()
                if x.is_dir()
            ]
        except PermissionError as exc:
            raise HTTPException(403, str(exc)) from exc
        return {"current": str(p), "parent": str(p.parent) if p.parent != p else "", "items": sorted(items, key=lambda x: x["name"].lower())}

    @app.get("/api/fs/drives")
    def fs_drives() -> list[str]:
        import string

        return [f"{c}:\\" for c in string.ascii_uppercase if os.path.exists(f"{c}:\\")]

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
