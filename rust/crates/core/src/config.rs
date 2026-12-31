//! 配置模型。兼容 1.0（Python 版）的 config.json 格式，可直接导入。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const PERMISSION_BITS: &str = "elradfmw";

/// 一条授权：某账号对某共享目录的权限。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    pub user_id: String,
    #[serde(default = "default_permissions")]
    pub permissions: String,
}

impl Grant {
    /// 规范化权限位：去重、按固定顺序。
    pub fn normalized_permissions(&self) -> String {
        PERMISSION_BITS
            .chars()
            .filter(|c| self.permissions.contains(*c))
            .collect()
    }
}

fn default_permissions() -> String {
    PERMISSION_BITS.to_string()
}

/// 共享目录：授权主体。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub grants: Vec<Grant>,
}

fn default_true() -> bool {
    true
}

/// 账号：只管身份。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub password_hash: String,
    #[serde(default)]
    pub salt: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub description: String,
}

/// 本地 FTP 服务端设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// 被动端口段，如 "50000-50100"；空表示由系统随机分配。
    #[serde(default)]
    pub passive_ports: String,
    #[serde(default)]
    pub max_connections: u32,
    #[serde(default)]
    pub max_connections_per_ip: u32,
    #[serde(default = "default_timeout")]
    pub idle_timeout: u64,
    #[serde(default)]
    pub allow_anonymous: bool,
    /// 主动模式默认关闭，防 FTP bounce 攻击。
    #[serde(default)]
    pub active_mode: bool,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(default)]
    pub tls_cert: String,
    #[serde(default)]
    pub tls_key: String,
    #[serde(default = "default_banner")]
    pub banner: String,
}

fn default_host() -> String {
    "0.0.0.0".into()
}
fn default_port() -> u16 {
    21
}
fn default_timeout() -> u64 {
    300
}
fn default_banner() -> String {
    "FTP Studio ready.".into()
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            passive_ports: String::new(),
            max_connections: 0,
            max_connections_per_ip: 0,
            idle_timeout: default_timeout(),
            allow_anonymous: false,
            active_mode: false,
            tls_enabled: false,
            tls_cert: String::new(),
            tls_key: String::new(),
            banner: default_banner(),
        }
    }
}

impl ServerSettings {
    /// 解析被动端口段。
    pub fn passive_port_range(&self) -> Option<(u16, u16)> {
        let (a, b) = self.passive_ports.split_once('-')?;
        let (a, b) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (a > 0 && a <= b).then_some((a, b))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default = "default_true")]
    pub auto_start: bool,
    /// 关闭窗口时隐藏到系统托盘（FTP 服务继续运行）
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// 1.x 遗留字段，保留以免反序列化丢字段
    #[serde(default = "default_engine")]
    pub app_engine: String,
}

fn default_engine() -> String {
    "edge".into()
}

fn default_theme() -> String {
    "dark".into()
}
fn default_lang() -> String {
    "zh-CN".into()
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            language: default_lang(),
            auto_start: true,
            minimize_to_tray: true,
            app_engine: default_engine(),
        }
    }
}

/// 远程 FTP 服务器档案（连接其他机器的 FTP）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProfile {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    /// 明文密码，保存在用户自己的配置目录。后续接入系统凭据管理器。
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_true")]
    pub passive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub server: ServerSettings,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub users: Vec<User>,
    #[serde(default)]
    pub shares: Vec<Share>,
    #[serde(default)]
    pub profiles: Vec<RemoteProfile>,
    /// 保留 Python 版的 log_level 和其他扩展项。
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_version() -> u32 {
    2
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 2,
            server: ServerSettings::default(),
            ui: UiSettings::default(),
            users: Vec::new(),
            shares: Vec::new(),
            profiles: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            let cfg = Self::default();
            cfg.save(path)?;
            return Ok(cfg);
        }
        Self::read_existing(path)
    }

    fn read_existing(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let mut cfg: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| anyhow::anyhow!("配置解析失败，位于第 {} 行", e.line()))?;
        if cfg.ui.app_engine.is_empty() {
            cfg.ui.app_engine = default_engine();
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::ensure;
        ensure!(
            self.version == 2,
            "请先在 Python 版迁移旧配置，或使用对应版本"
        );
        ensure!(self.server.port != 0, "监听端口不能为零");
        ensure!(
            self.server.passive_ports.trim().is_empty()
                || self.server.passive_port_range().is_some(),
            "被动端口范围无效"
        );
        let mut ids = HashSet::new();
        let mut usernames = HashSet::new();
        for user in &self.users {
            ensure!(
                !user.id.trim().is_empty()
                    && !user.username.trim().is_empty()
                    && ids.insert(user.id.as_str())
                    && usernames.insert(user.username.as_str()),
                "账号编号和用户名不能为空或重复"
            );
        }
        let mut share_ids = HashSet::new();
        for share in &self.shares {
            ensure!(
                !share.id.trim().is_empty()
                    && !share.name.trim().is_empty()
                    && !share.path.trim().is_empty()
                    && share_ids.insert(share.id.as_str()),
                "请检查目录编号、名称和路径"
            );
            let mut assigned = HashSet::new();
            for grant in &share.grants {
                ensure!(
                    ids.contains(grant.user_id.as_str()) && assigned.insert(grant.user_id.as_str()),
                    "共享目录引用了未知账号或重复授权"
                );
                ensure!(
                    grant
                        .permissions
                        .chars()
                        .all(|c| PERMISSION_BITS.contains(c)),
                    "请检查共享目录权限"
                );
            }
        }
        let mut names = HashSet::new();
        for account in self.ftp_accounts() {
            ensure!(names.insert(account.ftp_username), "生成的 FTP 登录名重复");
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        self.validate()?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut tmp, self)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }

    /// 编辑期间已有其他客户端保存时，不用旧界面的整份配置覆盖新文件。
    pub fn save_if_unchanged(&self, path: &Path, previous: &Self) -> anyhow::Result<()> {
        let current = Self::read_existing(path)?;
        anyhow::ensure!(
            serde_json::to_value(&current)? == serde_json::to_value(previous)?,
            "配置已在外部修改，请重新打开应用后再保存"
        );
        self.save(path)
    }

    pub fn user(&self, id: &str) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }

    pub fn share(&self, id: &str) -> Option<&Share> {
        self.shares.iter().find(|s| s.id == id)
    }

    /// 把 (目录 × 账号) 授权展开成 FTP 登录账号。
    ///
    /// 规则与 1.0 一致：每个账号按 share 顺序生成登录名，
    /// 第一个 share 用原用户名，后续用 `用户名_2`、`用户名_3`……
    /// 保证老客户端配置不变。
    pub fn ftp_accounts(&self) -> Vec<FtpAccount> {
        let users: HashMap<&str, &User> = self.users.iter().map(|u| (u.id.as_str(), u)).collect();
        let mut seen: HashMap<&str, u32> = HashMap::new();
        let mut out = Vec::new();
        for share in &self.shares {
            if !share.enabled {
                continue;
            }
            for grant in &share.grants {
                let Some(user) = users.get(grant.user_id.as_str()) else {
                    continue;
                };
                if user.disabled {
                    continue;
                }
                let idx = seen.entry(user.id.as_str()).or_insert(0);
                *idx += 1;
                let ftp_username = if *idx == 1 {
                    user.username.clone()
                } else {
                    format!("{}_{}", user.username, idx)
                };
                out.push(FtpAccount {
                    ftp_username,
                    user_id: user.id.clone(),
                    share_id: share.id.clone(),
                    path: PathBuf::from(&share.path),
                    permissions: grant.normalized_permissions(),
                    password_hash: user.password_hash.clone(),
                    salt: user.salt.clone(),
                });
            }
        }
        out
    }
}

/// 展开后的 FTP 登录账号。
#[derive(Debug, Clone)]
pub struct FtpAccount {
    pub ftp_username: String,
    pub user_id: String,
    pub share_id: String,
    pub path: PathBuf,
    pub permissions: String,
    pub password_hash: String,
    pub salt: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AppConfig {
        AppConfig {
            users: vec![
                User {
                    id: "u1".into(),
                    username: "alice".into(),
                    password_hash: "h".into(),
                    salt: "s".into(),
                    disabled: false,
                    description: String::new(),
                },
                User {
                    id: "u2".into(),
                    username: "bob".into(),
                    password_hash: "h".into(),
                    salt: "s".into(),
                    disabled: false,
                    description: String::new(),
                },
            ],
            shares: vec![
                Share {
                    id: "s1".into(),
                    name: "docs".into(),
                    path: "D:/docs".into(),
                    enabled: true,
                    description: String::new(),
                    grants: vec![
                        Grant {
                            user_id: "u1".into(),
                            permissions: "elr".into(),
                        },
                        Grant {
                            user_id: "u2".into(),
                            permissions: "elradfmw".into(),
                        },
                    ],
                },
                Share {
                    id: "s2".into(),
                    name: "media".into(),
                    path: "D:/media".into(),
                    enabled: true,
                    description: String::new(),
                    grants: vec![Grant {
                        user_id: "u1".into(),
                        permissions: "elr".into(),
                    }],
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn incompatible_data_never_replaces_a_valid_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("配置.json");
        let mut cfg = sample();
        cfg.save(&path).unwrap();
        let old = std::fs::read(&path).unwrap();
        cfg.users[1].username = "alice_2".into();
        assert!(cfg.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        cfg = sample();
        cfg.shares[0].grants[0].user_id = "missing".into();
        assert!(cfg.save(&path).is_err());
        cfg = sample();
        cfg.shares[1].grants[0].permissions = "x".into();
        assert!(cfg.save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), old);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn preserves_python_fields_and_honors_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("跨版本.json");
        let mut data = serde_json::to_value(sample()).unwrap();
        data["log_level"] = "DEBUG".into();
        std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let first = AppConfig::load(&path).unwrap();
        let mut second = first.clone();
        second.server.port = 21777;
        second.save(&path).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["log_level"], "DEBUG");
        assert_ne!(stored["ui"]["app_engine"], "");
        assert_eq!(stored["server"]["port"], 21777);
        assert!(first.save_if_unchanged(&path, &first).is_err());
        assert_eq!(AppConfig::load(&path).unwrap().server.port, 21777);
        first.save_if_unchanged(&path, &second).unwrap();
        assert_eq!(AppConfig::load(&path).unwrap().server.port, 21);
        std::fs::remove_file(&path).unwrap();
        assert!(second.save_if_unchanged(&path, &first).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn invalid_ranges_are_not_silently_accepted() {
        for input in ["0-1", "3-2", "9-99999", "80"] {
            let settings = ServerSettings {
                passive_ports: input.into(),
                ..Default::default()
            };
            assert_eq!(settings.passive_port_range(), None);
        }
    }

    #[test]
    fn expands_multiple_shares_into_suffixed_accounts() {
        let cfg = sample();
        let accounts = cfg.ftp_accounts();
        let names: Vec<_> = accounts.iter().map(|a| a.ftp_username.as_str()).collect();
        assert_eq!(names, vec!["alice", "bob", "alice_2"]);
    }

    #[test]
    fn skips_disabled_share_and_user() {
        let mut cfg = sample();
        cfg.shares[1].enabled = false;
        cfg.users[1].disabled = true;
        let names: Vec<_> = cfg
            .ftp_accounts()
            .into_iter()
            .map(|a| a.ftp_username)
            .collect();
        assert_eq!(names, vec!["alice"]);
    }

    #[test]
    fn normalizes_permissions() {
        let g = Grant {
            user_id: "u".into(),
            permissions: "wredflmae".into(),
        };
        assert_eq!(g.normalized_permissions(), "elradfmw");
    }

    #[test]
    fn parses_passive_range() {
        let s = ServerSettings {
            passive_ports: "50000-50100".into(),
            ..Default::default()
        };
        assert_eq!(s.passive_port_range(), Some((50000, 50100)));
    }

    #[test]
    fn roundtrips_v1_config_shape() {
        let json = r#"{
            "version": 2,
            "server": {"host":"0.0.0.0","port":21,"passive_ports":"50000-50100"},
            "ui": {"theme":"dark"},
            "users": [{"id":"u1","username":"A","password_hash":"h","salt":"s"}],
            "shares": [{"id":"s1","name":"C","path":"C:\\","enabled":true,
                        "grants":[{"user_id":"u1","permissions":"elradfmw"}]}]
        }"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.server.port, 21);
        assert_eq!(cfg.ftp_accounts()[0].ftp_username, "A");
    }
}
