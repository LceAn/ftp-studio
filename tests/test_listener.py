"""Exercise real listeners only on loopback, using disposable local data."""
import datetime
import ftplib
import io
import ipaddress
import secrets
import socket
import ssl
import tempfile
import unittest
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from ftp_studio.config import AppConfig, ServerSettings, Share, Grant, User, hash_password
from ftp_studio.recovery import ConfigStore, ApplyError
from ftp_studio.server import EventBus, FTPManager


def identity(directory):
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "localhost")])
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder().subject_name(name).issuer_name(name)
        .public_key(key.public_key()).serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(minutes=1))
        .not_valid_after(now + datetime.timedelta(hours=1))
        .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]), False)
        .sign(key, hashes.SHA256())
    )
    pem = serialization.Encoding.PEM
    crt, private = directory / "local.crt", directory / "local.key"
    crt.write_bytes(cert.public_bytes(pem))
    private.write_bytes(key.private_bytes(pem, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    return str(crt), str(private)


class ListenerTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        share = self.root / "shared"
        share.mkdir()
        self.password = secrets.token_hex(16)
        digest, salt = hash_password(self.password)
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.cfg = AppConfig(
            server=ServerSettings(host="127.0.0.1", port=self.port, banner="Local test"),
            users=[User(id="u", username="local", password_hash=digest, salt=salt)],
            shares=[Share(id="s", name="tmp", path=str(share), grants=[Grant(user_id="u")])],
        )
        self.manager = FTPManager(self.cfg, EventBus())
        self.addCleanup(self.manager.stop)

    def connect(self, ftp):
        self.addCleanup(ftp.close)
        ftp.connect("127.0.0.1", self.port, timeout=4)
        return ftp

    def test_settings_reach_the_running_server(self):
        self.cfg.server.max_connections = 7
        self.cfg.server.max_connections_per_ip = 1
        self.manager.start()
        self.assertEqual(7, self.manager.server.max_cons)
        self.connect(ftplib.FTP())
        with self.assertRaisesRegex(ftplib.error_temp, "421"):
            self.connect(ftplib.FTP())

    def test_disabled_active_mode_covers_both_commands(self):
        self.manager.start()
        ftp = self.connect(ftplib.FTP())
        ftp.login("local", self.password)
        for command in ("PORT", "EPRT"):
            with self.assertRaisesRegex(ftplib.error_perm, "disabled"):
                ftp.sendcmd(command + " invalid")
        self.assertEqual(ftp.nlst(), [])

    def test_missing_certificate_rolls_back_the_listener_and_the_file(self):
        path = self.root / "settings.json"
        self.cfg.save(path)
        store = ConfigStore(path, self.cfg, self.manager)
        self.manager.start()
        new = self.cfg.model_copy(deep=True)
        new.server.tls_enabled = True
        new.server.banner = "Not applied"
        with self.assertRaises(ApplyError):
            store.apply(new, restore=True)
        self.assertFalse(AppConfig.load(path).server.tls_enabled)
        self.assertIn("Local test", self.connect(ftplib.FTP()).getwelcome())

    def test_explicit_tls_requires_both_channels_and_round_trips_binary(self):
        cfg = self.cfg.server
        cfg.tls_enabled = True
        cfg.tls_cert, cfg.tls_key = identity(self.root)
        self.manager.start()
        ctx = ssl.create_default_context(cafile=cfg.tls_cert)
        ftp = self.connect(ftplib.FTP_TLS(context=ctx))
        with self.assertRaises(ftplib.error_perm):
            ftp.sendcmd("USER local")
        ftp.login("local", self.password)
        with self.assertRaises(ftplib.error_perm):
            ftp.sendcmd("PASV")
        ftp.prot_p()
        sample = bytes(range(256)) * 513
        ftp.storbinary("STOR sample.bin", io.BytesIO(sample))
        data = io.BytesIO()
        ftp.retrbinary("RETR sample.bin", data.write)
        self.assertEqual(sample, data.getvalue())
        self.assertEqual(len(sample), self.manager.stats["bytes_in"])
        self.assertEqual(len(sample), self.manager.stats["bytes_out"])
        ftp.quit()

    def test_failure_counter_only_resets_on_success_and_expires(self):
        from unittest.mock import Mock, patch

        client = Mock(remote_ip="192.0.2.10")
        with patch.object(self.manager, "_is_local", return_value=False):
            self.manager.on_login(client, "local", ok=False)
            self.manager.on_login(client, "local", ok=True)
            for _ in range(4):
                self.manager.on_login(client, "local", ok=False)
            self.assertFalse(self.manager.is_banned(client.remote_ip))
            self.manager.on_login(client, "local", ok=False)
            self.manager.on_connect(client)
            client.close_when_done.assert_called_once()
            self.assertEqual(self.manager.connections(), [])
            ends = self.manager._banned[client.remote_ip]
            with patch("ftp_studio.server.time.time", return_value=ends + 1):
                self.assertFalse(self.manager.is_banned(client.remote_ip))

    def test_incomplete_transfers_are_not_counted_as_downloads(self):
        from unittest.mock import Mock
        self.manager.on_transfer(Mock(_last_transfer_bytes=45), "upload_incomplete", "part")
        self.assertEqual((0, 0), (self.manager.stats["files_out"], self.manager.stats["bytes_out"]))
