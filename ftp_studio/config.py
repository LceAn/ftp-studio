"""配置模型与持久化。

配置文件为 UTF-8 JSON，默认放在 executable/config.json 旁边。
密码使用 PBKDF2-HMAC-SHA256 加盐派生，不存明文。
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


class User(BaseModel):
    id: str
    username: str
    password_hash: str = ""
    salt: str = ""
    directories: list[str] = Field(default_factory=list)
    permissions: str = "elradfmw"
    disabled: bool = False
    description: str = ""

    @field_validator("permissions")
    @classmethod
    def check_permissions(cls, v: str) -> str:
        valid = set("elradfmw")
        if not set(v) <= valid:
            raise ValueError(f"权限位只能包含 {''.join(sorted(valid))}")
        return v


class ServerSettings(BaseModel):
    host: str = "0.0.0.0"
    port: int = Field(default=2121, ge=1, le=65535)
    passive_ports: str = ""  # 例如 "50000-50100"，空表示 pyftpdlib 默认
    max_connections: int = Field(default=0, ge=0)  # 0 = 不限
    max_connections_per_ip: int = Field(default=0, ge=0)
    idle_timeout: int = Field(default=300, ge=0)
    allow_anonymous: bool = False
    active_mode: bool = False  # 默认关闭，防 bounce 攻击
    tls_enabled: bool = False
    tls_cert: str = ""
    tls_key: str = ""
    banner: str = "FTP Studio ready."


class UISettings(BaseModel):
    theme: Literal["dark", "light"] = "dark"
    language: str = "zh-CN"
    auto_start: bool = True
    minimize_to_tray: bool = True


class AppConfig(BaseModel):
    version: int = 1
    server: ServerSettings = Field(default_factory=ServerSettings)
    ui: UISettings = Field(default_factory=UISettings)
    users: list[User] = Field(default_factory=list)
    log_level: str = "INFO"

    @classmethod
    def load(cls, path: Path = CONFIG_PATH) -> "AppConfig":
        if not path.exists():
            cfg = cls()
            cfg.save(path)
            return cfg
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            return cls.model_validate(data)
        except Exception as exc:  # 配置损坏时不静默覆盖
            raise RuntimeError(f"配置文件 {path} 解析失败: {exc}") from exc

    def save(self, path: Path = CONFIG_PATH) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".json.tmp")
        tmp.write_text(
            json.dumps(self.model_dump(mode="json"), ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        os.replace(tmp, path)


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
