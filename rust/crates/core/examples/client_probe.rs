//! 最小客户端探针：连一个已运行的 FTP 服务端，打印每一步结果。
//!
//! 用法：cargo run --example client_probe -- <host:port> <user> <pass>

use suppaftp::FtpStream;

fn main() {
    env_logger::builder()
        .filter_level(log::LevelFilter::Debug)
        .init();

    let args: Vec<String> = std::env::args().collect();
    let addr = args.get(1).cloned().unwrap_or("127.0.0.1:22141".into());
    let user = args.get(2).cloned().unwrap_or("demo".into());
    let pass = args.get(3).cloned().unwrap_or("demo123".into());

    println!("connecting {addr}");
    let mut ftp = FtpStream::connect(&addr).expect("connect");
    println!("welcome: {:?}", ftp.get_welcome_msg());

    ftp.login(&user, &pass).expect("login");
    println!("login ok");

    ftp.set_mode(suppaftp::Mode::Passive);

    // 同一连接连续操作
    match ftp.list(None) {
        Ok(list) => println!("same-conn list: {} entries", list.len()),
        Err(e) => println!("same-conn list ERROR {e}"),
    }
    let _ = ftp.quit();

    // 连续新建连接（模拟 GUI 每次操作新建）
    for i in 0..3 {
        match FtpStream::connect(&addr) {
            Ok(mut c) => {
                if c.login(&user, &pass).is_err() {
                    println!("conn {i}: login failed");
                    continue;
                }
                c.set_mode(suppaftp::Mode::Passive);
                match c.list(None) {
                    Ok(l) => println!("new conn {i}: {} entries", l.len()),
                    Err(e) => println!("new conn {i}: ERROR {e}"),
                }
                let _ = c.quit();
            }
            Err(e) => println!("conn {i}: connect ERROR {e}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
