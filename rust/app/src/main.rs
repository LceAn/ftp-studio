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

/// 文件管理器里的一行（本地或远程通用）。
#[derive(Debug, Clone)]
struct FsEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: String,
}

/// 拼接远程 FTP 路径。
fn join_remote(base: &str, name: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.is_empty() {
        format!("/{name}")
    } else {
        format!("{b}/{name}")
    }
}

/// 远程目录的上一级路径。
fn remote_parent(path: &str) -> String {
    let t = path.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    match t.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => t[..i].to_string(),
    }
}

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
    committed: AppConfig,
    bus: EventBus,
    rt: tokio::runtime::Handle,
    server: Option<FtpServer>,
    running: bool,
    endpoint: String,
    started_at: Option<Instant>,
    last_error: Option<String>,
    /// 每台远程服务器的连接状态：(文案, 是否成功)
    profile_status: Vec<(String, bool)>,
    /// 最近的事件日志（新的在前）
    logs: Vec<String>,
    grant_draft: Vec<GrantDraft>,
    grant_share_index: usize,
    // 文件管理器
    fs_local_path: String,
    fs_local_entries: Vec<FsEntry>,
    fs_local_selected: i32,
    fs_local_version: u64,
    fs_remote_path: String,
    fs_remote_entries: Vec<FsEntry>,
    fs_remote_selected: i32,
    fs_remote_version: u64,
    fs_conn: Option<RemoteProfile>,
    fs_status: String,
}

impl AppState {
    /// 只有写入成功才更新上一次保存的快照和界面列表。
    fn persist(&mut self, path: &std::path::Path) -> bool {
        match self.cfg.save_if_unchanged(path, &self.committed) {
            Ok(()) => {
                self.committed = self.cfg.clone();
                true
            }
            Err(error) => {
                self.cfg = self.committed.clone();
                let message = format!("配置未保存: {error}");
                self.last_error = Some(message.clone());
                self.bus.log(LogLevel::Error, message);
                false
            }
        }
    }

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
    let mut rx = bus.subscribe();
    let endpoint = format!("{}:{}", cfg.server.host, cfg.server.port);

    let state = Arc::new(Mutex::new(AppState {
        committed: cfg.clone(),
        cfg,
        bus: bus.clone(),
        rt: rt_handle.clone(),
        server: None,
        running: false,
        endpoint: endpoint.clone(),
        started_at: None,
        last_error: None,
        profile_status: Vec::new(),
        logs: Vec::new(),
        grant_draft: Vec::new(),
        grant_share_index: 0,
        fs_local_path: String::new(),
        fs_local_entries: Vec::new(),
        fs_local_selected: -1,
        fs_local_version: 0,
        fs_remote_path: String::new(),
        fs_remote_entries: Vec::new(),
        fs_remote_selected: -1,
        fs_remote_version: 0,
        fs_conn: None,
        fs_status: String::new(),
    }));

    let window = AppWindow::new()?;
    window.set_server_endpoint(endpoint.into());
    window.set_server_running(false);

    // 文件管理器辅助：重新读取本地目录 / 转换远程条目 / 转成 Slint 模型
    fn reload_local(s: &mut AppState) {
        let path = PathBuf::from(&s.fs_local_path);
        match client::list_local(&path) {
            Ok(list) => {
                s.fs_local_entries = list
                    .into_iter()
                    .map(|e| FsEntry {
                        size: if e.is_dir { String::new() } else { fmt_bytes(e.size) },
                        name: e.name,
                        path: e.path,
                        is_dir: e.is_dir,
                    })
                    .collect();
                s.fs_local_selected = -1;
                s.fs_local_version += 1;
            }
            Err(e) => {
                s.fs_status = format!("读取本地目录失败: {e}");
            }
        }
    }

    fn make_remote_entries(base: &str, list: Vec<client::RemoteEntry>) -> Vec<FsEntry> {
        list.into_iter()
            .map(|e| {
                let path = join_remote(base, &e.name);
                FsEntry {
                    size: if e.is_dir { String::new() } else { fmt_bytes(e.size) },
                    name: e.name,
                    path,
                    is_dir: e.is_dir,
                }
            })
            .collect()
    }

    fn to_fs_model(entries: &[FsEntry]) -> ModelRc<ftp_studio_ui::FileEntry> {
        let items: Vec<ftp_studio_ui::FileEntry> = entries
            .iter()
            .map(|e| ftp_studio_ui::FileEntry {
                name: e.name.clone().into(),
                path: e.path.clone().into(),
                is_dir: e.is_dir,
                size: e.size.clone().into(),
            })
            .collect();
        ModelRc::from(std::rc::Rc::new(VecModel::from(items)))
    }

    // 初始加载本地主目录
    {
        let mut s = state.lock().unwrap();
        s.fs_local_path = client::dirs_home().to_string_lossy().to_string();
        reload_local(&mut s);
    }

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
    fn apply_config_change(state: &Arc<Mutex<AppState>>, path: &std::path::Path) -> bool {
        let mut s = match state.lock() {
            Ok(v) => v,
            Err(_) => return false,
        };
        if !s.persist(path) {
            return false;
        }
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
        true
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
            if !s.persist(&path_rm) {
                return;
            }
            if idx < s.profile_status.len() {
                s.profile_status.remove(idx);
            }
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
            if !s.persist(&path_add) {
                return;
            }
            s.profile_status.push(("未连接".into(), false));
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
            if apply_config_change(&state, &path) {
                tracing::info!("removed user {removed_id}");
            }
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

            if !apply_config_change(&state, &path) {
                return;
            }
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

            if !apply_config_change(&state, &path) {
                return;
            }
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
            if !apply_config_change(&state, &path) {
                return;
            }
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

    // ---------- 文件管理器回调 ----------
    {
        let state = state.clone();
        window.on_fs_select_local(move |i| {
            if let Ok(mut s) = state.lock() {
                s.fs_local_selected = i;
            }
        });
    }
    {
        let state = state.clone();
        window.on_fs_select_remote(move |i| {
            if let Ok(mut s) = state.lock() {
                s.fs_remote_selected = i;
            }
        });
    }
    {
        let state = state.clone();
        window.on_fs_refresh(move || {
            if let Ok(mut s) = state.lock() {
                reload_local(&mut s);
            }
        });
    }
    {
        let state = state.clone();
        window.on_fs_local_open(move |path| {
            let p = PathBuf::from(path.as_str());
            if !p.is_dir() {
                return;
            }
            if let Ok(mut s) = state.lock() {
                s.fs_local_path = path.to_string();
                reload_local(&mut s);
            }
        });
    }
    {
        let state = state.clone();
        window.on_fs_local_up(move || {
            if let Ok(mut s) = state.lock() {
                let cur = s.fs_local_path.clone();
                if let Some(parent) = std::path::Path::new(&cur).parent() {
                    s.fs_local_path = parent.to_string_lossy().to_string();
                    reload_local(&mut s);
                }
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_fs_open_connect(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_fs_connect(true);
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_fs_close_connect(move || {
            if let Some(w) = weak.upgrade() {
                w.set_show_fs_connect(false);
            }
        });
    }
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        let weak = window.as_weak();
        window.on_fs_connect(move |idx| {
            if let Some(w) = weak.upgrade() {
                w.set_show_fs_connect(false);
            }
            let profile = {
                let s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                s.cfg.profiles.get(idx as usize).cloned()
            };
            let Some(profile) = profile else { return };
            if let Ok(mut s) = state.lock() {
                s.fs_status = format!("正在连接 {}…", profile.name);
            }
            let state2 = state.clone();
            rt.spawn(async move {
                let r = client::list_dir(profile.clone(), "/".to_string()).await;
                if let Ok(mut s) = state2.lock() {
                    match r {
                        Ok(list) => {
                            s.fs_conn = Some(profile.clone());
                            s.fs_remote_path = "/".into();
                            s.fs_remote_entries = make_remote_entries("/", list);
                            s.fs_remote_selected = -1;
                            s.fs_remote_version += 1;
                            s.fs_status = format!("已连接 {}", profile.name);
                        }
                        Err(e) => {
                            s.fs_conn = None;
                            s.fs_status = format!("连接失败: {e}");
                        }
                    }
                }
            });
        });
    }
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        window.on_fs_remote_open(move |path| {
            let profile = state.lock().ok().and_then(|s| s.fs_conn.clone());
            let Some(profile) = profile else { return };
            let path = path.to_string();
            let state2 = state.clone();
            rt.spawn(async move {
                let r = client::list_dir(profile.clone(), path.clone()).await;
                if let Ok(mut s) = state2.lock() {
                    match r {
                        Ok(list) => {
                            s.fs_remote_path = path.clone();
                            s.fs_remote_entries = make_remote_entries(&path, list);
                            s.fs_remote_selected = -1;
                            s.fs_remote_version += 1;
                        }
                        Err(e) => s.fs_status = format!("列目录失败: {e}"),
                    }
                }
            });
        });
    }
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        window.on_fs_remote_up(move || {
            let (profile, cur) = match state.lock() {
                Ok(s) => (s.fs_conn.clone(), s.fs_remote_path.clone()),
                Err(_) => return,
            };
            let Some(profile) = profile else { return };
            let parent = remote_parent(&cur);
            let state2 = state.clone();
            rt.spawn(async move {
                let r = client::list_dir(profile.clone(), parent.clone()).await;
                if let Ok(mut s) = state2.lock() {
                    match r {
                        Ok(list) => {
                            s.fs_remote_path = parent.clone();
                            s.fs_remote_entries = make_remote_entries(&parent, list);
                            s.fs_remote_selected = -1;
                            s.fs_remote_version += 1;
                        }
                        Err(e) => s.fs_status = format!("列目录失败: {e}"),
                    }
                }
            });
        });
    }
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        window.on_fs_upload(move || {
            let (profile, remote_dir, entry) = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(profile) = s.fs_conn.clone() else {
                    s.fs_status = "未连接远程服务器".into();
                    return;
                };
                let Some(entry) = s
                    .fs_local_entries
                    .get(s.fs_local_selected.max(0) as usize)
                    .cloned()
                else {
                    s.fs_status = "先在左侧选一个文件".into();
                    return;
                };
                (profile, s.fs_remote_path.clone(), entry)
            };
            if entry.is_dir {
                if let Ok(mut s) = state.lock() {
                    s.fs_status = "只能上传文件，暂不支持目录".into();
                }
                return;
            }
            let remote = join_remote(&remote_dir, &entry.name);
            if let Ok(mut s) = state.lock() {
                s.fs_status = format!("正在上传 {}…", entry.name);
            }
            let state2 = state.clone();
            let remote2 = remote.clone();
            let remote_dir2 = remote_dir.clone();
            rt.spawn(async move {
                let r = client::upload(profile.clone(), PathBuf::from(&entry.path), remote2).await;
                if let Ok(mut s) = state2.lock() {
                    match r {
                        Ok(n) => s.fs_status = format!("已上传 {} ({})", entry.name, fmt_bytes(n)),
                        Err(e) => s.fs_status = format!("上传失败: {e}"),
                    }
                }
                match client::list_dir(profile.clone(), remote_dir2.clone()).await {
                    Ok(list) => {
                        let n = list.len();
                        if let Ok(mut s) = state2.lock() {
                            s.fs_remote_entries = make_remote_entries(&remote_dir2, list);
                            s.fs_remote_version += 1;
                        }
                        tracing::info!("上传后刷新远程列表: {n} 项, version={}", state2.lock().map(|s| s.fs_remote_version).unwrap_or(0));
                    }
                    Err(e) => tracing::warn!("上传后刷新远程列表失败: {e}"),
                }
            });
        });
    }
    {
        let state = state.clone();
        let rt = rt_handle.clone();
        window.on_fs_download(move || {
            let (profile, local_dir, entry) = {
                let mut s = match state.lock() {
                    Ok(v) => v,
                    Err(_) => return,
                };
                let Some(profile) = s.fs_conn.clone() else {
                    s.fs_status = "未连接远程服务器".into();
                    return;
                };
                let Some(entry) = s
                    .fs_remote_entries
                    .get(s.fs_remote_selected.max(0) as usize)
                    .cloned()
                else {
                    s.fs_status = "先在右侧选一个文件".into();
                    return;
                };
                (profile, s.fs_local_path.clone(), entry)
            };
            if entry.is_dir {
                if let Ok(mut s) = state.lock() {
                    s.fs_status = "只能下载文件，暂不支持目录".into();
                }
                return;
            }
            let local = PathBuf::from(&local_dir).join(&entry.name);
            if let Ok(mut s) = state.lock() {
                s.fs_status = format!("正在下载 {}…", entry.name);
            }
            let state2 = state.clone();
            let entry_name = entry.name.clone();
            let local2 = local.clone();
            rt.spawn(async move {
                let r = client::download(profile, entry.path, local2).await;
                if let Ok(mut s) = state2.lock() {
                    match r {
                        Ok(n) => {
                            s.fs_status = format!("已下载 {} ({})", entry_name, fmt_bytes(n));
                            reload_local(&mut s);
                        }
                        Err(e) => s.fs_status = format!("下载失败: {e}"),
                    }
                }
            });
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
        std::thread::spawn(move || {
            loop {
                let event = match rx.blocking_recv() {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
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
                    AppEvent::TransferCompleted { direction, bytes, file, user } => {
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
                        push_log(&mut s, format!("登录 {user}"));
                    }
                    AppEvent::Logout { user } => {
                        push_log(&mut s, format!("登出 {user}"));
                    }
                    AppEvent::Log { message, .. } => {
                        push_log(&mut s, message);
                    }
                    _ => {}
                }
            }
        });
    }

    // 主线程刷新 UI
    {
        let weak = window.as_weak();
        let state = state.clone();
        let mut last_fs_local_v = 0u64;
        let mut last_fs_remote_v = 0u64;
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
                let totals = s.bus.totals();
                w.set_connections(totals.connections);
                w.set_bytes_out(fmt_bytes(totals.bytes_out).into());
                w.set_bytes_in(fmt_bytes(totals.bytes_in).into());
                w.set_uptime(fmt_uptime(s.uptime_secs()).into());
                // 文件管理器：字符串/选中状态直接同步
                w.set_fs_local_path(s.fs_local_path.clone().into());
                w.set_fs_local_selected(s.fs_local_selected);
                w.set_fs_remote_path(s.fs_remote_path.clone().into());
                w.set_fs_remote_selected(s.fs_remote_selected);
                w.set_fs_remote_connected(s.fs_conn.is_some());
                w.set_fs_remote_name(
                    s.fs_conn
                        .as_ref()
                        .map(|p| format!("{}  ({}:{})", p.name, p.host, p.port))
                        .unwrap_or_default()
                        .into(),
                );
                w.set_fs_status(s.fs_status.clone().into());
                // 列表只在版本变化时重建，避免每 400ms 重置滚动位置
                if s.fs_local_version != last_fs_local_v {
                    last_fs_local_v = s.fs_local_version;
                    w.set_fs_local_entries(to_fs_model(&s.fs_local_entries));
                }
                if s.fs_remote_version != last_fs_remote_v {
                    last_fs_remote_v = s.fs_remote_version;
                    w.set_fs_remote_entries(to_fs_model(&s.fs_remote_entries));
                }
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
