# FTP Studio

> A modern FTP server with a desktop management window, live transfer monitoring and directory-first permissions.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Python 3.11+](https://img.shields.io/badge/python-3.11%2B-3776ab.svg)

English · [简体中文](README.zh-CN.md)

FTP Studio turns a file share on your own PC into a real FTP service without hand-editing configuration files. It combines a pyftpdlib-based FTP server, a FastAPI management API and a local web UI shown in its own desktop window, so you can manage accounts, shared directories and live activity from one place. The repository currently ships two tracks: a complete Python 1.x that is ready for daily use, and a Rust + Slint 2.x in development. Interface text is currently Chinese.

## Two versions in this repository

| Track | Stack | Status | Location |
| --- | --- | --- | --- |
| **1.x** (`1.0.0`) | Python, pyftpdlib, FastAPI, vanilla JS UI | Available; recommended for daily use | Repository root (`ftp_studio/`) |
| **2.x** (`2.0.0-alpha.1`) | Rust workspace, Slint native UI, libunftp, suppaftp | In development; does not replace 1.x yet | [`rust/`](rust/) |

The 2.x design notes live in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); background research and trade-offs are in [docs/CAPABILITIES.md](docs/CAPABILITIES.md).

## Features

- **Directory-first permission model** — each shared directory grants any number of accounts their own permission string (`elradfmw`); one account can be granted several directories. Legacy user-centric configs (`version: 1`) are migrated automatically on first load.
- **Login mapping** — when an account can access several directories, it receives `username`, `username_2`, `username_3`, ... FTP logins with the same password, each rooted at its directory. The UI page "登录映射" lists the full mapping.
- **Live monitoring** — upload/download progress with byte counts and speed sampled every 80 ms, plus connections, logins, transfers and security events pushed to the UI over Server-Sent Events.
- **Connection management** — active connection list, per-IP connection and idle-timeout limits, configurable passive port range, and automatic banning of an IP for 15 minutes after 5 failed logins within 5 minutes (loopback and LAN addresses are exempt).
- **Safe defaults** — active mode is disabled by default (FTP bounce protection), anonymous access is off, and passwords are stored as salted PBKDF2-HMAC-SHA256 digests (200,000 iterations).
- **Visual configuration** — edit settings in the UI; saving validates the port before applying it, restarts the server and rolls back to the previous endpoint if binding fails. External edits to `config.json` are detected within about a second and reloaded, and the UI offers config backup and restore.
- **Desktop window without Electron** — on Windows the UI opens as a standalone window titled "FTP Studio" in Edge or Chrome `--app` mode using an isolated profile; closing the window stops the server.
- **Native Rust track (2.x)** — Slint desktop shell with tray icon, single-instance activation, libunftp server, suppaftp client, remote server profiles and a dual-pane local/remote file browser, reading the same config format as 1.x.

## Quick Start

### Windows launchers

- **`start.bat`** — recommended from source. It looks for a project `.venv` or a system Python 3.11 / 3.12 / 3.13 that already has `fastapi`, `uvicorn`, `pyftpdlib`, `pyOpenSSL` and `webview`; if none is found it tries to `pip install -r requirements.txt` into Python 3.11. It then runs `python -m ftp_studio.main` and a desktop window named "FTP Studio" appears. Close that window to quit.
- **`FTP Studio.bat`** — starts a packaged `ftp-studio.exe` placed next to the script. **`FTP Studio (管理员).bat`** does the same through a UAC elevation prompt, useful when binding privileged ports such as 21. These two scripts assume a built/packaged executable; they do not build one from the Python source.

### From the command line

```bash
python -m pip install -r requirements.txt
python -m ftp_studio.main                 # desktop window (default engine: edge)
python -m ftp_studio.main --no-server     # start without enabling the FTP service
python -m ftp_studio.main --engine chrome # or: auto / pywebview
python -m ftp_studio.main --browser       # debug: open the UI in the system browser
python -m ftp_studio.main --reset-password admin
python -m ftp_studio.main --config /path/to/config.json
```

| Option | Description |
| --- | --- |
| `--engine edge\|chrome\|auto\|pywebview` | Desktop window backend; default `edge`. `pywebview` falls back to Edge/Chrome when unavailable. |
| `--browser` | Open the management UI in the default browser instead of an app window. For debugging only. |
| `--no-server` | Do not start the FTP service on launch. |
| `--reset-password USERNAME` | Set a new password for a user (prompts interactively) and exit. Stop the running app first. |
| `--config PATH` | Use an alternate `config.json`. |

First run creates the account `admin` with password `admin123` and writes `config.json`. Change the password under "账号" and add/authorize directories under "共享目录" before sharing anything. The management UI listens on `127.0.0.1` at the first free port from 8765 upward; this port is separate from the FTP port and needs no configuration.

## Usage

### Connecting from another computer

The FTP service binds `0.0.0.0` on port 21 by default. Clients must use this computer's LAN address, not `127.0.0.1`:

1. Find this computer's IPv4 address, for example with `ipconfig`.
2. In the client enter host `10.0.0.121` (or your address), port `21` (or the port you chose), and an account that is granted access in "共享目录".
3. Both machines must be on the same network. Use passive mode; if a firewall is active, allow the FTP port and the passive port range (for example `50000-50100`). For remote access use a mesh VPN such as Tailscale and its address.
4. If binding port 21 fails for lack of privileges, run as administrator or set `server.port` to a high port such as `2121` in the settings page, and update clients to match.

### Ports

- FTP port: `server.port`, default `21`.
- Passive range: `server.passive_ports`, e.g. `50000-50100`.
- Management UI: `127.0.0.1`, first free port from `8765`; chosen automatically at each launch.

## Recover a configuration

In the 1.x settings, download a backup or choose a JSON file to restore. Check the
old and new listener, account and share counts before confirming. If someone edits
the file while the preview is open, reload and review it again. Confirming writes
a timestamped `*.before-restore-*.json` next to the selected configuration. Use this
file to undo the restore. Keep backups outside shared folders and source control.
They can contain authentication data and remote profiles.

The 1.x API, file watcher and backup all use the path supplied by `--config`.
Changing the theme leaves active transfers alone. Restoring server or access
settings may interrupt sessions. If the new listener fails to start, 1.x restores
the old settings and tries to reopen the original listener. The Rust desktop app
checks the configuration again before replacing it and reports save conflicts.

For explicit FTPS on either server set `tls_enabled` to `true` and supply PEM
files in `tls_cert` and `tls_key`. Select explicit TLS and protected data transfers
in the client. Missing credentials stop FTPS startup.

## Configuration

`config.json` is created in the application directory: the repository root when run from source, or the directory of `ftp-studio.exe` in a packaged build.

```json
{
  "server": {
    "host": "0.0.0.0",
    "port": 21,
    "passive_ports": "50000-50100",
    "max_connections": 0,
    "max_connections_per_ip": 0,
    "idle_timeout": 300,
    "allow_anonymous": false,
    "active_mode": false,
    "tls_enabled": false,
    "tls_cert": "",
    "tls_key": "",
    "banner": "FTP Studio ready."
  },
  "ui": { "theme": "dark", "language": "zh-CN", "auto_start": true, "minimize_to_tray": true, "app_engine": "edge" },
  "version": 2,
  "log_level": "INFO",
  "users": [{ "id": "...", "username": "admin", "password_hash": "...", "salt": "...", "disabled": false }],
  "shares": [{ "id": "...", "name": "docs", "path": "D:\\share", "enabled": true, "grants": [{ "user_id": "...", "permissions": "elradfmw" }] }]
}
```

| Key | Default | Meaning |
| --- | --- | --- |
| `server.host` | `0.0.0.0` | Bind address for the FTP listener |
| `server.port` | `21` | FTP port |
| `server.passive_ports` | empty | Passive port range, e.g. `50000-50100` |
| `server.max_connections` | `0` | Global connection limit (0 = unlimited) |
| `server.max_connections_per_ip` | `0` | Per-IP limit (0 = unlimited) |
| `server.idle_timeout` | `300` | Idle timeout in seconds |
| `server.allow_anonymous` | `false` | Enable anonymous login |
| `server.active_mode` | `false` | Allow active (PORT) mode |
| `server.tls_enabled` | `false` | Enable FTPS with `tls_cert` and `tls_key` |
| `server.banner` | `FTP Studio ready.` | Greeting banner |
| `ui.theme` | `dark` | `dark` or `light` |
| `ui.language` | `zh-CN` | Interface language |
| `ui.auto_start` | `true` | Start the FTP service when the app launches |
| `ui.app_engine` | `edge` | Window backend, overridden by `--engine` |

**Permission bits** — `e` enter, `l` list, `r` download, `a` append, `d` delete, `f` rename, `m` make directory, `w` upload. `elr` is read-only, `elradfmw` is full read/write. Permissions are stored per grant on each share, so the directory is the subject and accounts are referenced by `user_id`.

## Project Structure

```
ftp-studio/
├── ftp_studio/          # 1.x Python package
│   ├── main.py          # Entry point: CLI, desktop window, auto-start
│   ├── server.py        # pyftpdlib server, authorizer, event bus, transfer sampling
│   ├── api.py           # FastAPI management API, SSE stream, config watcher
│   ├── config.py        # Pydantic config models, permissions, PBKDF2 hashing, migration
│   └── web/             # index.html, app.js, style.css (no build step)
├── rust/                # 2.x workspace: crates/core, crates/ui, app, vendor/ (libunftp, unftp-sbe-fs)
├── docs/                # ARCHITECTURE.md (2.x design), CAPABILITIES.md (research)
├── start.bat            # Launch 1.x from source on Windows
├── FTP Studio.bat       # Launch packaged ftp-studio.exe (and elevated variant)
├── requirements.txt
└── LICENSE
```

## Development

From the repository root, use a virtual environment and run the loopback checks. The final command tests Rust uploads and downloads using Python and a short-lived local certificate. See the [library patch](rust/vendor/libunftp/LOCAL.md).

```sh
python -m pip install -r requirements-dev.txt
python -m unittest discover -s tests -v
cargo test --manifest-path rust/Cargo.toml --locked -p ftp-studio-core -- --test-threads=1
cargo build --manifest-path rust/Cargo.toml --locked -p ftp-studio-core --example serve
python tests/check_rust_ftps.py rust/target/debug/examples/serve.exe
```

The 1.x package has no automated test suite in the repository; start it with `python -m ftp_studio.main --browser` to exercise the UI in a regular browser tab.

The 2.x workspace requires Rust 1.95 or newer (`rust/Cargo.toml`, edition 2021):

```bash
cd rust
cargo run -p ftp-studio     # build and launch the Slint desktop app
cargo test                  # integration tests: local FTP server and client round-trip
```

`rust/crates/core/tests/ftp_server.rs` starts a real libunftp server and drives login, listing, upload and download with suppaftp; `client_roundtrip.rs` exercises the built-in client against that same server. The workspace pins `libunftp` and `unftp-sbe-fs` to the local copy in `rust/vendor/` via `[patch.crates-io]`, so keep that directory in place.

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — 2.x architecture and phased plan
- [docs/CAPABILITIES.md](docs/CAPABILITIES.md) — prior-art research and capability list used for design decisions

## License

MIT — see [LICENSE](LICENSE).
