//! FTP Studio 2.0 入口：Slint 桌面端 + 真实 FTP 服务端。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use ftp_studio_core::{
    AppConfig, AppEvent, EventBus, FtpServer,
    events::{LogLevel, ServerState},
};
use ftp_studio_ui::AppWindow;
use slint::ComponentHandle;

/// UI 与后台共享的状态。
struct AppState {
    cfg: AppConfig,
    bus: EventBus,
    rt: tokio::runtime::Handle,
    server: Option<FtpServer>,
    running: bool,
    endpoint: String,
    connections: i32,
    bytes_out: u64,
    bytes_in: u64,
    started_at: Option<Instant>,
    last_error: Option<String>,
}

impl AppState {
    fn uptime_secs(&self) -> u64 {
        self.started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0)
    }
}

fn config_path() -> PathBuf {
    if let Ok(dir) = std::env::var("APPDATA") {
        return PathBuf::from(dir).join("FTP Studio").join("config-rust.json");
    }
    PathBuf::from("config-rust.json")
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
        format!("{n} B")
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

/// 让 Windows 原生标题栏使用深色。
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
                .unwrap_or_else(|_| "info,libunftp=warn".into()),
        )
        .init();

    let path = config_path();
    let cfg = AppConfig::load(&path)?;
    tracing::info!(config = %path.display(), "配置已加载");

    // 后台 tokio runtime，供 FTP 服务端使用
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let rt_handle = rt.handle().clone();

    let bus = EventBus::default();
    let endpoint = format!("{}:{}", cfg.server.host, cfg.server.port);

    let state = Arc::new(Mutex::new(AppState {
        cfg,
        bus: bus.clone(),
        rt: rt_handle,
        server: None,
        running: false,
        endpoint: endpoint.clone(),
        connections: 0,
        bytes_out: 0,
        bytes_in: 0,
        started_at: None,
        last_error: None,
    }));

    let window = AppWindow::new()?;
    window.set_server_endpoint(endpoint.into());
    window.set_server_running(false);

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

    /// 启动一次 FTP 服务端（供按钮和自动启动共用）。
    fn start_once(state: &Arc<Mutex<AppState>>) {
        let mut s = match state.lock() {
            Ok(v) => v,
            Err(_) => return,
        };
        if s.running {
            return;
        }
        let cfg = s.cfg.clone();
        let bus = s.bus.clone();
        match FtpServer::start(&cfg, &bus, &s.rt) {
            Ok(srv) => {
                s.server = Some(srv);
                s.running = true;
                s.started_at = Some(Instant::now());
                s.last_error = None;
            }
            Err(e) => {
                let msg = format!("启动失败: {e}");
                s.last_error = Some(msg.clone());
                bus.log(LogLevel::Error, msg);
            }
        }
    }

    // 启停回调
    {
        let state = state.clone();
        window.on_toggle_server(move || {
            let running = match state.lock() {
                Ok(v) => v.running,
                Err(_) => return,
            };
            if running {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                if let Some(mut srv) = s.server.take() {
                    srv.stop(&s.bus);
                }
                s.running = false;
                s.started_at = None;
            } else {
                start_once(&state);
            }
        });
    }

    // 配置里开了 auto_start 就自动拉起服务
    {
        let auto = state
            .lock()
            .map(|s| s.cfg.ui.auto_start)
            .unwrap_or(false);
        if auto {
            start_once(&state);
        }
    }

    // 事件总线 → 状态（后台线程）
    {
        let state = state.clone();
        let mut rx = bus.subscribe();
        std::thread::spawn(move || {
            while let Ok(event) = rx.blocking_recv() {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => break,
                };
                match event {
                    AppEvent::ServerState { state: st, .. } => match st {
                        ServerState::Running => s.running = true,
                        ServerState::Stopped => {
                            s.running = false;
                            s.started_at = None;
                        }
                        ServerState::Error(e) => {
                            s.running = false;
                            s.last_error = Some(e);
                        }
                    },
                    AppEvent::Connect { .. } | AppEvent::Login { ok: true, .. } => {
                        s.connections += 1;
                    }
                    AppEvent::Disconnect { .. } | AppEvent::Logout { .. } => {
                        s.connections = (s.connections - 1).max(0);
                    }
                    AppEvent::TransferCompleted { direction, bytes, .. } => match direction {
                        ftp_studio_core::events::Direction::Upload => s.bytes_in += bytes,
                        ftp_studio_core::events::Direction::Download => s.bytes_out += bytes,
                    },
                    AppEvent::TransferProgress(p) => match p.direction {
                        ftp_studio_core::events::Direction::Upload => s.bytes_in += p.transferred,
                        ftp_studio_core::events::Direction::Download => {
                            s.bytes_out += p.transferred
                        }
                    },
                    _ => {}
                }
            }
        });
    }

    // 主线程刷新 UI
    {
        let weak = window.as_weak();
        let state = state.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(400),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                w.set_server_running(s.running);
                w.set_connections(s.connections);
                w.set_bytes_out(fmt_bytes(s.bytes_out).into());
                w.set_bytes_in(fmt_bytes(s.bytes_in).into());
                w.set_uptime(fmt_uptime(s.uptime_secs()).into());
            },
        );
        std::mem::forget(timer);
    }

    window.run()?;

    // 退出时停掉服务端
    if let Ok(mut s) = state.lock() {
        if let Some(mut srv) = s.server.take() {
            srv.stop(&s.bus);
        }
    }
    Ok(())
}
