//! 构建脚本：
//! 1. Release 模式下嵌入管理员提权清单（Debug/测试模式下不嵌入，避免 cargo test 触发 UAC 错误 740）。
//! 2. 自动将官方签名的 WinDivert.dll 与 WinDivert64.sys 复制到构建输出目录，保证开箱即用。

use std::path::{Path, PathBuf};

fn main() {
    #[cfg(target_os = "windows")]
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        use embed_manifest::manifest::ExecutionLevel;
        use embed_manifest::{embed_manifest, new_manifest};

        embed_manifest(
            new_manifest("NetPulse.App")
                .requested_execution_level(ExecutionLevel::RequireAdministrator),
        )
        .expect("failed to embed requireAdministrator manifest");
    }

    #[cfg(target_os = "windows")]
    if Path::new("assets/netpulse.ico").exists() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/netpulse.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon embed skipped: {e}");
        }
    }

    copy_windivert_runtime();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/netpulse.ico");
    println!("cargo:rerun-if-changed=vendor/windivert/WinDivert-2.2.2-A/x64/WinDivert.dll");
    println!("cargo:rerun-if-changed=vendor/windivert/WinDivert-2.2.2-A/x64/WinDivert64.sys");
}

fn copy_windivert_runtime() {
    let src_dir = Path::new("vendor/windivert/WinDivert-2.2.2-A/x64");
    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    // OUT_DIR 通常为 target/<profile>/build/<pkg>-<hash>/out
    let Some(target_profile_dir) = PathBuf::from(&out_dir)
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
    else {
        return;
    };

    for file in ["WinDivert.dll", "WinDivert64.sys"] {
        let src = src_dir.join(file);
        if !src.exists() {
            continue;
        }
        let dst = target_profile_dir.join(file);
        let should_copy = match (std::fs::metadata(&src), std::fs::metadata(&dst)) {
            (Ok(sm), Ok(dm)) => sm.len() != dm.len(),
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if should_copy && let Err(e) = std::fs::copy(&src, &dst) {
            println!("cargo:warning=failed to copy {file} to {}: {e}", dst.display());
        }
    }
}
