//! 把图标与版本信息嵌进 Windows exe。
//!
//! 不用 winres：它内部会调 `reg.exe` 探测 SDK，在受管控的环境里会被拦。
//! 这里直接定位 Windows Kits 里的 `rc.exe` 自己编译资源。

use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    let base = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(base)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();

    // 版本目录名是 10.0.xxxxx.0，按字典序倒序基本等于版本倒序
    versions.sort();
    for v in versions.iter().rev() {
        let rc = v.join("x64").join("rc.exe");
        if rc.exists() {
            return Some(rc);
        }
    }

    // 退回 PATH
    which("rc.exe")
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

fn main() {
    #[cfg(windows)]
    {
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
        // 图标已复制到 app/ 下，用相对引用避免路径转义问题
        let icon = manifest.join("icon.ico");

        if !icon.exists() {
            println!("cargo:warning=图标缺失：{}，跳过", icon.display());
            return;
        }

        // 让 cargo 在图标变化时重新跑
        println!("cargo:rerun-if-changed={}", icon.display());

        let rc_src = format!(
            r#"1 ICON "icon.ico"

1 VERSIONINFO
FILEVERSION 2,0,0,1
PRODUCTVERSION 2,0,0,1
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404b0"
        BEGIN
            VALUE "CompanyName", "FTP Studio"
            VALUE "FileDescription", "FTP Studio - local FTP server and unified manager"
            VALUE "FileVersion", "2.0.0.1"
            VALUE "InternalName", "ftp-studio"
            VALUE "OriginalFilename", "ftp-studio.exe"
            VALUE "ProductName", "FTP Studio"
            VALUE "ProductVersion", "2.0.0.1"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x804, 1200
    END
END
"#
        );

        let rc_file = out_dir.join("app_res.rc");
        if let Err(e) = std::fs::write(&rc_file, rc_src) {
            println!("cargo:warning=写 .rc 失败：{e}");
            return;
        }

        let Some(rc_exe) = find_rc() else {
            println!("cargo:warning=找不到 rc.exe，跳过图标嵌入");
            return;
        };

        let res_file = out_dir.join("app_res.res");
        let output = Command::new(&rc_exe)
            .current_dir(&manifest)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_file)
            .arg(&rc_file)
            .output();

        match output {
            Ok(o) if o.status.success() && res_file.exists() => {
                println!("cargo:rustc-link-arg={}", res_file.display());
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                let out = String::from_utf8_lossy(&o.stdout);
                println!("cargo:warning=rc.exe 失败: {} {} {}", o.status, out.trim(), err.trim());
            }
            Err(e) => println!("cargo:warning=调用 rc.exe 失败：{e}"),
        }
    }
}
