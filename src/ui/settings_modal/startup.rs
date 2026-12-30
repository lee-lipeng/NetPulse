//! 开机自启任务在后台串行执行，设置页关闭后仍由应用接收结果。
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};
use eframe::egui;

use crate::autostart;

type TaskResult = Result<StartupStatus, String>;

struct StartupStatus {
    enabled: bool,
    // 查询不改变本地偏好。只有任务更新成功后才同步启动参数。
    minimized: Option<bool>,
}

struct Pending {
    result: Receiver<TaskResult>,
    writing: bool,
}

#[derive(Default)]
pub(super) struct Startup {
    pub enabled: bool,
    pub error: Option<String>,
    pending: Option<Pending>,
}

impl Startup {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.start(ctx, false, || {
            Ok(StartupStatus {
                enabled: autostart::is_enabled()?,
                minimized: None,
            })
        });
    }

    pub fn change(&mut self, ctx: &egui::Context, enabled: bool, minimized: bool) {
        self.start(ctx, true, move || {
            autostart::set_enabled(enabled, minimized)?;
            Ok(StartupStatus {
                enabled,
                minimized: Some(minimized),
            })
        });
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        writing: bool,
        run: impl FnOnce() -> TaskResult + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.error = None;
        let wake = ctx.clone();
        let (tx, result) = bounded(1);
        match std::thread::Builder::new()
            .name("netpulse-autostart".into())
            .spawn(move || {
                let _ = tx.send(run());
                wake.request_repaint();
            }) {
            Ok(_) => self.pending = Some(Pending { result, writing }),
            Err(err) => self.error = Some(err.to_string()),
        }
    }

    /// 正常绘制时不等待系统进程。仅退出时为尚未完成的写入预留有限时间。
    pub fn poll(&mut self, minimized: &mut bool, exiting: bool) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let timeout = if exiting && pending.writing {
            Duration::from_secs(3)
        } else {
            Duration::ZERO
        };
        let result = match pending.result.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => return false,
            Err(err) => Err(err.to_string()),
        };
        self.pending = None;
        match result {
            Ok(status) => {
                self.enabled = status.enabled;
                if let Some(new) = status.minimized
                    && *minimized != new
                {
                    *minimized = new;
                    return true;
                }
            }
            Err(err) => {
                tracing::warn!("开机自启任务失败: {err}");
                self.error = Some(err);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_change_keeps_previous_preferences_and_blocks_overlapping_requests() {
        let ctx = egui::Context::default();
        let mut state = Startup::default();
        let mut minimized = true;
        state.start(&ctx, true, || Err("denied".into()));
        state.start(&ctx, false, || panic!("操作完成前不应发起第二次任务"));
        assert!(state.busy());
        assert!(!state.poll(&mut minimized, true));
        assert_eq!(state.error.as_deref(), Some("denied"));
        assert!(minimized && !state.enabled && !state.busy());

        state.start(&ctx, true, || {
            Ok(StartupStatus {
                enabled: true,
                minimized: Some(false),
            })
        });
        assert!(state.poll(&mut minimized, true));
        assert!(state.enabled && !minimized && state.error.is_none());
        assert!(!state.poll(&mut minimized, false));
    }

    #[test]
    fn refresh_does_not_overwrite_minimize_preference() {
        let (tx, result) = bounded(1);
        let mut state = Startup {
            pending: Some(Pending {
                result,
                writing: false,
            }),
            ..Default::default()
        };
        let mut minimized = true;
        assert!(!state.poll(&mut minimized, false));
        assert!(state.busy());
        tx.send(Ok(StartupStatus {
            enabled: true,
            minimized: None,
        }))
        .unwrap();
        assert!(!state.poll(&mut minimized, false));
        assert!(state.enabled && minimized && !state.busy());
    }
}
