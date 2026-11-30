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

from .config import AppConfig, CONFIG_PATH, User, hash_password, new_user_id
from .server import EventBus, FTPManager

WEB_DIR = Path(__file__).parent / "web"


class UserInput(BaseModel):
    username: str
    password: str | None = None
    directories: list[str] = []
    permissions: str = "elradfmw"
    disabled: bool = False
    description: str = ""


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

    # --- 用户管理 ---
    @app.get("/api/users")
    def list_users() -> list[dict[str, Any]]:
        return [
            {k: v for k, v in u.model_dump().items() if k not in ("password_hash", "salt")}
            | {"has_password": bool(u.password_hash)}
            for u in cfg.users
        ]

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
            directories=body.directories,
            permissions=body.permissions,
            disabled=body.disabled,
            description=body.description,
        )
        cfg.users.append(user)
        save()
        apply_if_running()
        return {"ok": True, "id": user.id}

    @app.put("/api/users/{user_id}")
    def update_user(user_id: str, body: UserInput) -> dict[str, Any]:
        user = next((u for u in cfg.users if u.id == user_id), None)
        if not user:
            raise HTTPException(404, "用户不存在")
        if any(u.username == body.username and u.id != user_id for u in cfg.users):
            raise HTTPException(400, "用户名已存在")
        user.username = body.username
        user.directories = body.directories
        user.permissions = body.permissions
        user.disabled = body.disabled
        user.description = body.description
        if body.password:
            user.password_hash, user.salt = hash_password(body.password)
        save()
        apply_if_running()
        return {"ok": True}

    @app.delete("/api/users/{user_id}")
    def delete_user(user_id: str) -> dict[str, Any]:
        cfg.users = [u for u in cfg.users if u.id != user_id]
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
