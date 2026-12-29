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
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let src_dir = manifest_dir.join("vendor/windivert/WinDivert-2.2.2-A/x64");
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".to_string());

    // 兼容经典 Cargo target 目录与新版 build-dir 分离布局：优先定位到最终产物目录 target/<profile>
    let mut destinations: Vec<PathBuf> = Vec::new();
    if let Ok(out_dir) = std::env::var("OUT_DIR")
        && let Some(dir) = PathBuf::from(&out_dir).ancestors().nth(3)
        && dir.file_name().and_then(|n| n.to_str()) == Some(profile.as_str())
    {
        destinations.push(dir.to_path_buf());
    }
    let target_root = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest_dir.join("target"));
    let profile_dir = target_root.join(&profile);
    if !destinations.contains(&profile_dir) {
        destinations.push(profile_dir);
    }

    for dst_dir in destinations {
        let _ = std::fs::create_dir_all(&dst_dir);
        for file in ["WinDivert.dll", "WinDivert64.sys"] {
            let src = src_dir.join(file);
            if !src.exists() {
                continue;
            }
            let dst = dst_dir.join(file);
            let should_copy = match (std::fs::metadata(&src), std::fs::metadata(&dst)) {
                (Ok(sm), Ok(dm)) => sm.len() != dm.len(),
                (Ok(_), Err(_)) => true,
                _ => false,
            };
            if should_copy && let Err(e) = std::fs::copy(&src, &dst) {
                println!(
                    "cargo:warning=failed to copy {file} to {}: {e}",
                    dst.display()
                );
            }
        }
    }
}
