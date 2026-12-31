//! 手动验证用：启动一个 FTP 服务端，按 Ctrl+C 退出。
//!
//! 用法：设置 FTP_STUDIO_DEMO_PASSWORD 后运行 cargo run --example serve -- <root> <port> <user>
//! 提供 FTP_STUDIO_DEMO_CERT 和 FTP_STUDIO_DEMO_KEY 可验证显式 FTPS。

use std::path::PathBuf;

use ftp_studio_core::{
    AppConfig, EventBus, FtpServer,
    config::{Grant, ServerSettings, Share, User},
    server::auth::hash_password,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).map(String::as_str).unwrap_or("."));
    let port: u16 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(22141);
    let user = args.get(3).cloned().unwrap_or_else(|| "demo".into());
    let pass = std::env::var("FTP_STUDIO_DEMO_PASSWORD")
        .ok()
        .or_else(|| args.get(4).cloned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("请为本地测试设置临时口令 FTP_STUDIO_DEMO_PASSWORD"))?;
    let cert = std::env::var("FTP_STUDIO_DEMO_CERT").ok();
    let key = std::env::var("FTP_STUDIO_DEMO_KEY").ok();

    let salt = "0123456789abcdef0123456789abcdef";
    let cfg = AppConfig {
        server: ServerSettings {
            host: "127.0.0.1".into(),
            port,
            passive_ports: "51200-51230".into(),
            tls_enabled: cert.is_some() || key.is_some(),
            tls_cert: cert.unwrap_or_default(),
            tls_key: key.unwrap_or_default(),
            ..Default::default()
        },
        users: vec![User {
            id: "u1".into(),
            username: user.clone(),
            password_hash: hash_password(&pass, salt),
            salt: salt.into(),
            disabled: false,
            description: String::new(),
        }],
        shares: vec![Share {
            id: "s1".into(),
            name: "demo".into(),
            path: root.to_string_lossy().to_string(),
            enabled: true,
            description: String::new(),
            grants: vec![Grant {
                user_id: "u1".into(),
                permissions: "elradfmw".into(),
            }],
        }],
        ..Default::default()
    };

    let bus = EventBus::default();
    let _server = FtpServer::start(&cfg, &bus, &tokio::runtime::Handle::current())?;
    println!(
        "serving {} on 127.0.0.1:{port} user={user}",
        cfg.shares[0].path
    );

    println!("Ctrl+C 退出");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}
