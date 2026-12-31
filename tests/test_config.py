import json
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

from ftp_studio.config import AppConfig, ConfigError, User, Share, Grant
from ftp_studio.recovery import ConfigStore


class ConfigTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "中 文" / "config.json"
        self.cfg = AppConfig(users=[User(id="u", username="alice")])
        self.cfg.save(self.path)
        self.store = ConfigStore(self.path, self.cfg, SimpleNamespace(running=False))

    def test_external_save_directly_after_api_edit_and_invalid_files(self):
        draft = self.cfg.model_copy(deep=True)
        draft.ui.theme = "light"
        self.store.apply(draft)
        draft.server.port = 30001
        draft.save(self.path)
        self.assertTrue(self.store.reload())
        self.assertEqual(self.cfg.server.port, 30001)
        for content in (b"{", b"{}", b'{"version":2,"shares":[]}'):
            self.path.write_bytes(content)
            with self.assertRaises(ConfigError):
                self.store.reload()
            self.assertFalse(self.store.reload())
            self.assertEqual(self.cfg.server.port, 30001)
        self.path.unlink()
        with self.assertRaises(ConfigError):
            self.store.reload()
        self.assertFalse(self.path.exists())

    def test_legacy_and_rust_backups(self):
        old = {"version":1, "users":[{"id":"a","username":"a","directories":["D:/a","D:/a"],"permissions":"rle"}]}
        new = AppConfig.from_data(old, backup=True)
        self.assertEqual(new.version, 2)
        self.assertEqual(new.ftp_accounts()[0]["permissions"], "elr")
        self.assertIn("directories", old["users"][0])
        data = new.model_dump()
        data["ui"]["app_engine"] = ""
        data["profiles"] = [{"name": "测试站点"}]
        restored = AppConfig.from_data(data, backup=True)
        restored.save(self.path)
        self.assertEqual(json.loads(self.path.read_bytes())["profiles"], data["profiles"])
        self.assertEqual(AppConfig.load(self.path).ui.app_engine, "edge")

    def test_generated_login_collision_and_passive_ranges(self):
        self.cfg.users.append(User(id="b", username="alice_2"))
        for idx, uid in enumerate(("u","u","b")):
            self.cfg.shares.append(Share(id=str(idx), name="样本", path=str(self.path.parent), grants=[Grant(user_id=uid)]))
        with self.assertRaisesRegex(ConfigError, "登录名重复"):
            self.cfg.save(self.path)
        self.cfg.users[-1].username = "bob"
        self.cfg.check_consistency()
        self.assertEqual([r["ftp_username"] for r in self.cfg.ftp_accounts()], ["alice","alice_2","bob"])
        for value in ("0-2", "1-99999", "9-2", "80-90-100", "x"):
            self.cfg.server.passive_ports = value
            with self.assertRaises(ConfigError):
                self.cfg.save(self.path)

    def test_parallel_writers_always_leave_one_complete_snapshot(self):
        values = [31000+i for i in range(16)]
        def write(port):
            copy = self.cfg.model_copy(deep=True)
            copy.server.port = port
            copy.server.banner = str(port)
            copy.save(self.path)
        with ThreadPoolExecutor(max_workers=3) as pool:
            list(pool.map(write, values))
        final = AppConfig.load(self.path)
        self.assertIn(final.server.port, values)
        self.assertEqual(final.server.banner, str(final.server.port))
        self.assertFalse(list(self.path.parent.glob("*.tmp")))
