//! 手动验证用：启动一个 FTP 服务端，按 Ctrl+C 退出。
//!
//! 用法：cargo run --example serve -- <root> <port> <user> <password>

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
    let pass = args.get(4).cloned().unwrap_or_else(|| "demo123".into());

    let salt = "0123456789abcdef0123456789abcdef";
    let cfg = AppConfig {
        server: ServerSettings {
            host: "127.0.0.1".into(),
            port,
            passive_ports: "51200-51230".into(),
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
    let mut server = FtpServer::start(&cfg, &bus, &tokio::runtime::Handle::current())?;
    println!(
        "serving {} on 127.0.0.1:{port} user={user} pass={pass}",
        cfg.shares[0].path
    );

    println!("Ctrl+C 退出");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}
