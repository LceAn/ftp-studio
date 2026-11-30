"""配置模型与持久化。

配置模型（v2）：以「共享目录」为主体，授权挂在目录上。
一个目录可以授权多个账号、每个账号独立权限；一个账号也可以访问多个目录。

配置文件为 UTF-8 JSON，默认放在程序目录。密码使用 PBKDF2-HMAC-SHA256 加盐派生。
"""
from __future__ import annotations

import hashlib
import json
import os
import secrets
import sys
from pathlib import Path
from typing import Any, Literal

from pydantic import BaseModel, Field, field_validator


def app_dir() -> Path:
    """返回应用数据目录（源码运行/打包运行都适用）。"""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).parent
    return Path(__file__).resolve().parent.parent


CONFIG_PATH = app_dir() / "config.json"
PERMISSION_BITS = "elradfmw"


def normalize_permissions(v: str) -> str:
    if not set(v) <= set(PERMISSION_BITS):
        raise ValueError(f"权限位只能包含 {PERMISSION_BITS}")
    # 去重、按固定顺序排列，保证比较/显示稳定
    return "".join(b for b in PERMISSION_BITS if b in v)


class Grant(BaseModel):
    """一条授权：某账号对某共享目录的权限。"""

    user_id: str
    permissions: str = "elradfmw"

    @field_validator("permissions")
    @classmethod
    def check_permissions(cls, v: str) -> str:
        return normalize_permissions(v)


class Share(BaseModel):
    """共享目录：路径 + 授权列表（主体）。"""

    id: str
    name: str
    path: str
    enabled: bool = True
    description: str = ""
    grants: list[Grant] = Field(default_factory=list)


class User(BaseModel):
    """账号：只管身份，不再持有目录与权限。"""

    id: str
    username: str
    password_hash: str = ""
    salt: str = ""
    disabled: bool = False
    description: str = ""


class ServerSettings(BaseModel):
    host: str = "0.0.0.0"
    port: int = Field(default=2121, ge=1, le=65535)
    passive_ports: str = ""
    max_connections: int = Field(default=0, ge=0)
    max_connections_per_ip: int = Field(default=0, ge=0)
    idle_timeout: int = Field(default=300, ge=0)
    allow_anonymous: bool = False
    active_mode: bool = False
    tls_enabled: bool = False
    tls_cert: str = ""
    tls_key: str = ""
    banner: str = "FTP Studio ready."


class UISettings(BaseModel):
    theme: Literal["dark", "light"] = "dark"
    language: str = "zh-CN"
    auto_start: bool = True
    minimize_to_tray: bool = True
    app_engine: Literal["edge", "chrome", "auto", "pywebview"] = "edge"


class AppConfig(BaseModel):
    version: int = 2
    server: ServerSettings = Field(default_factory=ServerSettings)
    ui: UISettings = Field(default_factory=UISettings)
    users: list[User] = Field(default_factory=list)
    shares: list[Share] = Field(default_factory=list)
    log_level: str = "INFO"

    @classmethod
    def load(cls, path: Path = CONFIG_PATH) -> "AppConfig":
        if not path.exists():
            cfg = cls()
            cfg.save(path)
            return cfg
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except Exception as exc:
            raise RuntimeError(f"配置文件 {path} 解析失败: {exc}") from exc

        if data.get("version", 1) < 2:
            data = _migrate_v1(data)
        return cls.model_validate(data)

    def save(self, path: Path = CONFIG_PATH) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".json.tmp")
        tmp.write_text(
            json.dumps(self.model_dump(mode="json"), ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        os.replace(tmp, path)

    # --- 便捷查询 ---
    def user(self, user_id: str) -> User | None:
        return next((u for u in self.users if u.id == user_id), None)

    def share(self, share_id: str) -> Share | None:
        return next((s for s in self.shares if s.id == share_id), None)

    def ftp_accounts(self) -> list[dict[str, Any]]:
        """把 (目录 × 账号) 授权展开成 pyftpdlib 账号。

        规则：每个账号按 share 顺序生成 ftp 登录名。
        第一个 share 用原用户名，后续用 username_2 / username_3 …
        这样老账号名保持不变，新增目录不影响已有登录方式。
        """
        user_share_count: dict[str, int] = {}
        for share in self.shares:
            for grant in share.grants:
                user_share_count[grant.user_id] = user_share_count.get(grant.user_id, 0) + 1

        seen: dict[str, int] = {}
        accounts: list[dict[str, Any]] = []
        for share in self.shares:
            if not share.enabled:
                continue
            for grant in share.grants:
                user = self.user(grant.user_id)
                if not user or user.disabled:
                    continue
                idx = seen.get(user.id, 0) + 1
                seen[user.id] = idx
                name = user.username if idx == 1 else f"{user.username}_{idx}"
                accounts.append(
                    {
                        "ftp_username": name,
                        "user_id": user.id,
                        "username": user.username,
                        "share_id": share.id,
                        "share_name": share.name,
                        "path": share.path,
                        "permissions": grant.permissions,
                        "password_hash": user.password_hash,
                    }
                )
        return accounts


def _migrate_v1(data: dict[str, Any]) -> dict[str, Any]:
    """v1（用户持有目录）→ v2（目录持有授权）。

    按路径去重：同一路径的多个用户授权合并到同一个 Share。
    """
    users = data.get("users", [])
    by_path: dict[str, Share] = {}

    for user in users:
        uid = user.get("id") or new_user_id()
        user["id"] = uid
        perms = normalize_permissions(user.pop("permissions", "elradfmw"))
        dirs = user.pop("directories", [])
        for directory in dirs:
            if not directory:
                continue
            share = by_path.get(directory)
            if share is None:
                name = Path(directory.replace("\\", "/")).name or directory
                share = Share(id=new_user_id(), name=name, path=directory)
                by_path[directory] = share
            if not any(g.user_id == uid for g in share.grants):
                share.grants.append(Grant(user_id=uid, permissions=perms))

    data["version"] = 2
    data["users"] = users
    data["shares"] = [s.model_dump(mode="json") for s in by_path.values()]
    return data


def hash_password(password: str, salt: str | None = None) -> tuple[str, str]:
    salt = salt or secrets.token_hex(16)
    digest = hashlib.pbkdf2_hmac("sha256", password.encode(), bytes.fromhex(salt), 200_000)
    return digest.hex(), salt


def verify_password(password: str, user: User) -> bool:
    if not user.salt or not user.password_hash:
        return False
    digest, _ = hash_password(password, user.salt)
    return secrets.compare_digest(digest, user.password_hash)


def new_user_id() -> str:
    return secrets.token_hex(8)
