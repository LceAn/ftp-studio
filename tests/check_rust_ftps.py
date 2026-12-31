"""Run after building the Rust serve example. Supply its path as the only argument."""
import ftplib
import io
import os
import secrets
import socket
import ssl
import subprocess
import sys
from pathlib import Path
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from test_listener import identity


def verify(binary):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        shared = root / "data"
        shared.mkdir()
        cert, key = identity(root)
        password = secrets.token_urlsafe(20)
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        env = {
            **os.environ, "FTP_STUDIO_DEMO_PASSWORD": password,
            "FTP_STUDIO_DEMO_CERT": cert, "FTP_STUDIO_DEMO_KEY": key,
        }
        server = subprocess.Popen(
            [binary, str(shared), str(port), "local"],
            cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        )
        try:
            deadline = time.monotonic() + 25
            while True:
                if server.poll() is not None:
                    raise RuntimeError("serve exited before readiness")
                try:
                    with socket.create_connection(("127.0.0.1", port), 1):
                        break
                except OSError:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(0.1)
            context = ssl.create_default_context(cafile=cert)
            with ftplib.FTP_TLS(context=context) as ftp:
                ftp.connect("127.0.0.1", port, timeout=12)
                try:
                    ftp.sendcmd("USER local")
                except ftplib.error_perm:
                    pass
                else:
                    raise AssertionError("control channel allowed USER before TLS")
                ftp.login("local", password)
                try:
                    ftp.sendcmd("PASV")
                except ftplib.error_perm:
                    pass
                else:
                    raise AssertionError("data channel allowed PASV before protection")
                ftp.prot_p()
                ftp.storbinary("STOR empty.bin", io.BytesIO())
                if (shared / "empty.bin").read_bytes():
                    raise AssertionError("empty upload did not match")
                sample = bytes(range(256)) * 1025
                ftp.storbinary("STOR sample.bin", io.BytesIO(sample))
                if (shared / "sample.bin").read_bytes() != sample:
                    raise AssertionError("upload did not match")
                data = io.BytesIO()
                ftp.retrbinary("RETR sample.bin", data.write)
                if data.getvalue() != sample:
                    raise AssertionError("download did not match")
                print("Rust FTPS -> Python client: verified certificate, USER and PASV guards, PROT P, empty file, binary round trip", len(sample))
        finally:
            if server.poll() is None:
                server.terminate()
            server.wait(timeout=5)


if __name__ == "__main__":
    verify(str(Path(sys.argv[1]).resolve(strict=True)))
