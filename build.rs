//! 从 Cargo 的驱动配置获取运行时和许可证。打包依赖的资源缺失时直接终止构建。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/netpulse.ico");
    println!("cargo:rerun-if-env-changed=WINDIVERT_PATH");
    println!("cargo:rerun-if-env-changed=CARGO_TARGET_DIR");

    let profile = env::var("PROFILE").expect("Cargo PROFILE");
    #[cfg(target_os = "windows")]
    {
        // 测试和开发构建不申请 UAC，便于普通用户运行回归测试。
        if profile == "release" {
            use embed_manifest::manifest::ExecutionLevel;
            use embed_manifest::{embed_manifest, new_manifest};

            embed_manifest(
                new_manifest("NetPulse.App")
                    .requested_execution_level(ExecutionLevel::RequireAdministrator),
            )
            .expect("嵌入管理员清单失败");
        }
        winresource::WindowsResource::new()
            .set_icon("assets/netpulse.ico")
            .compile()
            .expect("嵌入 Windows 图标和版本信息失败");
    }

    let dir = PathBuf::from(
        env::var_os("WINDIVERT_PATH").expect("请在 .cargo/config.toml 中指定 WINDIVERT_PATH"),
    );
    let root = dir.parent().expect("WinDivert 架构目录缺少父目录");
    let version_path = root.join("VERSION");
    println!("cargo:rerun-if-changed={}", version_path.display());
    let version = fs::read_to_string(&version_path).expect("无法读取 WinDivert 版本");
    let version = version.trim();
    assert!(
        !version.is_empty() && !version.contains(['\n', '\r']),
        "无效 WinDivert 版本"
    );
    println!("cargo:rustc-env=WINDIVERT_VERSION={version}");

    for destination in output_dirs(&profile) {
        fs::create_dir_all(&destination).expect("创建构建输出目录失败");
        for name in ["WinDivert.dll", "WinDivert64.sys"] {
            copy_runtime(&dir.join(name), &destination.join(name));
        }
        copy_runtime(
            &root.join("LICENSE"),
            &destination.join("WinDivert-LICENSE.txt"),
        );
    }
}

fn output_dirs(profile: &str) -> Vec<PathBuf> {
    let root = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest")).join("target")
        });
    let mut destinations = vec![root.join(profile)];
    // 指定 --target 或独立 build-dir 时 OUT_DIR 可能位于另一层目录。
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    if let Some(dir) = out.ancestors().nth(3)
        && dir.file_name().is_some_and(|name| name == profile)
        && dir != destinations[0]
    {
        destinations.push(dir.to_owned());
    }
    destinations
}

fn copy_runtime(source: &Path, destination: &Path) {
    println!("cargo:rerun-if-changed={}", source.display());
    let bytes =
        fs::read(source).unwrap_or_else(|err| panic!("读取 {} 失败: {err}", source.display()));
    assert!(!bytes.is_empty(), "{} 为空", source.display());
    if fs::read(destination).is_ok_and(|existing| existing == bytes) {
        return;
    }
    fs::copy(source, destination)
        .unwrap_or_else(|err| panic!("复制至 {} 失败: {err}", destination.display()));
}
