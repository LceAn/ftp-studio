//! FTP Studio 2.0 入口。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use ftp_studio_core::{AppConfig, AppEvent, EventBus, events::LogLevel, events::ServerState};
use ftp_studio_ui::AppWindow;
use slint::ComponentHandle;

/// UI 线程与后台线程之间共享的状态快照。
#[derive(Debug, Default, Clone)]
struct UiState {
    running: bool,
    endpoint: String,
    connections: i32,
    bytes_out: u64,
    bytes_in: u64,
    uptime_secs: u64,
    version: String,
}

fn config_path() -> PathBuf {
    if let Ok(dir) = std::env::var("APPDATA") {
        return PathBuf::from(dir).join("FTP Studio").join("config.json");
    }
    PathBuf::from("config.json")
}

fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n == 0 {
        return "0 B".into();
    }
    let mut value = n as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{} {}", n, UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[idx])
    }
}

fn fmt_uptime(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// 让 Windows 原生标题栏使用深色，避免跟深色界面割裂。
///
/// 用 FindWindowW 按标题拿句柄，绕开 raw-window-handle 的 trait 版本问题。
#[cfg(windows)]
fn apply_dark_titlebar() {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

    let title: Vec<u16> = "FTP Studio\0".encode_utf16().collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let dark: i32 = 1;
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE（1809+），19 兼容旧版本
        for attr in [20u32, 19u32] {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                attr,
                &dark as *const i32 as *const core::ffi::c_void,
                size_of::<i32>() as u32,
            );
        }
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let path = config_path();
    let cfg = AppConfig::load(&path)?;
    tracing::info!(config = %path.display(), "配置已加载");

    let bus = EventBus::default();
    let endpoint = format!("{}:{}", cfg.server.host, cfg.server.port);

    let state = Arc::new(Mutex::new(UiState {
        running: false,
        endpoint: endpoint.clone(),
        version: "2.0.0-alpha.1".into(),
        ..Default::default()
    }));

    let window = AppWindow::new()?;
    window.set_server_endpoint(endpoint.into());
    window.set_server_running(false);

    // 深色系统标题栏（Windows 10 1809+）：窗口创建是异步的，延迟设置
    #[cfg(windows)]
    {
        window.show()?;
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(300),
            || apply_dark_titlebar(),
        );
        std::mem::forget(timer);
    }

    // 启动/停止：Phase 1 只切状态，Phase 2 接 libunftp 真实服务端
    {
        let state = state.clone();
        let bus = bus.clone();
        window.on_toggle_server(move || {
            let mut s = state.lock().unwrap();
            s.running = !s.running;
            let running = s.running;
            drop(s);
            bus.publish(AppEvent::ServerState {
                state: if running {
                    ServerState::Running
                } else {
                    ServerState::Stopped
                },
                message: if running {
                    "FTP 服务已启动（Phase 2 接入真实服务端）".into()
                } else {
                    "FTP 服务已停止".into()
                },
            });
            bus.log(
                LogLevel::Info,
                if running { "服务启动" } else { "服务停止" },
            );
        });
    }

    // 事件总线 -> 共享状态（后台线程）
    {
        let state = state.clone();
        let mut rx = bus.subscribe();
        std::thread::spawn(move || {
            while let Ok(event) = rx.blocking_recv() {
                let mut s = state.lock().unwrap();
                match event {
                    AppEvent::ServerState { state: st, .. } => {
                        s.running = matches!(st, ServerState::Running);
                    }
                    AppEvent::Connect { .. } => {
                        s.connections += 1;
                    }
                    AppEvent::Disconnect { .. } => {
                        s.connections = (s.connections - 1).max(0);
                    }
                    AppEvent::TransferProgress(p) => match p.direction {
                        ftp_studio_core::events::Direction::Upload => {
                            s.bytes_in += p.transferred
                        }
                        ftp_studio_core::events::Direction::Download => {
                            s.bytes_out += p.transferred
                        }
                    },
                    _ => {}
                }
            }
        });
    }

    // 主线程 Timer 把共享状态刷到 UI（Slint 组件不能跨线程操作）
    {
        let weak = window.as_weak();
        let state = state.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(250),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let s = match state.lock() {
                    Ok(v) => v.clone(),
                    Err(_) => return,
                };
                w.set_server_running(s.running);
                w.set_connections(s.connections);
                w.set_bytes_out(fmt_bytes(s.bytes_out).into());
                w.set_bytes_in(fmt_bytes(s.bytes_in).into());
                w.set_uptime(fmt_uptime(s.uptime_secs).into());
            },
        );
        // Timer 必须活得和窗口一样久
        std::mem::forget(timer);
    }

    window.run()?;
    Ok(())
}
