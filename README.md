# FTP Studio

一个现代桌面 FTP 服务器与统一管理平台。

> **两个版本并存**
> - **1.x（当前可用）**：Python + Web UI，功能完整，见下方文档。代码在仓库根目录。
> - **2.x（开发中）**：Rust + Slint 原生桌面端，目标是从「FTP 服务器」升级为「FTP 统一管理平台」（本地服务端 + 远程服务器管理 + 客户端文件管理器）。代码在 [`rust/`](rust/)，设计见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。
>
> 2.x 目前是 Phase 1 骨架（原生窗口、主题系统、配置模型），尚未替代 1.x。日常使用请继续用 1.x。

> 从 `ftpServer_nuitka` 那套 tkinter + pyftpdlib 的小工具重写而来。设计取舍见 [docs/CAPABILITIES.md](docs/CAPABILITIES.md)。

## 特性

- **现代界面** — 深色/浅色主题，实时仪表盘，不再是 90 年代的 tkinter 控件
- **实时传输进度** — 上传/下载进度条，实时速度与百分比，80ms 采样通过 SSE 推送
- **实时活动** — 连接、登录、传输、安全事件通过 SSE 推送到界面
- **以目录为主体的权限模型** — 每个共享目录独立授权多个账号、各自权限（`elradfmw`）；一个账号也能访问多个目录
- **连接管理** — 活动连接列表、失败登录自动封禁、被动端口段配置
- **安全默认** — 主动模式默认关闭，密码 PBKDF2 加盐存储，内网/回环豁免封禁
- **配置可视化** — 在线编辑热重载、配置备份与恢复
- **双击即用** — pywebview 使用系统 WebView2，无需 Electron 运行时

## 快速开始

**Windows 最简单：双击 `start.bat`。** 它会自动找一个装好依赖的 Python（优先系统 Python 3.11/3.12/3.13），启动后弹出一个名为 **"FTP Studio" 的独立桌面窗口**（无地址栏、无标签页）。关掉窗口即退出程序。

命令行方式：

```bash
# 安装依赖（用哪个 python 启动，就用哪个 python 装）
python -m pip install -r requirements.txt

# 桌面应用（默认，推荐）
python -m ftp_studio.main

# 启动时不自动开启 FTP 服务
python -m ftp_studio.main --no-server

# 换桌面引擎（默认 edge；可选 chrome / auto / pywebview）
python -m ftp_studio.main --engine chrome
```

**桌面引擎说明**：默认用 Edge 的 `--app` 模式——独立窗口、无浏览器工具栏，渲染可靠。原因是 pywebview/WebView2 在部分环境（远程桌面、无 GPU）下会初始化失败导致**黑屏**；Edge/Chrome 用系统已装好的浏览器引擎，没这个问题。`--engine pywebview` 可显式切回 pywebview（适合 WebView2 正常的机器）。

> **只有调试时才用** `python -m ftp_studio.main --browser` —— 用系统浏览器打开管理界面（地址 `http://127.0.0.1:8765`），看起来就是普通网页。正式使用别加这个参数。

首次运行会自动创建 `admin / admin123` 账号并生成 `config.json`。**启动后第一件事：到「账号」改密码，到「共享目录」添加目录并授权账号。**

重置密码（先停掉正在运行的应用）：

```bash
python -m ftp_studio.main --reset-password admin
```

## 怎么改配置 / 改端口

**推荐：在应用里改。** 左侧「设置」页改端口等参数 → 点「保存设置」→ 服务会自动重启到新端口，立即生效。如果端口被占用，会直接报错并自动保持原端口，不会把服务搞停。

**也可以直接改 `config.json`**（路径显示在「设置」页顶部）。应用每 1 秒检测一次文件变化，外部修改会自动重载并重启服务。急的话点设置页的「↻ 从文件重新加载」。

注意事项：
- 改的是 **`server.port`**，不是管理界面自己的端口（8765，自动分配，不用管）。
- 默认 FTP 端口是 **21**（跟原来的 ftpServer 一致，客户端不用改设置）。21 属于特权端口，若提示权限不足，以管理员身份运行；或改成 2121 等高端口，但**客户端也必须跟着改**。
- 端口冲突时不要反复点保存——先确认新端口没被别的程序占用（`netstat -ano | findstr :端口`）。

## 从其他电脑连接

FTP 服务监听 `0.0.0.0`，但客户端必须用**这台电脑的实际地址**，不能用 `127.0.0.1`（那只指向客户端自己）。

1. 在这台电脑的「设置」页或命令行查本机 IP：`ipconfig`，找 IPv4 地址（如 `10.0.0.121`）。
2. 客户端填：主机 `10.0.0.121`，端口 `21`（或你改的端口），账号密码用「共享目录」里授权的账号。
3. 两台电脑必须在**同一个网络**（同一个 WiFi/路由器）。如果这台连的是手机热点，另一台也得连同一个热点。
4. 用被动模式（FileZilla/资源管理器默认就是）。若防火墙开着，需放行 FTP 端口和被动端口段（设置里可指定固定被动端口段，如 `50000-50100`）。
5. 跨网络/远程访问：用 Tailscale 等组网工具，填 Tailscale IP（如 `100.x.x.x`），不要用局域网 IP。
- 应用运行期间不要手动编辑 `config.json` 的同时又在 UI 里点保存，两边会互相覆盖；统一用一边即可。

## 配置

配置文件 `config.json` 与程序同目录，结构：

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
  "ui": { "theme": "dark", "language": "zh-CN", "auto_start": true, "minimize_to_tray": true },
  "users": [
    { "id": "...", "username": "admin", "password_hash": "...", "salt": "...", "disabled": false }
  ],
  "shares": [
    {
      "id": "...",
      "name": "研发文档",
      "path": "D:\\share",
      "enabled": true,
      "description": "",
      "grants": [
        { "user_id": "...", "permissions": "elradfmw" },
        { "user_id": "...", "permissions": "elr" }
      ]
    }
  ]
}
```

**权限模型**：目录是主体。一个目录可授权多个账号、各自独立权限；一个账号也可访问多个目录。权限位：`e` 进入 / `l` 列目录 / `r` 下载 / `a` 追加 / `d` 删除 / `f` 重命名 / `m` 建目录 / `w` 上传。`elr` = 只读，`elradfmw` = 读写。

**登录映射**：一个账号访问多个目录时，自动生成 `username`、`username_2`、`username_3` … 等 FTP 登录名，用同一个密码，分别落到对应目录。界面「登录映射」页可以看到完整对照表。

旧版配置（`version: 1`，权限挂在用户上）会在首次加载时自动迁移到目录主体模型，按路径去重合并授权。

## 端口说明

- 默认 FTP 端口是 **21**，与原 ftpServer 保持一致。若绑定失败（权限不足/被占用），在「设置」里改成 2121 等高端口——**记得客户端也要同步改端口**。
- 21 是特权端口，权限不足时以管理员身份运行。
- 局域网客户端连不上时，按顺序查：①地址是不是本机局域网 IP（不是 127.0.0.1）②两台是否同一网络 ③端口是否一致 ④防火墙是否放行 FTP 端口和被动端口段。

## 技术栈

| 层 | 选型 | 理由 |
|---|---|---|
| FTP 引擎 | pyftpdlib | RFC 959 完整实现，异步高并发，TLS 支持 |
| API | FastAPI + uvicorn | 独立 API 层，UI 可直接用浏览器调试 |
| 界面 | 原生 HTML/CSS/JS + SSE | 零前端构建链，维护成本低 |
| 桌面壳 | pywebview | 复用系统 WebView2，打包体积远小于 Electron |

## 路线图

- [ ] FTPS 显式 TLS 的界面配置入口
- [ ] 用户级限速
- [ ] 访问时段控制
- [ ] WebClient 浏览器文件管理
- [ ] 传输中断自动清理半截文件

## License

MIT
