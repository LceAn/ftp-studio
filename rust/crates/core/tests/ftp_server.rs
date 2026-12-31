//! 端到端：启动真实 FTP 服务端，用 suppaftp 客户端登录、列目录、上传下载。

use std::path::PathBuf;

use ftp_studio_core::{
    AppConfig, EventBus, FtpServer,
    config::{Grant, ServerSettings, Share, User},
    server::auth::hash_password,
};

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ftp-studio-test-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), b"hello from ftp studio").unwrap();
    dir
}

fn build_config(root: &PathBuf, port: u16) -> AppConfig {
    let salt = "00112233445566778899aabbccddeeff";
    AppConfig {
        server: ServerSettings {
            host: "127.0.0.1".into(),
            port,
            passive_ports: "51000-51050".into(),
            ..Default::default()
        },
        users: vec![User {
            id: "u1".into(),
            username: "alice".into(),
            password_hash: hash_password("secret123", salt),
            salt: salt.into(),
            disabled: false,
            description: String::new(),
        }],
        shares: vec![Share {
            id: "s1".into(),
            name: "test".into(),
            path: root.to_string_lossy().to_string(),
            enabled: true,
            description: String::new(),
            grants: vec![Grant {
                user_id: "u1".into(),
                permissions: "elradfmw".into(),
            }],
        }],
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn server_allows_login_list_and_transfer() {
    let root = temp_root("basic");
    let cfg = build_config(&root, 22121);
    let bus = EventBus::default();
    let handle = tokio::runtime::Handle::current();

    let mut server = FtpServer::start(&cfg, &bus, &handle).expect("服务端应该能启动");

    // 等监听就绪
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let result = tokio::task::spawn_blocking(move || {
        let mut ftp = suppaftp::FtpStream::connect("127.0.0.1:22121").expect("应能连接");
        ftp.login("alice", "secret123").expect("登录应成功");
        let pwd = ftp.pwd().unwrap_or_default();

        let list = ftp.list(None).expect("列目录应成功");
        let has_hello = list.iter().any(|l| l.contains("hello.txt"));

        // 上传
        ftp.put_file("uploaded.txt", &mut std::io::Cursor::new(b"uploaded".to_vec()))
            .expect("上传应成功");

        // 下载
        let cursor = ftp.retr_as_buffer("hello.txt").expect("下载应成功");
        let out = cursor.into_inner();

        ftp.quit().ok();
        (pwd, has_hello, out)
    })
    .await
    .unwrap();

    server.stop(&bus);
    let _ = std::fs::remove_dir_all(&root);

    assert_eq!(result.0, "/", "登录后应位于根目录");
    assert!(result.1, "目录列表应包含 hello.txt");
    assert_eq!(result.2, b"hello from ftp studio");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn server_rejects_wrong_password() {
    let root = temp_root("badpass");
    let cfg = build_config(&root, 22122);
    let bus = EventBus::default();
    let handle = tokio::runtime::Handle::current();

    let mut server = FtpServer::start(&cfg, &bus, &handle).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let result = tokio::task::spawn_blocking(move || {
        let mut ftp = suppaftp::FtpStream::connect("127.0.0.1:22122").expect("应能连接");
        ftp.login("alice", "wrong-password").is_err()
    })
    .await
    .unwrap();

    server.stop(&bus);
    let _ = std::fs::remove_dir_all(&root);

    assert!(result, "错误密码应被拒绝");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn server_rejects_unknown_user() {
    let root = temp_root("baduser");
    let cfg = build_config(&root, 22123);
    let bus = EventBus::default();
    let handle = tokio::runtime::Handle::current();

    let mut server = FtpServer::start(&cfg, &bus, &handle).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    let result = tokio::task::spawn_blocking(move || {
        let mut ftp = suppaftp::FtpStream::connect("127.0.0.1:22123").expect("应能连接");
        ftp.login("nobody", "whatever").is_err()
    })
    .await
    .unwrap();

    server.stop(&bus);
    let _ = std::fs::remove_dir_all(&root);

    assert!(result, "未知用户应被拒绝");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_with_missing_material_must_not_start_plaintext() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = build_config(&root.path().to_path_buf(), 22124);
    cfg.server.tls_enabled = true;
    cfg.server.tls_cert = root.path().join("missing.pem").to_string_lossy().into_owned();
    cfg.server.tls_key = root.path().join("missing.key").to_string_lossy().into_owned();
    let bus = EventBus::default();
    let result = FtpServer::start(&cfg, &bus, &tokio::runtime::Handle::current());
    assert!(result.is_err(), "FTPS setup must fail before accepting any client");
}
