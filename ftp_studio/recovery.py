"""本地配置变更、外部重载与恢复共用的提交边界。"""
from __future__ import annotations

import json
import threading
from datetime import datetime
from pathlib import Path

from .config import AppConfig, ConfigError, replace_file


class ConfigConflict(Exception):
    pass


class ApplyError(Exception):
    pass


def summary(cfg: AppConfig) -> dict:
    return {
        "users": len(cfg.users),
        "shares": len(cfg.shares),
        "accounts": len(cfg.ftp_accounts()),
        "host": cfg.server.host,
        "port": cfg.server.port,
    }


def _assign(target: AppConfig, source: AppConfig) -> None:
    # FTPManager 保留 cfg 引用，切换内容时保留同一个对象。
    for field in AppConfig.model_fields:
        setattr(target, field, getattr(source, field))
    target.model_extra.clear()
    target.model_extra.update(source.model_extra or {})


class ConfigStore:
    def __init__(self, path: Path, cfg: AppConfig, manager) -> None:
        self.path = path
        self.cfg = cfg
        self.manager = manager
        self.lock = threading.RLock()
        self.current = self._read()
        self.observed = self.current
        self.revision = 0

    def _read(self) -> bytes | None:
        try:
            return self.path.read_bytes()
        except FileNotFoundError:
            return None

    def check_disk(self) -> None:
        if self._read() != self.current:
            raise ConfigConflict("配置文件已在外部修改，请先重新加载再提交")

    def reload(self, *, manual: bool = False) -> bool:
        with self.lock:
            data = self._read()
            if not manual and data == self.observed:
                return False
            self.observed = data
            if data is None:
                raise ConfigError("所选配置文件已移走，保留当前设置")
            if data == self.current:
                return False
            try:
                candidate = AppConfig.from_data(json.loads(data.decode("utf-8-sig")), backup=True)
            except (UnicodeError, json.JSONDecodeError) as exc:
                raise ConfigError("配置文件格式无效，请检查 JSON 和编码") from exc
            changed = self.cfg != candidate
            self.apply(candidate, external=data)
            return changed

    def needs_restart(self, candidate: AppConfig) -> bool:
        return self.manager.running and (
            candidate.server != self.cfg.server
            or candidate.users != self.cfg.users
            or candidate.shares != self.cfg.shares
        )

    def apply(self, candidate: AppConfig, *, restore: bool = False, external: bytes | None = None) -> dict:
        """调用方在同一把锁内生成草案，成功后才更新版本标记。"""
        with self.lock:
            candidate.check_consistency()
            if external is None:
                self.check_disk()
            elif self._read() != external:
                raise ConfigConflict("重载时文件再次变化，请重试")
            previous = self.cfg.model_copy(deep=True)
            restart = self.needs_restart(candidate)
            result = {"ok": True, "restarted": restart}
            if restore:
                stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")
                backup = self.path.with_name(f"{self.path.stem}.before-restore-{stamp}.json")
                replace_file(backup, self.current if self.current is not None else previous.serialized())
                result["backup"] = backup.name

            # 先验证新监听与共享目录能否应用。写盘失败时也需恢复运行环境。
            try:
                if restart:
                    self.manager.stop()
                _assign(self.cfg, candidate.model_copy(deep=True))
                if restart:
                    self.manager.start()
                if external is None:
                    self.check_disk()
                    data = candidate.serialized()
                    replace_file(self.path, data)
                else:
                    data = external
            except Exception as exc:
                _assign(self.cfg, previous)
                if restart:
                    try:
                        self.manager.stop()
                        self.manager.start()
                    except Exception as recovery:
                        raise ApplyError("已恢复旧配置，但服务未能重新启动，请检查监听地址和端口") from recovery
                if isinstance(exc, ConfigConflict):
                    raise
                raise ApplyError("配置应用失败，已恢复原运行设置") from exc
            self.observed = self.current = data
            self.revision += 1
            return result
