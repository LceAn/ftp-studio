# FTP Studio

一个现代桌面 FTP 服务器：Python 后端 + WebView 界面，带实时连接监控、日志流和可视化配置。

> 从 `ftpServer_nuitka` 那套 tkinter + pyftpdlib 的小工具重写而来。设计取舍见 [docs/CAPABILITIES.md](docs/CAPABILITIES.md)。

## 特性

- **现代界面** — 深色/浅色主题，实时仪表盘，不再是 90 年代的 tkinter 控件
- **实时传输进度** — 上传/下载进度条，实时速度与百分比，80ms 采样通过 SSE 推送
- **实时活动** — 连接、登录、传输、安全事件通过 SSE 推送到界面
- **多用户与权限** — 每用户独立目录映射、完整 8 位权限控制（`elradfmw`）
- **连接管理** — 活动连接列表、失败登录自动封禁、被动端口段配置
- **安全默认** — 主动模式默认关闭，密码 PBKDF2 加盐存储，内网/回环豁免封禁
- **配置可视化** — 在线编辑热重载、配置备份与恢复
- **双击即用** — pywebview 使用系统 WebView2，无需 Electron 运行时

## 快速开始

```bash
# 安装依赖
pip install -r requirements.txt

# 启动桌面应用
python -m ftp_studio.main

# 或指定用浏览器打开
python -m ftp_studio.main --browser

# 启动时不自动开启 FTP 服务
python -m ftp_studio.main --no-server
```

Windows 用户可直接双击 `start.bat`。

首次运行会自动创建 `admin / admin123` 账号并生成 `config.json`。**启动后第一件事：到「用户与目录」修改密码并添加共享目录。**

重置密码：

```bash
python -m ftp_studio.main --reset-password admin
```

## 配置

配置文件 `config.json` 与程序同目录，结构：

```json
{
  "server": {
    "host": "0.0.0.0",
    "port": 2121,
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
    {
      "id": "...",
      "username": "admin",
      "password_hash": "...",
      "salt": "...",
      "directories": ["D:\\share"],
      "permissions": "elradfmw",
      "disabled": false
    }
  ]
}
```

权限位：`e` 进入目录 / `l` 列目录 / `r` 下载 / `a` 追加 / `d` 删除 / `f` 重命名 / `m` 建目录 / `w` 上传。

多目录映射：一个用户的多个目录会生成 `username`、`username_2`、`username_3` … 等 FTP 账号，用同一个密码登录，分别落到不同根目录。

## 端口说明

- 默认 FTP 端口是 **2121**，不是 21。21 需要管理员权限，且容易被系统服务占用。
- 用 21 端口请以管理员身份运行，或在「设置」里改回 21。
- 局域网客户端连不上时，检查 Windows 防火墙入站规则是否放行 FTP 端口和被动端口段。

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
