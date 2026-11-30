# 能力调研与取舍

重写前对开源 FTP 生态做了一轮调研。本文记录可参考的能力、来源，以及本项目的一期取舍。

## 调研来源

| 项目 | 定位 | 值得抄的点 |
|---|---|---|
| [liumou178/ftpgo](https://cnb.cool/liumou178/ftpgo) | Go + React SPA 的纯 FTP 服务器 | 权限位模型、三档限速、失败自动封禁、访问时段、摘要命令、配额预判 |
| [drakkan/sftpgo](https://github.com/drakkan/sftpgo) | 多协议文件服务器（SFTP/FTPS/WebDAV/HTTP） | WebAdmin + WebClient 双界面、事件驱动 webhook、多存储后端抽象 |
| [evan-wu-y/ftp-server](https://github.com/evan-wu-y/ftp-server) | Tauri 2 + React 19 + libunftp 桌面工具 | Tailwind + shadcn/ui 的 UI 组织方式、服务启停/状态监控交互 |
| [bareck/MoniProFtpdAdmin](https://github.com/bareck/MoniProFtpdAdmin) | ProFTPD 虚拟用户 Web 管理 | 权限矩阵、配置生成/校验/热重载、日志分析、CSV/JSON 报表导出 |
| [fclairamb/ftpserverlib](https://github.com/fclairamb/ftpserverlib) | Go FTP 服务器库 | 驱动式架构、被动端口段管理 |
| [pyftpdlib](https://github.com/giampaolo/pyftpdlib) | Python FTP 服务器库（原项目在用） | RFC 959 完整实现、TLS/SSL、异步高并发、authorizer 扩展点 |

## 能力清单（按域）

### 认证与安全
- 虚拟用户（不依赖系统账户）
- 用户名/密码 + 匿名访问控制
- FTPS 显式 TLS（AUTH TLS，最低 TLS 1.2）
- 登录失败自动封禁（按 IP 计数、到期解封、回环/内网豁免）
- IP 白名单/黑名单，管理端防锁死例外
- 用户级允许访问时段（含跨零点）
- 主动模式默认关闭（防 FTP bounce 攻击）

### 权限与配额
- 权限位：`e` 进入 / `l` 列目录 / `r` 下载 / `a` 追加 / `d` 删除 / `f` 重命名 / `m` 建目录 / `w` 上传
- 预设：只读 / 读写 / 全权 / 无权限
- 空间配额、文件数配额
- 用户组（组级权限/配额/限速，合并规则：权限取并集、配额与限速取最小）
- `ALLO` 按声明大小预判配额
- 虚拟目录 / 多根目录映射

### 传输控制
- 全局 / 组级 / 用户级三档限速（令牌桶，取最严格）
- 被动端口段配置
- 单 IP 并发上限、空闲超时
- 断点续传（REST STREAM）
- 摘要命令：`HASH` / `XSHA256` / `XCRC`，支持分段范围
- 中断传输记为失败并清理半截文件

### 监控与审计
- 实时连接列表（用户/IP/状态/当前命令/速率）
- 实时日志流（登录、传输、错误）
- 流量与连接统计（可导出 CSV/JSON）
- 系统资源监控（CPU/内存/磁盘）
- Prometheus 指标导出

### 管理端 UI
- 仪表盘：运行状态、连接数、吞吐量、运行时间
- 用户/组 CRUD + 权限矩阵
- 目录映射可视化管理
- 配置在线编辑、校验、热重载
- 配置/数据备份与恢复
- WebClient（浏览器端文件浏览/上传/下载）
- 多语言、深色模式

## 一期取舍

原则：**先把「自己写一个好看又好用的 FTP 服务器」这件事做扎实，不把项目做成 SFTPGo 的劣化版。**

### 纳入一期
- 虚拟用户 + 权限位 + 只读/读写预设（pyftpdlib authorizer 原生支持，成本低）
- 以目录为主体的授权模型：目录挂多账号 + 各自权限，账号也能访问多目录（比原项目「用户持有目录列表」的视角更合理——现实中一个共享目录通常要给多个人用）
- 登录失败自动封禁 + 被动端口段 + 空闲超时（安全刚需）
- 实时连接监控 + 日志流 + 传输统计（UI 的核心卖点，没有这些 UI 就只是个开关）
- 配置可视化编辑 + 热重载
- 深色主题现代 UI（项目初衷）
- 配置备份/恢复（简单，收益高）

### 暂不纳入（原因）
- **SFTP / WebDAV / HTTP 多协议**：pyftpdlib 只做 FTP，加协议等于换引擎，超出「FTP 服务器」范畴。要的话应该直接部署 SFTPGo。
- **用户组 + 三档限速**：个人/小团队场景下用户数个位数，组的合并规则反而增加理解成本。先做用户级限速，够用。
- **S3/GCS/Azure 存储后端**：桌面应用场景是本地/局域网文件共享，云后端用不上。
- **WebClient 浏览器文件管理**：与管理端 UI 是两套交互，一期先把管理端做透。
- **摘要命令 / 配额预判**：协议层高级特性，等有实际需求再加。
- **Prometheus / 系统资源监控**：桌面工具不需要指标生态。

### 架构选型理由
- **pywebview 而非 Electron/Tauri**：用户明确要「双击即用的桌面应用」。pywebview 用系统 WebView2，Python 单语言栈，不用维护 Rust/Node 双工具链，打包体积远小于 Electron。
- **FastAPI 而非直接把逻辑塞进 pywebview 回调**：API 层独立后，UI 可以直接用浏览器调试，后期想加 Web 管理端也只是加个入口。
- **pyftpdlib 而非自研 FTP 引擎**：RFC 959 实现细节极多，自研不产生价值。把精力放在管理和体验上。

> 调研日期：2026-11-30。本文档随项目演进更新。
