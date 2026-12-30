//! 更新状态机。界面只能请求启动当前已经校验且仍被锁定的安装包。

mod http;
mod installer;
mod release;

use eframe::egui;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use installer::{VerifiedInstaller, download_installer};
pub use release::ReleaseInfo;
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 更新器运行状态。
#[derive(Debug, Clone, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToInstall {
        info: ReleaseInfo,
        installer: Arc<VerifiedInstaller>,
    },
    Error(String),
}

/// 线程安全的后台更新调度控制器。
#[derive(Clone, Default)]
pub struct UpdateController {
    state: Arc<Mutex<UpdateState>>,
}

impl UpdateController {
    pub fn snapshot(&self) -> UpdateState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn begin_check(&self, silent: bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if silent && !matches!(*state, UpdateState::Idle) {
            return false;
        }
        if matches!(
            *state,
            UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::ReadyToInstall { .. }
        ) {
            return false;
        }
        *state = UpdateState::Checking;
        true
    }

    fn finish(&self, ctx: &egui::Context, next: UpdateState) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = next;
        ctx.request_repaint();
    }

    pub fn check_async(&self, ctx: &egui::Context, delay: Duration, silent: bool) {
        if !silent && !self.begin_check(false) {
            return;
        }
        ctx.request_repaint();
        let controller = self.clone();
        let wake = ctx.clone();
        let task = thread::Builder::new()
            .name("release-check".into())
            .spawn(move || {
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                // 启动静默检查有延迟，不能覆盖期间已经完成的手动操作。
                if silent && !controller.begin_check(true) {
                    return;
                }
                wake.request_repaint();
                let next = match release::check_latest_release() {
                    Ok(Some(info)) if info.newer_than_current() => UpdateState::Available(info),
                    Ok(_) => UpdateState::UpToDate,
                    Err(err) if silent => {
                        tracing::debug!("update check failed: {err}");
                        UpdateState::Idle
                    }
                    Err(err) => UpdateState::Error(err),
                };
                controller.finish(&wake, next);
            });
        if let Err(error) = task
            && !silent
        {
            self.finish(ctx, UpdateState::Error(error.to_string()));
        }
    }

    fn begin_download(&self, info: &ReleaseInfo) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*state, UpdateState::Available(current) if current == info) {
            return false;
        }
        let Ok(asset) = info.asset() else {
            return false;
        };
        *state = UpdateState::Downloading {
            info: info.clone(),
            downloaded: 0,
            total: asset.size,
        };
        true
    }

    pub fn download_installer_async(&self, ctx: &egui::Context, info: ReleaseInfo) {
        if !self.begin_download(&info) {
            return;
        }
        ctx.request_repaint();
        let controller = self.clone();
        let wake = ctx.clone();
        let task = thread::Builder::new()
            .name("release-download".into())
            .spawn(move || {
                let result = download_installer(&info, |bytes, size| {
                    {
                        let mut state = controller.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let UpdateState::Downloading {
                            downloaded, total, ..
                        } = &mut *state
                        {
                            *downloaded = bytes;
                            *total = size;
                        }
                    }
                    wake.request_repaint();
                });
                let next = match result {
                    Ok(verified) => UpdateState::ReadyToInstall {
                        info,
                        installer: Arc::new(verified),
                    },
                    Err(err) => {
                        tracing::warn!("installer download failed: {err}");
                        UpdateState::Error(err)
                    }
                };
                controller.finish(&wake, next);
            });
        if let Err(error) = task {
            self.finish(ctx, UpdateState::Error(error.to_string()));
        }
    }

    pub fn launch_installer(&self) -> Result<(), String> {
        let UpdateState::ReadyToInstall { installer, .. } = self.snapshot() else {
            return Err("No verified installer is ready".into());
        };
        let path = installer.path();
        let path_w = HSTRING::from(path.as_os_str());
        let args_w = HSTRING::from(installer_launch_args(crate::i18n::Lang::current()));
        let ret = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(path_w.as_ptr()),
                PCWSTR(args_w.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (ret.0 as isize) > 32 {
            Ok(())
        } else {
            Err(format!(
                "Failed to launch installer (code {})",
                ret.0 as isize
            ))
        }
    }
}

/// 在系统默认浏览器中打开指定 HTTPS 页面（如 GitHub Release 页）。
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/tag/")) {
        return Err("Unexpected release URL".to_string());
    }
    let url_w = HSTRING::from(url);
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("Failed to open browser (code {})", ret.0 as isize))
    }
}

/// 构造 Inno Setup 升级安装参数：平滑关闭旧进程，并同步当前应用界面语言。
fn installer_launch_args(lang: crate::i18n::Lang) -> &'static str {
    match lang {
        crate::i18n::Lang::ZhCn => "/CLOSEAPPLICATIONS /LANG=chinesesimplified",
        crate::i18n::Lang::EnUs => "/CLOSEAPPLICATIONS /LANG=english",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_checks_never_replace_manual_results() {
        let controller = UpdateController::default();
        assert!(controller.begin_check(false));
        assert!(!controller.begin_check(false));
        assert!(!controller.begin_check(true));
        controller.finish(&egui::Context::default(), UpdateState::UpToDate);
        assert!(!controller.begin_check(true));
        assert!(matches!(controller.snapshot(), UpdateState::UpToDate));
        assert!(controller.launch_installer().is_err());
    }

    #[test]
    fn builds_installer_launch_args_matching_ui_language() {
        assert_eq!(
            installer_launch_args(crate::i18n::Lang::ZhCn),
            "/CLOSEAPPLICATIONS /LANG=chinesesimplified"
        );
        assert_eq!(
            installer_launch_args(crate::i18n::Lang::EnUs),
            "/CLOSEAPPLICATIONS /LANG=english"
        );
    }
}
