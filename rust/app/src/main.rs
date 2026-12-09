//! FTP Studio 2.0 入口：Slint 桌面端 + 真实 FTP 服务端。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use ftp_studio_core::{
    AppConfig, AppEvent, EventBus, FtpServer, RemoteProfile,
    client,
    events::{LogLevel, ServerState},
};
use ftp_studio_core::config::{Grant, Share, User};
use ftp_studio_core::server::auth::hash_password;
use ftp_studio_ui::{AppTray, AppWindow, GrantRow, ServerItem, ShareItem, UserItem};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

/// 授权弹窗里的草稿行。
#[derive(Debug, Clone)]
struct GrantDraft {
    user_id: String,
    username: String,
    granted: bool,
    perms: String,
}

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
    /// 每台远程服务器的连接状态：(文案, 是否成功)
    profile_status: Vec<(String, bool)>,
    /// 最近的事件日志（新的在前）
    logs: Vec<String>,
    grant_draft: Vec<GrantDraft>,
    grant_share_index: usize,
}

impl AppState {
    fn uptime_secs(&self) -> u64 {
        self.started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0)
    }
}

/// 追加一条带时间戳的日志，最多保留 200 条。
fn push_log(state: &mut AppState, message: impl Into<String>) {
    state.logs.insert(0, format!("{}  {}", now_hms(), message.into()));
    state.logs.truncate(200);
}

/// 单实例保护：托盘常驻时再次双击 exe，不应该起第二个进程去抢 21 端口。
#[cfg(windows)]
mod single_instance {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    /// 返回 true 表示可以继续启动；false 表示已有实例在跑，本进程应立即退出。
    pub fn acquire() -> bool {
        unsafe {
            let name: Vec<u16> = "FTPStudioSingleInstanceMutex\0".encode_utf16().collect();
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            let err = GetLastError();
            if handle.is_null() {
                // 创建失败不阻塞启动，最坏情况退化成多实例
                return true;
            }
            if err == ERROR_ALREADY_EXISTS {
                // 把已有窗口拉到前台
                let cls: Vec<u16> = "Window Class\0".encode_utf16().collect();
                let title: Vec<u16> = "FTP Studio\0".encode_utf16().collect();
                // 不同 windows-sys 版本里 HWND 可能是 *mut c_void 或 usize，
                // 统一先转成 isize 比较，再转回指针使用。
                let raw = FindWindowW(cls.as_ptr(), title.as_ptr()) as isize;
                if raw != 0 {
                    let hwnd = raw as *mut core::ffi::c_void;
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                return false;
            }
            // 句柄故意不关闭：进程存活期间一直持有，保证互斥有效
            true
        }
    }
}

/// 判断某个配置文件是否"有内容"（至少有一个账号或共享目录）。
///
/// 空配置会让服务端启动直接失败（"没有可登录的账号"），
/// 所以查找时跳过它，避免 %APPDATA% 下的空壳挡住真正的配置。
fn config_has_content(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<AppConfig>(&s).ok())
        .map(|c| !c.users.is_empty() || !c.shares.is_empty())
        .unwrap_or(false)
}

/// 配置文件查找顺序（与 1.x 兼容，便于直接接管现有配置）：
/// 1. `FTP_STUDIO_CONFIG` 环境变量
/// 2. exe 同目录的 config.json（1.x 的行为）
/// 3. 1.x 的安装目录（历史配置）
/// 4. `%APPDATA%\FTP Studio\config.json`
///
/// 前三个位置里优先选"有内容"的；都没有内容才退回 APPDATA。
fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("FTP_STUDIO_CONFIG") {
        return PathBuf::from(p);
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("config.json"));
        }
    }
    candidates.push(PathBuf::from(r"D://Win//ftp-studio//config.json"));
    let appdata = std::env::var("APPDATA")
        .map(|d| PathBuf::from(d).join("FTP Studio").join("config.json"))
        .unwrap_or_else(|_| PathBuf::from("config.json"));

    for c in &candidates {
        if c.exists() && config_has_content(c) {
            return c.clone();
        }
    }

    // 没有可用的有内容配置：用 APPDATA（可写，方便用户新建）
    if candidates.iter().any(|c| c == &appdata) || !appdata.exists() {
        return appdata;
    }
    candidates
        .into_iter()
        .find(|c| c.exists())
        .unwrap_or(appdata)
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

/// 本地时间 HH:MM:SS（固定 UTC+8，避免引入时区库）
fn now_hms() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = (secs + 8 * 3600) % 86400;
    format!("{:02}:{:02}:{:02}", local / 3600, (local % 3600) / 60, local % 60)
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
    // 单实例：已有实例（通常在托盘）时，本次启动直接退出并激活那个窗口
    #[cfg(windows)]
    if !single_instance::acquire() {
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,libunftp=warn".into()),
        )
        .init();

    let path = config_path();
    let path_shared = Arc::new(path.clone());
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
        rt: rt_handle.clone(),
        server: None,
        running: false,
        endpoint: endpoint.clone(),
        connections: 0,
        bytes_out: 0,
        bytes_in: 0,
        started_at: None,
        last_error: None,
        profile_status: Vec::new(),
        logs: Vec::new(),
        grant_draft: Vec::new(),
        grant_share_index: 0,
    }));

    let window = AppWindow::new()?;
    window.set_server_endpoint(endpoint.into());
    window.set_server_running(false);

    // ---------- 远程服务器列表 ----------
    let build_items = |cfg: &AppConfig, status: &[(String, bool)]| -> Vec<ServerItem> {
        cfg.profiles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let (text, ok) = status
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| ("未连接".to_string(), false));
                ServerItem {
                    id: p.id.clone().into(),
                    name: p.name.clone().into(),
                    address: format!("{}:{}", p.host, p.port).into(),
                    status: text.into(),
                    ok,
                }
            })
            .collect()
    };

    fn build_users(cfg: &AppConfig) -> Vec<UserItem> {
        cfg.users
            .iter()
            .map(|u| {
                let n = cfg
                    .shares
                    .iter()
                    .filter(|s| s.grants.iter().any(|g| g.user_id == u.id))
                    .count();
                UserItem {
                    id: u.id.clone().into(),
                    username: u.username.clone().into(),
                    detail: if n == 0 {
                        "未授权任何目录".to_string()
                    } else {
                        format!("{n} 个目录授权")
                    }
                    .into(),
                    disabled: u.disabled,
                }
            })
            .collect()
    }

    fn build_shares(cfg: &AppConfig) -> Vec<ShareItem> {
        cfg.shares
            .iter()
            .map(|s| {
                let names: Vec<String> = s
                    .grants
                    .iter()
                    .filter_map(|g| cfg.user(&g.user_id).map(|u| u.username.clone()))
                    .collect();
                let writable =
                    ftp_studio_core::server::is_dir_writable(std::path::Path::new(&s.path));
                let who = if names.is_empty() {
                    "未授权任何账号".to_string()
                } else {
                    format!("{} 可访问", names.join(", "))
                };
                ShareItem {
                    id: s.id.clone().into(),
                    name: s.name.clone().into(),
                    path: s.path.clone().into(),
                    detail: format!("{who} · {}", if writable { "可写" } else { "只读" }).into(),
                    enabled: s.enabled,
                    writable,
                }
            })
            .collect()
    }

    fn refresh_models(
        state: &Arc<Mutex<AppState>>,
        users_model: &std::rc::Rc<VecModel<UserItem>>,
        shares_model: &std::rc::Rc<VecModel<ShareItem>>,
    ) {
        let s = match state.lock() {
            Ok(v) => v,
            Err(_) => return,
        };
        users_model.set_vec(build_users(&s.cfg));
        shares_model.set_vec(build_shares(&s.cfg));
    }

    /// 配置变更后：保存并重启服务端（如果正在运行）。
    fn apply_config_change(state: &Arc<Mutex<AppState>>, path: &std::path::Path) {
        let mut s = match state.lock() {
            Ok(v) => v,
            Err(_) => return,
        };
        let _ = s.cfg.save(path);
        s.endpoint = format!("{}:{}", s.cfg.server.host, s.cfg.server.port);
        if s.running {
            if let Some(mut srv) = s.server.take() {
                srv.stop(&s.bus);
            }
            s.running = false;
            s.started_at = None;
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
    }

    let initial_users = {
        let s = state.lock().unwrap();
        build_users(&s.cfg)
    };
    let initial_shares = {
        let s = state.lock().unwrap();
        build_shares(&s.cfg)
    };
    let users_model: std::rc::Rc<VecModel<UserItem>> =
        std::rc::Rc::new(VecModel::from(initial_users));
    let shares_model: std::rc::Rc<VecModel<ShareItem>> =
        std::rc::Rc::new(VecModel::from(initial_shares));
    window.set_users(ModelRc::from(users_model.clone()));
    window.set_shares(ModelRc::from(shares_model.clone()));

    let initial_items = {
        let s = state.lock().unwrap();
        build_items(&s.cfg, &s.profile_status)
    };
    let servers_model: std::rc::Rc<VecModel<ServerItem>> =
        std::rc::Rc::new(VecModel::from(initial_items));
    window.set_servers(ModelRc::from(servers_model.clone()));

    // 测试连接
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        window.on_test_server(move |idx| {
            let idx = idx as usize;
            let profile = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(p) = s.cfg.profiles.get(idx).cloned() else {
                    return;
                };
                if s.profile_status.len() <= idx {
                    s.profile_status.resize(idx + 1, ("未连接".into(), false));
                }
                s.profile_status[idx] = ("连接中…".into(), false);
                p
            };

            let state2 = state.clone();
            rt.spawn(async move {
                let result = client::test_connection(profile).await;
                let mut s = match state2.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                if s.profile_status.len() <= idx {
                    s.profile_status.resize(idx + 1, ("未连接".into(), false));
                }
                s.profile_status[idx] = match result {
                    Ok(r) => (format!("已连接 · {}", r.welcome), true),
                    Err(e) => (format!("失败: {e}"), false),
                };
            });
        });
    }

    // 删除
    {
        let path_rm = Arc::clone(&path_shared);
        let state = state.clone();
        let model = servers_model.clone();
        window.on_remove_server(move |idx| {
            let idx = idx as usize;
            let mut s = match state.lock() {
                Ok(v) => v,
                Err(_) => return,
            };
            if idx >= s.cfg.profiles.len() {
                return;
            }
            s.cfg.profiles.remove(idx);
            if idx < s.profile_status.len() {
                s.profile_status.remove(idx);
            }
            let _ = s.cfg.save(&path_rm);
            if idx < model.row_count() {
                model.remove(idx);
            }
        });
    }

    // 打开添加弹窗
    {
        let weak = window.as_weak();
        window.on_open_add_server(move || {
            if let Some(w) = weak.upgrade() {
                w.set_form_name("".into());
                w.set_form_host("".into());
                w.set_form_user("".into());
                w.set_form_pass("".into());
                w.set_form_port("21".into());
                w.set_show_add_server(true);
            }
        });
    }

    // 取消
    {
        let weak = window.as_weak();
        window.on_cancel_add_server(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_add_server(false);
            }
        });
    }

    // 保存新服务器
    {
        let path_add = Arc::clone(&path_shared);
        let state = state.clone();
        let model = servers_model.clone();
        let weak = window.as_weak();
        window.on_submit_add_server(move || {
            let Some(w) = weak.upgrade() else { return };
            let name = w.get_form_name().to_string();
            let host = w.get_form_host().to_string();
            let user = w.get_form_user().to_string();
            let pass = w.get_form_pass().to_string();
            let port = w.get_form_port().to_string().parse::<u16>().unwrap_or(21);
            if host.trim().is_empty() {
                return;
            }
            let profile = RemoteProfile {
                id: format!("p{}", std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)),
                name: if name.trim().is_empty() { host.clone() } else { name },
                host,
                port,
                username: user,
                password: pass,
                passive: true,
            };
            let mut s = match state.lock() {
                Ok(v) => v,
                Err(_) => return,
            };
            s.cfg.profiles.push(profile.clone());
            s.profile_status.push(("未连接".into(), false));
            let _ = s.cfg.save(&path_add);
            model.push(ServerItem {
                id: profile.id.clone().into(),
                name: profile.name.clone().into(),
                address: format!("{}:{}", profile.host, profile.port).into(),
                status: "未连接".into(),
                ok: false,
            });
            w.set_show_add_server(false);
        });
    }

    // 编辑暂复用：点编辑时把信息填进弹窗并允许重存为新增（Phase 4 完善）
    {
        let weak = window.as_weak();
        let state = state.clone();
        window.on_edit_server(move |idx| {
            let s = match state.lock() {
                Ok(v) => v,
                Err(_) => return,
            };
            let Some(p) = s.cfg.profiles.get(idx as usize) else {
                return;
            };
            if let Some(w) = weak.upgrade() {
                w.set_form_name(p.name.clone().into());
                w.set_form_host(p.host.clone().into());
                w.set_form_user(p.username.clone().into());
                w.set_form_pass(p.password.clone().into());
                w.set_form_port(p.port.to_string().into());
                w.set_show_add_server(true);
            }
        });
    }

    // ---------- 账号 / 共享目录 回调 ----------
    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        window.on_toggle_user(move |i| {
            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(u) = s.cfg.users.get_mut(i as usize) else {
                    return;
                };
                u.disabled = !u.disabled;
            }
            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
        });
    }

    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        window.on_remove_user(move |i| {
            let removed_id = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                if (i as usize) >= s.cfg.users.len() {
                    return;
                }
                let u = s.cfg.users.remove(i as usize);
                // 同时清掉该账号在所有目录上的授权
                for sh in &mut s.cfg.shares {
                    sh.grants.retain(|g| g.user_id != u.id);
                }
                u.id
            };
            tracing::info!("removed user {removed_id}");
            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
        });
    }

    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        window.on_toggle_share(move |i| {
            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(sh) = s.cfg.shares.get_mut(i as usize) else {
                    return;
                };
                sh.enabled = !sh.enabled;
            }
            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
        });
    }

    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        window.on_remove_share(move |i| {
            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                if (i as usize) >= s.cfg.shares.len() {
                    return;
                }
                s.cfg.shares.remove(i as usize);
            }
            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
        });
    }

    // 打开添加账号弹窗
    {
        let weak = window.as_weak();
        window.on_open_add_user(move || {
            if let Some(w) = weak.upgrade() {
                w.set_input_mode("user".into());
                w.set_input_title("添加账号".into());
                w.set_input_label1("用户名".into());
                w.set_input_label2("密码".into());
                w.set_input_value1("".into());
                w.set_input_value2("".into());
                w.set_show_input_dialog(true);
            }
        });
    }

    // 打开添加目录弹窗
    {
        let weak = window.as_weak();
        window.on_open_add_share(move || {
            if let Some(w) = weak.upgrade() {
                w.set_input_mode("share".into());
                w.set_input_title("添加共享目录".into());
                w.set_input_label1("显示名称".into());
                w.set_input_label2("目录路径（如 D://data）".into());
                w.set_input_value1("".into());
                w.set_input_value2("".into());
                w.set_show_input_dialog(true);
            }
        });
    }

    {
        let weak = window.as_weak();
        window.on_cancel_input(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_input_dialog(false);
            }
        });
    }

    // 提交添加
    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        let weak = window.as_weak();
        window.on_submit_input(move || {
            let Some(w) = weak.upgrade() else { return };
            let mode = w.get_input_mode().to_string();
            let v1 = w.get_input_value1().to_string();
            let v2 = w.get_input_value2().to_string();
            if v1.trim().is_empty() || v2.trim().is_empty() {
                return;
            }

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);

            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                match mode.as_str() {
                    "user" => {
                        if s.cfg.users.iter().any(|u| u.username == v1) {
                            s.bus.log(LogLevel::Warn, format!("用户名已存在: {v1}"));
                            return;
                        }
                        let a: u64 = rand::random();
                        let b: u64 = rand::random();
                        let mut salt_bytes = [0u8; 16];
                        salt_bytes[..8].copy_from_slice(&a.to_le_bytes());
                        salt_bytes[8..].copy_from_slice(&b.to_le_bytes());
                        let salt = hex::encode(salt_bytes);
                        s.cfg.users.push(User {
                            id: format!("u{now}"),
                            username: v1,
                            password_hash: hash_password(&v2, &salt),
                            salt,
                            disabled: false,
                            description: String::new(),
                        });
                    }
                    "share" => {
                        s.cfg.shares.push(Share {
                            id: format!("s{now}"),
                            name: v1,
                            path: v2,
                            enabled: true,
                            description: String::new(),
                            grants: Vec::new(),
                        });
                    }
                    _ => return,
                }
            }

            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
            w.set_show_input_dialog(false);
        });
    }

    // ---------- 设置页 ----------
    {
        let s = state.lock().unwrap();
        window.set_set_host(s.cfg.server.host.clone().into());
        window.set_set_port(s.cfg.server.port.to_string().into());
        window.set_set_passive(s.cfg.server.passive_ports.clone().into());
        window.set_set_timeout(s.cfg.server.idle_timeout.to_string().into());
        window.set_set_banner(s.cfg.server.banner.clone().into());
    }
    window.set_config_location(path.display().to_string().into());

    {
        let state = state.clone();
        let path = Arc::clone(&path_shared);
        let weak = window.as_weak();
        window.on_save_settings(move || {
            let Some(w) = weak.upgrade() else { return };
            let host = w.get_set_host().to_string();
            let port_text = w.get_set_port().to_string();
            let passive = w.get_set_passive().to_string();
            let timeout_text = w.get_set_timeout().to_string();
            let banner = w.get_set_banner().to_string();

            let Ok(port) = port_text.parse::<u16>() else {
                tracing::warn!("端口格式不对: {port_text}");
                return;
            };
            let timeout = timeout_text.parse::<u64>().unwrap_or(300);

            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                s.cfg.server.host = if host.trim().is_empty() { "0.0.0.0".into() } else { host };
                s.cfg.server.port = port;
                s.cfg.server.passive_ports = passive;
                s.cfg.server.idle_timeout = timeout;
                s.cfg.server.banner = if banner.trim().is_empty() {
                    "FTP Studio ready.".into()
                } else {
                    banner
                };
            }

            apply_config_change(&state, &path);
            let endpoint = state
                .lock()
                .map(|s| s.endpoint.clone())
                .unwrap_or_default();
            w.set_server_endpoint(endpoint.into());
            tracing::info!("设置已保存并应用");
        });
    }

    // ---------- 目录授权 ----------
    fn push_grant_rows(w: &AppWindow, draft: &[GrantDraft]) {
        let rows: Vec<GrantRow> = draft
            .iter()
            .map(|d| GrantRow {
                username: d.username.clone().into(),
                granted: d.granted,
                perms: d.perms.clone().into(),
                perm_label: if d.perms.starts_with("elr") && !d.perms.contains('w') && !d.perms.contains('d') {
                    "只读".into()
                } else {
                    "读写".into()
                },
            })
            .collect();
        let model: VecModel<GrantRow> = VecModel::from(rows);
        w.set_grant_rows(ModelRc::from(std::rc::Rc::new(model)));
    }

    {
        let state = state.clone();
        let weak = window.as_weak();
        window.on_open_grants(move |i| {
            let idx = i as usize;
            let (share, drafts) = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(share) = s.cfg.shares.get(idx).cloned() else {
                    return;
                };
                let drafts: Vec<GrantDraft> = s
                    .cfg
                    .users
                    .iter()
                    .map(|u| {
                        let g = share.grants.iter().find(|g| g.user_id == u.id);
                        GrantDraft {
                            user_id: u.id.clone(),
                            username: u.username.clone(),
                            granted: g.is_some(),
                            perms: g
                                .map(|g| g.permissions.clone())
                                .unwrap_or_else(|| "elr".to_string()),
                        }
                    })
                    .collect();
                s.grant_share_index = idx;
                s.grant_draft = drafts.clone();
                (share, drafts)
            };

            if let Some(w) = weak.upgrade() {
                w.set_grant_share_name(share.name.clone().into());
                w.set_grant_share_path(share.path.clone().into());
                w.set_grant_share_index(idx as i32);
                push_grant_rows(&w, &drafts);
                w.set_show_grant_dialog(true);
            }
        });
    }

    {
        let state = state.clone();
        let weak = window.as_weak();
        window.on_toggle_grant(move |i| {
            let draft = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(d) = s.grant_draft.get_mut(i as usize) else {
                    return;
                };
                d.granted = !d.granted;
                s.grant_draft.clone()
            };
            if let Some(w) = weak.upgrade() {
                push_grant_rows(&w, &draft);
            }
        });
    }

    {
        let state = state.clone();
        let weak = window.as_weak();
        window.on_cycle_perm(move |i| {
            let draft = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(d) = s.grant_draft.get_mut(i as usize) else {
                    return;
                };
                d.perms = if d.perms.contains('w') {
                    "elr".to_string()
                } else {
                    "elradfmw".to_string()
                };
                s.grant_draft.clone()
            };
            if let Some(w) = weak.upgrade() {
                push_grant_rows(&w, &draft);
            }
        });
    }

    {
        let weak = window.as_weak();
        window.on_cancel_grants(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_grant_dialog(false);
            }
        });
    }

    {
        let state = state.clone();
        let um = users_model.clone();
        let sm = shares_model.clone();
        let path = Arc::clone(&path_shared);
        let weak = window.as_weak();
        window.on_save_grants(move || {
            {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let idx = s.grant_share_index;
                let drafts = s.grant_draft.clone();
                if let Some(share) = s.cfg.shares.get_mut(idx) {
                    share.grants = drafts
                        .iter()
                        .filter(|d| d.granted)
                        .map(|d| Grant {
                            user_id: d.user_id.clone(),
                            permissions: d.perms.clone(),
                        })
                        .collect();
                }
            }
            apply_config_change(&state, &path);
            refresh_models(&state, &um, &sm);
            if let Some(w) = weak.upgrade() {
                w.set_show_grant_dialog(false);
            }
        });
    }

    {
        let state = state.clone();
        window.on_clear_logs(move || {
            if let Ok(mut s) = state.lock() {
                s.logs.clear();
            }
        });
    }

    // ---------- 系统托盘：关窗口不等于关服务 ----------
    let tray = AppTray::new().ok();

    {
        let weak = window.as_weak();
        let state = state.clone();
        window.window().on_close_requested(move || {
            let (running, to_tray) = state
                .lock()
                .map(|s| (s.running, s.cfg.ui.minimize_to_tray))
                .unwrap_or((false, true));

            if to_tray {
                // 隐藏窗口，进程和 FTP 服务继续跑
                slint::CloseRequestResponse::HideWindow
            } else if running {
                if let Some(w) = weak.upgrade() {
                    w.set_show_exit_confirm(true);
                }
                slint::CloseRequestResponse::KeepWindowShown
            } else {
                slint::CloseRequestResponse::HideWindow
            }
        });
    }

    if let Some(t) = tray.as_ref() {
        let weak = window.as_weak();
        t.on_show_window(move || {
            if let Some(w) = weak.upgrade() {
                let _ = w.show();
                let _ = w.window().set_minimized(false);
            }
        });

        let state_start = state.clone();
        t.on_start_server(move || start_once(&state_start));

        let state_stop = state.clone();
        t.on_stop_server(move || stop_once(&state_stop));

        t.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
    }

    window.on_confirm_exit(|| {
        let _ = slint::quit_event_loop();
    });

    {
        let weak = window.as_weak();
        window.on_cancel_exit(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_exit_confirm(false);
            }
        });
    }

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
    fn stop_once(state: &Arc<Mutex<AppState>>) {
        let mut s = match state.lock() {
            Ok(v) => v,
            Err(_) => return,
        };
        if !s.running {
            return;
        }
        if let Some(mut srv) = s.server.take() {
            srv.stop(&s.bus);
        }
        s.running = false;
        s.started_at = None;
        s.bus.log(LogLevel::Info, "FTP 服务已停止");
    }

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
                    AppEvent::TransferCompleted { direction, bytes, file, user } => {
                        match direction {
                            ftp_studio_core::events::Direction::Upload => s.bytes_in += bytes,
                            ftp_studio_core::events::Direction::Download => s.bytes_out += bytes,
                        }
                        let arrow = match direction {
                            ftp_studio_core::events::Direction::Upload => "上传",
                            ftp_studio_core::events::Direction::Download => "下载",
                        };
                        push_log(
                            &mut s,
                            format!("{arrow} {file} · {} · {user}", fmt_bytes(bytes)),
                        );
                    }
                    AppEvent::Login { user, ok: true, .. } => {
                        s.connections += 1;
                        push_log(&mut s, format!("登录 {user}"));
                    }
                    AppEvent::Logout { user } => {
                        push_log(&mut s, format!("登出 {user}"));
                    }
                    AppEvent::Log { message, .. } => {
                        push_log(&mut s, message);
                    }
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
                w.set_server_endpoint(s.endpoint.clone().into());
                w.set_server_error(s.last_error.clone().unwrap_or_default().into());
                w.set_connections(s.connections);
                w.set_bytes_out(fmt_bytes(s.bytes_out).into());
                w.set_bytes_in(fmt_bytes(s.bytes_in).into());
                w.set_uptime(fmt_uptime(s.uptime_secs()).into());
                let log_model: VecModel<slint::SharedString> = VecModel::from(
                    s.logs
                        .iter()
                        .map(|l| slint::SharedString::from(l.as_str()))
                        .collect::<Vec<_>>(),
                );
                w.set_logs(ModelRc::from(std::rc::Rc::new(log_model)));
            },
        );
        std::mem::forget(timer);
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

    window.run()?;

    // 退出时停掉服务端
    if let Ok(mut s) = state.lock() {
        if let Some(mut srv) = s.server.take() {
            srv.stop(&s.bus);
        }
    }
    Ok(())
}
