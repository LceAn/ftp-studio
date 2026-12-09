//! 配置模型。兼容 1.0（Python 版）的 config.json 格式，可直接导入。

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
        Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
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
    #[serde(default)]
    pub app_engine: String,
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
            app_engine: String::new(),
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
        let text = std::fs::read_to_string(path)?;
        let cfg: Self = serde_json::from_str(&text)
            .map_err(|e| anyhow::anyhow!("配置文件 {} 解析失败: {e}", path.display()))?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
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
        let mut seen: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        let mut out = Vec::new();
        for share in &self.shares {
            if !share.enabled {
                continue;
            }
            for grant in &share.grants {
                let Some(user) = self.user(&grant.user_id) else {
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
