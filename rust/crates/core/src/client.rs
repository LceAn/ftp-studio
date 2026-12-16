//! 远程 FTP 客户端：连接、列目录、上传下载。
//!
//! suppaftp 的同步 API 是阻塞的，统一放到 `spawn_blocking` 里执行，
//! 避免卡住 tokio 工作线程。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use suppaftp::FtpStream;

pub use crate::config::RemoteProfile;

/// 远程目录中的一项。
#[derive(Debug, Clone, Serialize)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// 连接测试结果。
#[derive(Debug, Clone, Serialize)]
pub struct ConnectReport {
    pub welcome: String,
    pub features: Vec<String>,
}

fn connect(profile: &RemoteProfile) -> Result<FtpStream> {
    let addr = format!("{}:{}", profile.host, profile.port);
    let mut ftp = FtpStream::connect_timeout(
        addr.parse()
            .with_context(|| format!("地址无效: {addr}"))?,
        Duration::from_secs(10),
    )
    .with_context(|| format!("无法连接 {addr}"))?;

    ftp.login(&profile.username, &profile.password)
        .context("登录失败，请检查用户名和密码")?;
    ftp.set_mode(suppaftp::Mode::ExtendedPassive);
    Ok(ftp)
}

/// 测试连接：返回欢迎语和服务器特性。
pub async fn test_connection(profile: RemoteProfile) -> Result<ConnectReport> {
    tokio::task::spawn_blocking(move || {
        let mut ftp = connect(&profile)?;
        let welcome = ftp.get_welcome_msg().unwrap_or("").trim().to_string();
        let features = ftp
            .feat()
            .map(|f| f.keys().cloned().collect::<Vec<String>>())
            .unwrap_or_default();
        let _ = ftp.quit();
        Ok(ConnectReport { welcome, features })
    })
    .await?
}

/// 列出远程目录。
pub async fn list_dir(profile: RemoteProfile, path: String) -> Result<Vec<RemoteEntry>> {
    tokio::task::spawn_blocking(move || {
        let mut ftp = connect(&profile)?;
        let lines = ftp
            .list(Some(if path.is_empty() { "/" } else { &path }))
            .context("列目录失败")?;
        let _ = ftp.quit();
        Ok(lines.iter().filter_map(|l| parse_list_line(l)).collect())
    })
    .await?
}

/// 下载远程文件到本地路径。
pub async fn download(
    profile: RemoteProfile,
    remote_path: String,
    local_path: PathBuf,
) -> Result<u64> {
    tokio::task::spawn_blocking(move || {
        let mut ftp = connect(&profile)?;
        let mut cursor = ftp
            .retr_as_buffer(&remote_path)
            .with_context(|| format!("下载 {remote_path} 失败"))?;
        let data = cursor.into_inner();

        if let Some(parent) = local_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&local_path, &data)
            .with_context(|| format!("写入 {} 失败", local_path.display()))?;
        let _ = ftp.quit();
        Ok(data.len() as u64)
    })
    .await?
}

/// 上传本地文件到远程路径。
pub async fn upload(
    profile: RemoteProfile,
    local_path: PathBuf,
    remote_path: String,
) -> Result<u64> {
    tokio::task::spawn_blocking(move || {
        let mut ftp = connect(&profile)?;
        let mut file = std::fs::File::open(&local_path)
            .with_context(|| format!("读取 {} 失败", local_path.display()))?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        ftp.put_file(&remote_path, &mut file)
            .with_context(|| format!("上传到 {remote_path} 失败"))?;
        let _ = ftp.quit();
        Ok(size)
    })
    .await?
}

/// 切出前 `n` 个空白分隔字段，并返回剩余部分（保留其中的空格）。
///
/// 不能用 `splitn(n, ' ')`：`LIST` 输出用连续空格对齐，
/// 会切出一堆空字段，导致文件名截取错位。
fn split_fields(s: &str, n: usize) -> (Vec<&str>, &str) {
    let bytes = s.as_bytes();
    let mut fields = Vec::with_capacity(n);
    let mut idx = 0;

    while fields.len() < n {
        while idx < bytes.len() && bytes[idx] == b' ' {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let start = idx;
        while idx < bytes.len() && bytes[idx] != b' ' {
            idx += 1;
        }
        fields.push(&s[start..idx]);
    }

    let rest = s[idx..].trim_start_matches(' ');
    (fields, rest)
}

/// 解析 `LIST` 输出的一行。
///
/// 兼容 POSIX（`drwxr-xr-x 2 user group 4096 Jan 1 12:00 name`）
/// 和 Windows/IIS（`01-01-24  12:00PM  <DIR>  name`）两种格式。
fn parse_list_line(line: &str) -> Option<RemoteEntry> {
    let line = line.trim_end();
    if line.is_empty() || line.to_ascii_lowercase().starts_with("total ") {
        return None;
    }

    // 1) POSIX 优先：libunftp 输出形如
    //    drwxr-xr-x  1  0  0  0  Nov 03 2025 $Recycle.Bin
    // 首字段权限串必须像 "drwxr-xr-x"；否则下面的 Windows 分支会把
    // owner/group 的数字误当第三列（size）去匹配。
    {
        let (fields, rest) = split_fields(line, 8);
        if fields.len() == 8 {
            let perm = fields[0];
            let looks_posix = perm.len() >= 9
                && matches!(perm.as_bytes()[0], b'd' | b'-' | b'l' | b'b' | b'c' | b'p' | b's')
                && perm[1..].chars().all(|c| "rwxstST-".contains(c));
            if looks_posix {
                let name = rest.to_string();
                if name.is_empty() || name == "." || name == ".." {
                    return None;
                }
                // 软链接显示为 "name -> target"，只取名字
                let name = name.split(" -> ").next().unwrap_or(&name).to_string();
                return Some(RemoteEntry {
                    name,
                    is_dir: perm.starts_with('d'),
                    size: fields[4].parse().unwrap_or(0),
                });
            }
        }
    }

    // 2) Windows/IIS：日期 时间 <DIR>|大小 名称
    //    日期字段必须只含数字和 '-'，避免把 POSIX 行误判。
    {
        let (fields, rest) = split_fields(line, 3);
        if fields.len() == 3
            && fields[0].contains('-')
            && fields[0].chars().all(|c| c.is_ascii_digit() || c == '-')
        {
            let third = fields[2];
            let is_dir = third.eq_ignore_ascii_case("<DIR>");
            if is_dir || third.parse::<u64>().is_ok() {
                let name = rest.to_string();
                if name.is_empty() || name == "." || name == ".." {
                    return None;
                }
                return Some(RemoteEntry {
                    name,
                    is_dir,
                    size: if is_dir {
                        0
                    } else {
                        third.parse().unwrap_or(0)
                    },
                });
            }
        }
    }

    None
}

/// 本地目录项（文件管理器左栏用）。
#[derive(Debug, Clone, Serialize)]
pub struct LocalEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

/// 列出本地目录。
pub fn list_local(path: &Path) -> Result<Vec<LocalEntry>> {
    let mut out = Vec::new();
    let dir = if path.as_os_str().is_empty() {
        dirs_home()
    } else {
        path.to_path_buf()
    };
    for entry in std::fs::read_dir(&dir)
        .with_context(|| format!("读取 {} 失败", dir.display()))?
    {
        let Ok(entry) = entry else { continue };
        let meta = entry.metadata().ok();
        out.push(LocalEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path: entry.path().to_string_lossy().to_string(),
            is_dir: meta.as_ref().map(|m| m.is_dir()).unwrap_or(false),
            size: meta.map(|m| m.len()).unwrap_or(0),
        });
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

pub fn dirs_home() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_posix_listing() {
        let e = parse_list_line("drwxr-xr-x    2 alice staff      4096 Jan 12 10:00 docs").unwrap();
        assert!(e.is_dir);
        assert_eq!(e.name, "docs");

        let f = parse_list_line("-rw-r--r--    1 alice staff       123 Jan 12 10:00 note.txt").unwrap();
        assert!(!f.is_dir);
        assert_eq!(f.size, 123);
        assert_eq!(f.name, "note.txt");
    }

    #[test]
    fn parses_libunftp_listing() {
        // libunftp 实际输出：owner/group 都是 0，不能当 Windows 格式解析
        let d = parse_list_line("drwxr-xr-x            1            0            0              0  Nov 03 2025 $Recycle.Bin").unwrap();
        assert!(d.is_dir, "dir flag");
        assert_eq!(d.name, "$Recycle.Bin");
        assert_eq!(d.size, 0);

        let f = parse_list_line("-rwxr-xr-x            1            0            0         112552 Apr 15 03:15 appverifUI.dll").unwrap();
        assert!(!f.is_dir);
        assert_eq!(f.name, "appverifUI.dll");
        assert_eq!(f.size, 112552);
    }

    #[test]
    fn parses_windows_listing() {
        let d = parse_list_line("01-01-24  12:00PM       <DIR>          Documents").unwrap();
        assert!(d.is_dir);
        assert_eq!(d.name, "Documents");

        let f = parse_list_line("01-01-24  12:00PM                 1024 report.pdf").unwrap();
        assert!(!f.is_dir);
        assert_eq!(f.size, 1024);
        assert_eq!(f.name, "report.pdf");
    }

    #[test]
    fn skips_noise_lines() {
        assert!(parse_list_line("total 42").is_none());
        assert!(parse_list_line("").is_none());
        assert!(parse_list_line("drwxr-xr-x 2 a b 4096 Jan 1 00:00 .").is_none());
    }
}
