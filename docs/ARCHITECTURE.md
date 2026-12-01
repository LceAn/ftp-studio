# FTP Studio 2.0 架构设计

## 定位转变

**1.0 是「一个 FTP 服务器」；2.0 是「FTP 统一管理平台」。**

对标关系：Termius 之于 SSH，就是 2.0 之于 FTP。

三类能力：

| 能力 | 说明 |
|---|---|
| **本地服务端** | 在本机开 FTP 服务，管理共享目录、账号、权限（1.0 已有） |
| **远程服务器管理** | 保存并管理多个外部 FTP/FTPS 服务器，统一监控状态 |
| **客户端** | 双栏文件管理器，本地 ↔ 远程拖拽传输、传输队列 |

## 技术栈

| 层 | 选型 | 理由 |
|---|---|---|
| 语言 | Rust (stable) | 内存安全、单二进制、性能好 |
| UI | **Slint** | 纯原生渲染、无 WebView；声明式语法支持圆角/渐变/阴影/动画，能做到接近现代 Web 的精致度 |
| FTP 服务端 | `libunftp` | Rust 生态成熟的 FTP/FTPS 服务端库，支持虚拟文件系统 |
| FTP 客户端 | `suppaftp` | 支持 FTPS、被动/主动模式、断点续传 |
| SFTP（后续） | `russh` / `russh-sftp` | 纯 Rust SSH 实现 |
| 异步运行时 | `tokio` | 事实标准 |
| 配置 | `serde` + JSON | 与 1.0 配置格式兼容，可平滑迁移 |
| 密码存储 | `keyring` | 存系统凭据管理器，不落盘明文 |

### 为什么不用 Tauri

用户明确要「不是套壳 Web」。Tauri 本质仍是 WebView，Slint 是原生渲染。
代价：没有现成组件库，表格/树形控件要自己实现；换来的是真正的原生体验和更小的运行时依赖。

## 功能模块

```
ftp-studio/
├── crates/
│   ├── core/                 # 与 UI 无关的核心逻辑
│   │   ├── config/           # 配置模型、迁移、持久化
│   │   ├── server/           # 本地 FTP 服务端（libunftp 封装）
│   │   ├── client/           # FTP 客户端连接池（suppaftp）
│   │   ├── profiles/         # 远程服务器档案（连接信息、凭据引用）
│   │   ├── transfer/         # 传输队列、并发调度、断点续传、重试
│   │   └── events/           # 事件总线（连接/传输/错误）
│   └── ui/                   # Slint 界面
│       ├── pages/
│       │   ├── dashboard.slint    # 统一仪表盘：所有服务器状态
│       │   ├── local-server.slint # 本地服务端：共享目录、账号、权限
│       │   ├── connections.slint  # 远程服务器：增删改查、连通性测试
│       │   └── file-manager.slint # 双栏文件管理器 + 传输队列
│       └── components/
│           ├── sidebar.slint
│           ├── status-badge.slint
│           ├── transfer-item.slint
│           └── theme.slint        # 设计 token：颜色、圆角、间距、字体
└── app/                      # 入口，组装 core + ui
```

## 关键设计

### 1. 服务端与客户端解耦

`core::server` 和 `core::client` 互不依赖，都通过 `core::events` 向上报告状态。
UI 只订阅事件，不关心底层是本地服务还是远程连接。

### 2. 传输队列是一等公民

所有上传/下载都进队列，统一调度：
- 并发上限（可配置，默认 2 个同时传输）
- 断点续传（`REST` 命令）
- 失败自动重试（指数退避）
- 暂停/恢复/取消
- 速度与剩余时间计算（滑动窗口）

### 3. 凭据不进配置文件

`profiles.json` 只存 `credential_ref`，真实密码进系统凭据管理器（Windows Credential Manager / macOS Keychain）。
1.0 的 PBKDF2 哈希只适用于本地服务端账号；远程连接需要可逆存储，必须用 keyring。

### 4. 事件流

```rust
enum AppEvent {
    ServerState { id: ServerId, state: Running | Stopped | Error(String) },
    Connection { id: ServerId, user: String, ip: String, action: Connect | Disconnect },
    TransferProgress { id: TransferId, transferred: u64, total: u64, speed: f64 },
    TransferDone { id: TransferId, result: Ok | Err(String) },
    Log { level: Level, target: String, message: String },
}
```
UI 用 Slint 的 `invoke_from_event_loop` 接收，避免跨线程直接操作 UI。

## 分阶段计划

### Phase 1：连接问题彻底解决 + 骨架（当前）
- 定位并修复其他电脑连不上的问题
- 搭 Rust workspace、Slint 窗口、主题系统
- 完成配置模型（兼容 1.0 的 config.json）

### Phase 2：本地服务端（Rust 重写）
- libunftp 集成，共享目录、账号、权限
- 实时连接/传输事件
- 对标 1.0 全部功能，验证通过后替换 Python 版

### Phase 3：远程服务器管理
- 服务器档案 CRUD、凭据存 keyring
- 连通性测试、状态轮询、健康检查
- 统一仪表盘

### Phase 4：客户端文件管理器
- 双栏浏览（本地 / 远程）
- 拖拽传输、传输队列 UI
- 断点续传、冲突处理

## 与 1.0 的关系

1.0（Python 版）**保留可用**，作为过渡：
- 配置格式兼容，2.0 可以直接导入
- 2.0 Phase 2 完成并验证后，才建议切换
- 不删旧代码，避免用户两头落空

## 风险

| 风险 | 应对 |
|---|---|
| Slint 复杂控件（文件树、虚拟滚动表格）开发量大 | 先做最小可用版本，用 `for` 循环 + `ListView` 起步 |
| libunftp 与 pyftpdlib 行为差异 | Phase 2 做协议级回归测试（用 ftplib 脚本对比） |
| 跨平台打包 | 先保证 Windows 可用，macOS/Linux 后续 |
| 远程 FTP 服务器兼容性 | suppaftp 支持标准 FTP/FTPS；SFTP 单独用 russh |
