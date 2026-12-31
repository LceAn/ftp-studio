# FTP Studio

> 现代 FTP 服务器，自带桌面管理窗口、实时传输监控与以目录为主体的权限模型。

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Python 3.11+](https://img.shields.io/badge/python-3.11%2B-3776ab.svg)

[English](README.md) · 简体中文

FTP Studio 让你不用手写配置文件，就能把本机的一个共享目录变成真正的 FTP 服务。它把基于 pyftpdlib 的 FTP 服务端、FastAPI 管理接口和本地管理页面装进一个独立的桌面窗口，账号、共享目录和实时活动都在一个地方管理。仓库目前并行两条线：功能完整、可直接日常使用的 Python 1.x，以及仍在开发中的 Rust + Slint 2.x。界面目前为中文。

## 仓库里的两个版本

| 版本线 | 技术栈 | 状态 | 位置 |
| --- | --- | --- | --- |
| **1.x**（`1.0.0`） | Python、pyftpdlib、FastAPI、原生 JS 界面 | 可用，推荐日常使用 | 仓库根目录（`ftp_studio/`） |
| **2.x**（`2.0.0-alpha.1`） | Rust workspace、Slint 原生界面、libunftp、suppaftp | 开发中，尚未替代 1.x | [`rust/`](rust/) |

2.x 的设计说明见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)，前期调研与取舍见 [docs/CAPABILITIES.md](docs/CAPABILITIES.md)。

## 功能特性

- **以目录为主体的权限模型** — 每个共享目录可授权给任意多个账号，每个账号各自拥有权限串（`elradfmw`）；一个账号也可以被授权多个目录。旧版以用户为中心的配置（`version: 1`）在首次加载时自动迁移。
- **登录映射** — 账号被授权多个目录时，会自动获得 `username`、`username_2`、`username_3`…… 等 FTP 登录名，共用同一密码，分别落到对应目录。界面「登录映射」页列出完整对照表。
- **实时监控** — 上传/下载进度、已传字节与速度每 80 ms 采样一次；连接、登录、传输与安全事件通过 Server-Sent Events 推送到界面。
- **连接管理** — 活动连接列表、全局与单 IP 连接上限、空闲超时、可配置被动端口段；同一 IP 在 5 分钟内登录失败 5 次会被封禁 15 分钟（本机回环与局域网地址豁免）。
- **安全默认** — 主动模式默认关闭（防 FTP bounce）、禁止匿名登录，密码以加盐 PBKDF2-HMAC-SHA256（200,000 次迭代）存储。
- **配置可视化** — 在界面里修改设置；保存时先校验端口再应用并重启服务，绑定失败会自动回退到原地址。外部修改 `config.json` 会在约 1 秒内被检测并自动重载，界面还提供配置备份与恢复。
- **无需 Electron 的桌面窗口** — Windows 下以 Edge 或 Chrome 的 `--app` 模式、独立 profile 打开标题为「FTP Studio」的无地址栏窗口；关闭窗口即停止服务。
- **Rust 原生版本（2.x）** — Slint 桌面外壳，带托盘图标、单实例激活，内置 libunftp 服务端与 suppaftp 客户端，支持远程服务器档案与本地/远程双栏文件浏览，并读取与 1.x 相同的配置格式。

## 快速开始

### Windows 启动脚本

- **`start.bat`** — 从源码启动的推荐方式。它会寻找项目内的 `.venv` 或已装好 `fastapi`、`uvicorn`、`pyftpdlib`、`pyOpenSSL`、`webview` 的系统 Python 3.11 / 3.12 / 3.13；都找不到时尝试向 Python 3.11 执行 `pip install -r requirements.txt`。随后运行 `python -m ftp_studio.main`，弹出名为「FTP Studio」的桌面窗口，关闭窗口即退出。
- **`FTP Studio.bat`** — 直接启动与脚本同目录的打包版 `ftp-studio.exe`。**`FTP Studio (管理员).bat`** 通过 UAC 提权做同样的事，适合需要绑定 21 等特权端口时使用。这两个脚本依赖已构建好的可执行文件，不会从 Python 源码构建。

### 命令行方式

```bash
python -m pip install -r requirements.txt
python -m ftp_studio.main                 # 桌面窗口（默认引擎 edge）
python -m ftp_studio.main --no-server     # 启动时不自动开启 FTP 服务
python -m ftp_studio.main --engine chrome # 也可选 auto / pywebview
python -m ftp_studio.main --browser       # 调试：用系统浏览器打开管理界面
python -m ftp_studio.main --reset-password admin
python -m ftp_studio.main --config /path/to/config.json
```

| 参数 | 说明 |
| --- | --- |
| `--engine edge\|chrome\|auto\|pywebview` | 桌面窗口引擎，默认 `edge`；`pywebview` 不可用时回退到 Edge/Chrome。 |
| `--browser` | 用默认浏览器打开管理界面而不是独立窗口，仅供调试。 |
| `--no-server` | 启动时不自动开启 FTP 服务。 |
| `--reset-password USERNAME` | 为指定用户交互式设置新密码后退出；请先停掉正在运行的应用。 |
| `--config PATH` | 使用其他路径的 `config.json`。 |

首次运行会创建账号 `admin`（密码 `admin123`）并生成 `config.json`。正式共享前，请先到「账号」修改密码，再到「共享目录」添加目录并授权。管理界面监听 `127.0.0.1` 上从 8765 开始的第一个空闲端口；这个端口与 FTP 端口相互独立，无需配置。

## 使用

### 从其他电脑连接

FTP 服务默认绑定 `0.0.0.0:21`。客户端必须填这台电脑的局域网地址，不能用 `127.0.0.1`：

1. 先查到本机 IPv4 地址，例如执行 `ipconfig`。
2. 客户端填写主机 `10.0.0.121`（或你的实际地址）、端口 `21`（或你修改后的端口），以及「共享目录」里已授权的账号。
3. 两台电脑必须在同一网络。使用被动模式；若防火墙开启，需放行 FTP 端口和被动端口段（例如 `50000-50100`）。跨网络访问可使用 Tailscale 等组网工具并填写其地址。
4. 若因权限不足无法绑定 21 端口，请以管理员身份运行，或在设置页把 `server.port` 改为 `2121` 等高端口，并同步修改客户端。

### 端口说明

- FTP 端口：`server.port`，默认 `21`。
- 被动端口段：`server.passive_ports`，例如 `50000-50100`。
- 管理界面：`127.0.0.1`，从 `8765` 起的第一个空闲端口，每次启动自动选择。

## 从备份恢复

在 1.x 设置中下载备份，或点击「从备份恢复」选择 JSON。先核对监听地址、端口、账号和共享目录数量。
如果预览期间有人编辑了文件，重新加载后再核对。确认时，程序会在当前配置旁保留
`*.before-restore-*.json`，再次选择这份文件即可撤销恢复。备份可能含账号验证信息和远程站点配置，
请放在共享目录之外，避免提交到版本库。

指定 `--config` 后，1.x 的读写、外部变动监听和备份都使用该路径。切换主题能保留正在进行的传输。
恢复监听配置或访问权限可能中断连接。如果新监听启动失败，1.x 会恢复旧设置并尝试重新启动。
Rust 桌面版保存前会再次核对磁盘配置，冲突时保留文件并显示错误。

两个服务端均可启用显式 FTPS。将 `tls_enabled` 设为 `true`，在 `tls_cert` 和 `tls_key` 中填写
PEM 证书和私钥路径。客户端需启用显式 TLS 和数据通道保护。证书或私钥缺失时，服务端将停止启动。

## 配置

`config.json` 位于应用目录：从源码运行时是仓库根目录，打包运行时是可执行文件所在目录。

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

| 键 | 默认值 | 含义 |
| --- | --- | --- |
| `server.host` | `0.0.0.0` | FTP 监听地址 |
| `server.port` | `21` | FTP 端口 |
| `server.passive_ports` | 空 | 被动端口段，如 `50000-50100` |
| `server.max_connections` | `0` | 全局连接上限（0 为不限） |
| `server.max_connections_per_ip` | `0` | 单 IP 连接上限（0 为不限） |
| `server.idle_timeout` | `300` | 空闲超时（秒） |
| `server.allow_anonymous` | `false` | 是否允许匿名登录 |
| `server.active_mode` | `false` | 是否允许主动（PORT）模式 |
| `server.tls_enabled` | `false` | 是否启用 FTPS，需配合 `tls_cert` 与 `tls_key` |
| `server.banner` | `FTP Studio ready.` | 欢迎语 |
| `ui.theme` | `dark` | `dark` 或 `light` |
| `ui.language` | `zh-CN` | 界面语言 |
| `ui.auto_start` | `true` | 启动应用时是否自动开启 FTP 服务 |
| `ui.app_engine` | `edge` | 窗口引擎，会被 `--engine` 覆盖 |

**权限位** — `e` 进入、`l` 列目录、`r` 下载、`a` 追加、`d` 删除、`f` 重命名、`m` 建目录、`w` 上传。`elr` 为只读，`elradfmw` 为完整读写。权限保存在每个共享目录的授权条目上：目录是主体，账号通过 `user_id` 被引用。

## 项目结构

```
ftp-studio/
├── ftp_studio/          # 1.x Python 包
│   ├── main.py          # 入口：命令行、桌面窗口、自动启动
│   ├── server.py        # pyftpdlib 服务端、鉴权、事件总线、传输采样
│   ├── api.py           # FastAPI 管理接口、SSE 推送、配置文件监听
│   ├── config.py        # Pydantic 配置模型、权限位、PBKDF2 哈希、迁移
│   └── web/             # index.html、app.js、style.css（无构建）
├── rust/                # 2.x workspace：crates/core、crates/ui、app 与 vendor/ (libunftp, unftp-sbe-fs)
├── docs/                # ARCHITECTURE.md（2.x 设计）、CAPABILITIES.md（调研）
├── start.bat            # Windows 下从源码启动 1.x
├── FTP Studio.bat       # 启动打包版 ftp-studio.exe（另有管理员版本）
├── requirements.txt
└── LICENSE
```

## 开发

在项目根目录的虚拟环境中执行以下回环测试。最后一条命令使用临时证书，由 Python 客户端验证 Rust 服务端的上传和下载。可查阅[本地依赖修改记录](rust/vendor/libunftp/LOCAL.md)。

```sh
python -m pip install -r requirements-dev.txt
python -m unittest discover -s tests -v
cargo test --manifest-path rust/Cargo.toml --locked -p ftp-studio-core -- --test-threads=1
cargo build --manifest-path rust/Cargo.toml --locked -p ftp-studio-core --example serve
python tests/check_rust_ftps.py rust/target/debug/examples/serve.exe
```

1.x 的 Python 包在仓库中没有自动化测试；可用 `python -m ftp_studio.main --browser` 在普通浏览器标签页里调试界面。

2.x workspace 需要 Rust 1.95 或更高版本（见 `rust/Cargo.toml`，edition 2021）：

```bash
cd rust
cargo run -p ftp-studio     # 构建并启动 Slint 桌面应用
cargo test                  # 集成测试：本地 FTP 服务端与客户端往返
```

`rust/crates/core/tests/ftp_server.rs` 启动真实的 libunftp 服务端，用 suppaftp 完成登录、列目录、上传与下载；`client_roundtrip.rs` 用内置客户端对同一个服务端做往返测试。workspace 通过 `[patch.crates-io]` 把 `libunftp` 和 `unftp-sbe-fs` 指向 `rust/vendor/` 中的本地副本，请保留该目录。

## 文档

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — 2.x 架构与分阶段计划
- [docs/CAPABILITIES.md](docs/CAPABILITIES.md) — 前期调研与能力清单

## 许可证

MIT — 见 [LICENSE](LICENSE)。
