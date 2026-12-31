"""Configuration and restore tests use only an isolated directory and a fake runner."""
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from fastapi.testclient import TestClient
from ftp_studio import api
from ftp_studio.config import AppConfig, Grant, Share, User
from ftp_studio.server import EventBus


class Runner:
    def __init__(self, cfg):
        self.running = False
        self.cfg = cfg
        self.attempts = []

    def stop(self):
        self.running = False

    def start(self):
        self.attempts.append(self.cfg.server.banner)
        if self.cfg.server.banner == "Fail on start":
            raise OSError("simulated bind failure")
        self.running = True

    def restart(self, fallback=None):
        self.stop()
        self.start()


class RecoveryTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "profiles" / "lab.json"
        self.cfg = AppConfig(users=[User(id="u", username="alice", password_hash="example-digest", salt="example-salt")])
        self.cfg.server.host = "127.0.0.1"
        self.cfg.server.port = 32182
        self.cfg.shares = [Share(id="s", name="Before", path=str(self.root), grants=[Grant(user_id="u", permissions="elr")])]
        self.cfg.save(self.path)
        self.before = self.path.read_bytes()
        self.runner = Runner(self.cfg)
        self.client = TestClient(api.create_app(self.cfg, self.runner, EventBus(), config_path=self.path))
        self.addCleanup(self.client.close)

    def candidate(self):
        body = self.cfg.model_dump(mode="json")
        body["server"]["banner"] = "After"
        body["ui"]["theme"] = "light"
        body["shares"][0].update(id="after", name="新目录")
        body["shares"][0]["grants"][0]["permissions"] = "rl"
        return body

    def assert_unchanged(self):
        self.assertEqual(self.before, self.path.read_bytes())
        self.assertEqual(self.cfg, AppConfig.load(self.path))
        self.assertEqual(self.cfg.shares[0].name, "Before")

    def test_restore_json_replaces_all_sections_and_keeps_prior_file(self):
        self.runner.running = True
        response = self.client.post("/api/restore", json=self.candidate())
        self.assertEqual(response.status_code, 200)
        self.assertEqual(self.runner.attempts, ["After"])
        self.assertEqual(self.runner.cfg, AppConfig.load(self.path))
        self.assertEqual(self.cfg.shares[0].name, "新目录")
        self.assertEqual(self.cfg.shares[0].grants[0].permissions, "lr")
        self.assertEqual(self.cfg.ui.theme, "light")
        self.assertEqual(self.client.get("/api/accounts").json()[0]["share_id"], "after")
        backup = self.path.with_name(response.json()["backup"])
        self.assertEqual(backup.read_bytes(), self.before)
        self.assertEqual(self.client.get("/api/backup").json(), self.cfg.model_dump(mode="json"))
        self.assertEqual(backup.read_bytes(), self.before)

    def test_preview_and_settings_hide_secrets_and_do_not_write(self):
        preview = self.client.post("/api/restore/preview", json=self.candidate())
        self.assertEqual(preview.status_code, 200)
        self.assertEqual(preview.json()["after"]["shares"], 1)
        self.assertEqual(preview.json()["after"]["accounts"], 1)
        for response in (preview, self.client.get("/api/settings"), self.client.get("/api/accounts")):
            self.assertNotIn("example-digest", response.text)
            self.assertNotIn("example-salt", response.text)
        self.assert_unchanged()

    def test_invalid_input_and_duplicate_grants_cannot_wipe_current_config(self):
        bad = self.candidate()
        bad["shares"][0]["grants"] *= 2
        invalid = self.candidate()
        invalid["shares"][0]["grants"][0]["user_id"] = "missing"
        for body in ({}, {"version": 55}, {"unexpected": True}, bad, invalid):
            response = self.client.post("/api/restore", json=body)
            self.assertEqual(response.status_code, 400)
            self.assertNotIn("example-digest", response.text)
            self.assert_unchanged()

    def test_server_failure_rolls_back_every_section_and_running_state(self):
        self.runner.running = True
        body = self.candidate()
        body["server"]["banner"] = "Fail on start"
        response = self.client.post("/api/restore", json=body)
        self.assertEqual(response.status_code, 500)
        self.assertTrue(self.runner.running)
        self.assertEqual(self.runner.attempts, ["Fail on start", AppConfig().server.banner])
        self.assert_unchanged()

    def test_write_failure_does_not_leave_temp_files_or_in_memory_edits(self):
        with patch("ftp_studio.config.os.replace", side_effect=OSError("simulated storage failure")):
            response = self.client.put("/api/settings", json={"ui": {"theme": "light"}})
        self.assertEqual(response.status_code, 500)
        self.assert_unchanged()
        self.assertFalse(list(self.path.parent.glob("*.tmp")))

    def test_external_edit_blocks_overwrite_and_reloads_even_after_a_recent_save(self):
        response = self.client.put("/api/settings", json={"ui": {"theme": "light"}})
        self.assertEqual(response.status_code, 200)
        new = self.candidate()
        self.path.write_text(json.dumps(new), encoding="utf-8")
        self.assertEqual(self.client.delete("/api/users/u").status_code, 409)
        self.assertEqual(json.loads(self.path.read_bytes()), new)
        self.assertEqual(self.client.post("/api/config/reload").status_code, 200)
        self.assertEqual(self.cfg.shares[0].name, "新目录")

    def test_edit_validation_is_atomic(self):
        invalid = self.client.put("/api/settings", json={"server": {"port": 0}, "ui": {"theme": "light"}})
        self.assertEqual(invalid.status_code, 400)
        invalid = self.client.put("/api/shares/s", json={"name":"Rename","path":str(self.root),
                                                          "grants":[{"user_id":"u","permissions":"!"}]})
        self.assertEqual(invalid.status_code, 400)
        self.assert_unchanged()

    def test_ui_changes_do_not_interrupt_an_active_transfer(self):
        self.runner.running = True
        response = self.client.put("/api/settings", json={"ui": {"theme": "light"}})
        self.assertEqual(response.status_code, 200)
        self.assertEqual(self.runner.attempts, [])
        self.assertEqual(AppConfig.load(self.path).ui.theme, "light")
