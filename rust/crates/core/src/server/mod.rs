//! 本地 FTP 服务端：基于 libunftp，按「目录 × 账号」授权展开登录账号。
//!
//! 存储模型说明：libunftp 的 Filesystem 根目录是服务端级别的，
//! 用户的 `home` 只能是它下面的相对路径。因此我们把所有共享目录
//! 收敛到同一个盘符根（如 `C:\`），每个账号的 home 用相对路径表达。
//! 跨盘符的共享目录无法用单实例支持，会明确报错而不是静默出错。

pub mod auth;

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use libunftp::ServerBuilder;
use libunftp::notification::{
    DataEvent, DataListener, EventMeta, PresenceEvent, PresenceListener,
};
use tokio::sync::oneshot;

use crate::events::Direction;

use crate::config::{AppConfig, Share};
use crate::events::{AppEvent, EventBus, LogLevel, ServerState};

use auth::{Account, ConfigAuthenticator, FtpUser, FtpUserProvider};

/// 把 libunftp 的传输完成事件转成应用事件。
#[derive(Debug)]
struct BusDataListener {
    bus: EventBus,
}

#[async_trait]
impl DataListener for BusDataListener {
    async fn receive_data_event(&self, event: DataEvent, meta: EventMeta) {
        match event {
            DataEvent::Put { path, bytes } => {
                self.bus.publish(AppEvent::TransferCompleted {
                    direction: Direction::Upload,
                    file: path,
                    bytes,
                    user: meta.username,
                });
            }
            DataEvent::Got { path, bytes } => {
                self.bus.publish(AppEvent::TransferCompleted {
                    direction: Direction::Download,
                    file: path,
                    bytes,
                    user: meta.username,
                });
            }
            _ => {}
        }
    }
}

/// 把登录/登出事件转成应用事件，用于活动连接计数。
#[derive(Debug)]
struct BusPresenceListener {
    bus: EventBus,
}

#[async_trait]
impl PresenceListener for BusPresenceListener {
    async fn receive_presence_event(&self, event: PresenceEvent, meta: EventMeta) {
        match event {
            PresenceEvent::LoggedIn => self.bus.publish(AppEvent::Login {
                user: meta.username,
                ip: String::new(),
                ok: true,
            }),
            PresenceEvent::LoggedOut => self.bus.publish(AppEvent::Logout {
                user: meta.username,
            }),
        }
    }
}

/// 运行中的 FTP 服务端句柄。
pub struct FtpServer {
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    endpoint: String,
}

impl FtpServer {
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// 按当前配置启动服务端。必须传入 tokio runtime handle。
    pub fn start(
        cfg: &AppConfig,
        bus: &EventBus,
        rt: &tokio::runtime::Handle,
    ) -> Result<Self> {
        cfg.validate()?;
        if cfg.server.tls_enabled
            && (cfg.server.tls_cert.trim().is_empty() || cfg.server.tls_key.trim().is_empty())
        {
            bail!("启用 FTPS 需要证书和私钥");
        }
        let root = common_root(&cfg.shares)?;
        let accounts = build_accounts(cfg, &root);

        if accounts.is_empty() {
            bail!("没有可登录的账号：请先在「共享目录」里给账号授权，或检查账号是否被禁用");
        }

        let addr = format!("{}:{}", cfg.server.host, cfg.server.port);
        let greeting: &'static str = Box::leak(cfg.server.banner.clone().into_boxed_str());

        let authenticator = Arc::new(ConfigAuthenticator::new(accounts.clone()));
        let provider = Arc::new(FtpUserProvider::new(accounts));

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let fs_root = root.clone();
        let mut builder = ServerBuilder::<_, FtpUser>::with_user_detail_provider(
            Box::new(move || {
                unftp_sbe_fs::Filesystem::new(fs_root.clone())
                    .expect("共享目录根不可用")
            }),
            provider,
        )
        .authenticator(authenticator)
        .greeting(greeting)
        .idle_session_timeout(cfg.server.idle_timeout)
        .shutdown_indicator(async move {
            let _ = shutdown_rx.await;
            libunftp::options::Shutdown::new()
        })
        .notify_data(BusDataListener { bus: bus.clone() })
        .notify_presence(BusPresenceListener { bus: bus.clone() });

        if let Some((start, end)) = cfg.server.passive_port_range() {
            builder = builder.passive_ports(start..=end);
        }

        if cfg.server.tls_enabled {
            builder = builder
                .ftps(&cfg.server.tls_cert, &cfg.server.tls_key)
                .ftps_required(true, true);
        }

        let server = builder.build().context("构建 FTP 服务端失败")?;
        let addr_for_log = addr.clone();
        let bus_for_task = bus.clone();

        let task = rt.spawn(async move {
            if let Err(e) = server.listen(addr_for_log.clone()).await {
                bus_for_task.publish(AppEvent::ServerState {
                    state: ServerState::Error(e.to_string()),
                    message: format!("FTP 服务异常退出: {e}"),
                });
            }
        });

        bus.publish(AppEvent::ServerState {
            state: ServerState::Running,
            message: format!("FTP 服务已启动 {addr}"),
        });
        bus.log(LogLevel::Info, format!("FTP 服务监听 {addr}，根目录 {}", root.display()));

        Ok(Self {
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
            endpoint: addr,
        })
    }

    /// 停止服务端。
    pub fn stop(&mut self, bus: &EventBus) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        bus.publish(AppEvent::ServerState {
            state: ServerState::Stopped,
            message: "FTP 服务已停止".into(),
        });
        bus.log(LogLevel::Info, "FTP 服务已停止");
    }
}

/// 检测目录是否可写。
///
/// 直接在目标目录建一个探针文件：Windows 上 `C://` 根对普通用户
/// 只有 AppendData（能建子目录、不能建文件），所以只能实测。
pub fn is_dir_writable(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let probe = path.join(".ftp-studio-write-probe");
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 求所有启用共享目录的共同盘符根。
fn common_root(shares: &[Share]) -> Result<PathBuf> {
    let roots: Vec<PathBuf> = shares
        .iter()
        .filter(|s| s.enabled)
        .map(|s| volume_root(&s.path))
        .collect();

    if roots.is_empty() {
        bail!("没有启用的共享目录");
    }

    let first = &roots[0];
    for r in &roots {
        if r != first {
            bail!(
                "共享目录跨盘符（{} 与 {}），当前版本要求它们在同一盘符下",
                first.display(),
                r.display()
            );
        }
    }
    Ok(first.clone())
}

/// 取路径的卷根（Windows 是 `C:\`，Unix 是 `/`）。
fn volume_root(path: &str) -> PathBuf {
    let p = Path::new(path);
    let mut root = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => root.push(c.as_os_str()),
            _ => break,
        }
    }
    if root.as_os_str().is_empty() {
        PathBuf::from(path)
    } else {
        root
    }
}

/// 把共享目录路径转成相对卷根的 FTP home（以 `/` 开头、`/` 分隔）。
fn relative_home(path: &str, root: &Path) -> PathBuf {
    let p = Path::new(path);
    let rel = p.strip_prefix(root).unwrap_or(p);
    let mut out = String::from("/");
    let mut first = true;
    for part in rel.components() {
        if let Component::Normal(s) = part {
            if !first {
                out.push('/');
            }
            out.push_str(&s.to_string_lossy());
            first = false;
        }
    }
    PathBuf::from(out)
}

/// 把配置展开成可登录账号。
fn build_accounts(cfg: &AppConfig, _root: &Path) -> Vec<Account> {
    cfg.ftp_accounts()
        .into_iter()
        .map(|a| Account {
            ftp_username: a.ftp_username,
            password_hash: a.password_hash,
            salt: a.salt,
            // libunftp/unftp-sbe-fs 要求 home 是**绝对路径**且必须是 storage root 的后代
            // （Filesystem::enter 会做 strip_prefix 校验）。
            home: a.path.clone(),
            // 1.x 的权限位里没有写权限就算只读
            readonly: !a.permissions.contains('w'),
        })
        .collect()
}

/// 账号视图，给 UI 展示「登录名 → 目录 → 权限」。
pub fn account_views(cfg: &AppConfig) -> Vec<AccountView> {
    let root = common_root(&cfg.shares).ok();
    cfg.ftp_accounts()
        .into_iter()
        .map(|a| AccountView {
            ftp_username: a.ftp_username,
            path: a.path.to_string_lossy().to_string(),
            ftp_home: root
                .as_ref()
                .map(|r| relative_home(&a.path.to_string_lossy(), r).to_string_lossy().to_string())
                .unwrap_or_else(|| a.path.to_string_lossy().to_string()),
            permissions: a.permissions,
        })
        .collect()
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AccountView {
    pub ftp_username: String,
    pub path: String,
    pub ftp_home: String,
    pub permissions: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_drive_root() {
        assert_eq!(volume_root("C:\\Users\\a\\docs"), PathBuf::from("C:\\"));
        assert_eq!(volume_root("D:\\"), PathBuf::from("D:\\"));
    }

    #[test]
    fn builds_relative_home() {
        let root = PathBuf::from("C:\\");
        assert_eq!(
            relative_home("C:\\Users\\a\\docs", &root),
            PathBuf::from("/Users/a/docs")
        );
        assert_eq!(relative_home("C:\\", &root), PathBuf::from("/"));
    }

    #[test]
    fn rejects_cross_drive_shares() {
        let shares = vec![
            Share {
                id: "1".into(),
                name: "a".into(),
                path: "C:\\docs".into(),
                enabled: true,
                description: String::new(),
                grants: vec![],
            },
            Share {
                id: "2".into(),
                name: "b".into(),
                path: "D:\\media".into(),
                enabled: true,
                description: String::new(),
                grants: vec![],
            },
        ];
        assert!(common_root(&shares).is_err());
    }
}
