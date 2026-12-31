//! NetPulse 主界面应用层（Geist 瑞士极简设计系统 + 无边框一体顶栏）。

mod assets;
mod block_confirm;
pub mod charts;
pub mod columns;
mod controls;
pub mod history_view;
mod modal;
pub mod monitor_view;
pub mod rule_modal;
pub mod settings_modal;
#[cfg(test)]
mod tests;
pub mod theme;
pub mod window_chrome;
pub(crate) mod window_state;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Stroke};
use tray_icon::TrayIcon;

use crate::backend::UiEvents;
use crate::i18n::{self, Lang, Tr};
use crate::single_instance;
use crate::tray::{self, TrayAction, TrayMenuState};
use crate::types::{AppSettings, CaptureMode, Command, HistoryReport, Snapshot};
use crate::ui::assets::AppAssets;
use crate::ui::block_confirm::{BlockConfirmModal, BlockConfirmOutcome};
use crate::ui::history_view::{HistoryAction, HistoryViewState, show_history_view};
use crate::ui::monitor_view::{MonitorAction, MonitorViewState, show_monitor_view};
use crate::ui::rule_modal::{RuleModalOutcome, RuleModalState};
use crate::ui::settings_modal::{SettingsModal, UpdateUiAction};
use crate::ui::theme::{Palette, apply_theme};
use crate::ui::window_chrome::{apply_win11_rounded_corners_once, handle_window_resize_edges};
use crate::ui::window_state::WindowPlacement;
use crate::updater::{self, UpdateController};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Monitor,
    History,
}

pub struct NetPulseApp {
    settings: AppSettings,
    palette: Palette,
    active_tab: ActiveTab,

    events: UiEvents,
    backend_error: Option<(Tr, String)>,
    cmd_tx: Sender<Command>,

    tray: Option<TrayIcon>,
    tray_rx: Receiver<TrayAction>,
    last_tray_state: Option<TrayMenuState>,
    last_tray_tooltip: String,

    assets: AppAssets,
    rounded_corners_applied: bool,
    window_state: WindowPlacement,

    last_snapshot: Snapshot,
    snapshot_gen: u64,
    history_gen: u64,
    last_inspected_exe: Option<String>,

    monitor_state: MonitorViewState,
    history_state: HistoryViewState,
    rule_modal: Option<RuleModalState>,
    settings_modal: SettingsModal,
    block_confirm: Option<BlockConfirmModal>,
    relaunch_error: Option<String>,
    updater: UpdateController,
    startup_update_checked: bool,
    dismissed_update_tag: Option<String>,
    update_launch_error: Option<String>,

    start_hidden_pending: bool,
    hidden_to_tray: bool,
    trim_generation: Arc<AtomicU64>,
    was_minimized: bool,
    exiting: bool,
    shutdown_sent: bool,
}

impl NetPulseApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: AppSettings,
        initial_mode: CaptureMode,
        events: UiEvents,
        cmd_tx: Sender<Command>,
        ui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
        start_hidden: bool,
    ) -> Self {
        i18n::font::install_system_fonts(&cc.egui_ctx);
        let palette = apply_theme(&cc.egui_ctx, settings.dark_mode);
        *ui_ctx_slot.lock().unwrap() = Some(cc.egui_ctx.clone());

        let (tray_tx, tray_rx) = unbounded::<TrayAction>();
        let tray = tray::create_tray(&cc.egui_ctx, tray_tx.clone());

        let wake_ctx = cc.egui_ctx.clone();
        single_instance::on_show_request(move || {
            let _ = tray_tx.send(TrayAction::Show);
            wake_ctx.request_repaint();
        });

        let initial_snap = Snapshot {
            mode: initial_mode,
            ..Default::default()
        };

        let mut monitor_state = MonitorViewState::default();
        if let Some(w) = settings.monitor_col_weights.filter(columns::valid_weights) {
            monitor_state.col_weights = w;
        }

        let mut history_state = HistoryViewState::default();
        if let Some(w) = settings.history_col_weights.filter(columns::valid_weights) {
            history_state.col_weights = w;
        }

        let trim_generation = Arc::new(AtomicU64::new(0));
        let start_hidden = start_hidden && tray.is_some();
        if start_hidden {
            schedule_working_set_trim(&trim_generation);
        } else if tray.is_none() {
            // 托盘不可用时必须保留一个可操作的窗口。
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
            let _ = cmd_tx.send(Command::SetUiVisible(true));
        }

        Self {
            settings,
            palette,
            active_tab: ActiveTab::Monitor,
            events,
            backend_error: None,
            cmd_tx,
            tray,
            tray_rx,
            last_tray_state: None,
            last_tray_tooltip: String::new(),
            assets: AppAssets::default(),
            rounded_corners_applied: false,
            window_state: WindowPlacement::load(cc.storage),
            last_snapshot: initial_snap,
            snapshot_gen: 0,
            history_gen: 0,
            last_inspected_exe: None,
            monitor_state,
            history_state,
            rule_modal: None,
            settings_modal: SettingsModal::default(),
            block_confirm: None,
            relaunch_error: None,
            updater: UpdateController::default(),
            startup_update_checked: false,
            dismissed_update_tag: None,
            update_launch_error: None,
            start_hidden_pending: start_hidden,
            hidden_to_tray: start_hidden,
            trim_generation,
            was_minimized: start_hidden,
            exiting: false,
            shutdown_sent: false,
        }
    }

    fn persist_settings(&self) {
        let _ = self
            .cmd_tx
            .send(Command::SaveSettings(self.settings.clone()));
    }

    fn send_shutdown(&mut self) {
        if !self.shutdown_sent {
            if self.settings_modal.poll_startup(&mut self.settings, true) {
                self.persist_settings();
            }
            let _ = self.cmd_tx.send(Command::Shutdown);
            self.shutdown_sent = true;
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if self.tray.is_some() {
            self.window_state.suspend();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden_to_tray = true;
            let _ = self.cmd_tx.send(Command::SetUiVisible(false));

            // 隐藏到托盘时主动释放可重建的界面视图缓存与冷门图标纹理
            self.last_snapshot.processes.clear();
            self.last_snapshot.adapters.clear();
            self.monitor_state.clear_cache();
            self.history_state.clear_cache();
            if self.active_tab != ActiveTab::History {
                self.history_state.report = HistoryReport::default();
            }
            self.assets.trim_to_recent(48);

            // 独立后台延时触发一次工作集整理，不依赖隐藏窗口的 WM_PAINT 重绘
            schedule_working_set_trim(&self.trim_generation);
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = false;
        self.trim_generation.fetch_add(1, Ordering::AcqRel);
        let _ = self.cmd_tx.send(Command::SetUiVisible(true));
        if self.active_tab == ActiveTab::History {
            let _ = self
                .cmd_tx
                .send(Command::QueryHistory(self.history_state.range));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        self.exiting = true;
        self.send_shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn open_rule_modal(&mut self, exe_path: String, app_name: String) {
        let key = exe_path.to_lowercase();
        let existing = self.last_snapshot.rules.get(&key);
        self.rule_modal = Some(RuleModalState::new(key, app_name, existing));
    }

    fn update_tray(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let tip = tray::format_tooltip(&self.last_snapshot);
        if tip != self.last_tray_tooltip {
            let _ = tray.set_tooltip(Some(&tip));
            self.last_tray_tooltip = tip;
        }

        let next_state = TrayMenuState::from_snapshot(&self.last_snapshot, Lang::current().id());
        if self.last_tray_state.as_ref() != Some(&next_state) {
            let menu = tray::build_menu(&next_state);
            tray.set_menu(Some(Box::new(menu)));
            self.last_tray_state = Some(next_state);
        }
    }

    fn handle_update_action(&mut self, ctx: &egui::Context, action: UpdateUiAction) {
        self.update_launch_error = None;
        match action {
            UpdateUiAction::CheckNow => {
                self.dismissed_update_tag = None;
                self.updater.check_async(ctx, Duration::ZERO, false);
            }
            UpdateUiAction::Download(info) => {
                self.updater.download_installer_async(ctx, info);
            }
            UpdateUiAction::Install => match self.updater.launch_installer() {
                Ok(()) => self.quit_app(ctx),
                Err(err) => self.update_launch_error = Some(err),
            },
            UpdateUiAction::OpenUrl(url) => {
                if let Err(err) = updater::open_url_in_browser(&url) {
                    self.update_launch_error = Some(err);
                }
            }
        }
    }
}

impl eframe::App for NetPulseApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.settings_modal.poll_startup(&mut self.settings, false) {
            self.persist_settings();
        }
        if self.start_hidden_pending {
            self.start_hidden_pending = false;
            if self.tray.is_some() {
                self.hide_to_tray(ctx);
            }
        }

        if self.settings.auto_check_updates && !self.startup_update_checked {
            self.startup_update_checked = true;
            self.updater.check_async(ctx, Duration::from_secs(3), true);
        }

        let mut got_snap = false;
        for snap in self.events.snapshots.try_iter() {
            self.last_snapshot = snap;
            self.snapshot_gen = self.snapshot_gen.wrapping_add(1);
            got_snap = true;
        }

        for report in self.events.history.try_iter() {
            if report.range.is_none() || report.range == Some(self.history_state.range) {
                self.history_state.report = report;
                self.history_gen = self.history_gen.wrapping_add(1);
            }
        }

        match self.events.errors.try_recv() {
            Ok(error) => self.backend_error = Some(error),
            Err(crossbeam_channel::TryRecvError::Disconnected) if !self.shutdown_sent => {
                self.backend_error = Some((Tr::BackendStopped, String::new()));
            }
            _ => {}
        }

        if got_snap {
            self.update_tray();
        }

        for act in self.tray_rx.try_iter().collect::<Vec<_>>() {
            match act {
                TrayAction::Show => self.show_window(ctx),
                TrayAction::TogglePause => {
                    let _ = self.cmd_tx.send(Command::TogglePause);
                }
                TrayAction::ToggleRule(exe_key) => {
                    let _ = self.cmd_tx.send(Command::ToggleRuleEnabled(exe_key));
                }
                TrayAction::Exit => self.quit_app(ctx),
            }
        }

        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if !self.hidden_to_tray {
            self.window_state.update(ctx, frame);
        }
        if minimized
            && !self.was_minimized
            && self.settings.minimize_to_tray
            && !self.hidden_to_tray
        {
            self.hide_to_tray(ctx);
        }
        self.was_minimized = minimized;

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.settings.close_to_tray && self.tray.is_some() && !self.exiting {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
            } else {
                self.send_shutdown();
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.window_state.save(storage);
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        // 直接清成主题底色，避免软件渲染时再混合一层覆盖整个窗口的矩形。
        self.palette.bg_canvas.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        apply_win11_rounded_corners_once(&mut self.rounded_corners_applied);
        handle_window_resize_edges(&ctx);

        self.draw_titlebar(ui);
        self.draw_status_banners(ui);

        let p = self.palette;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| match self.active_tab {
                ActiveTab::Monitor => {
                    if let Some(act) = show_monitor_view(
                        ui,
                        &mut self.monitor_state,
                        &self.last_snapshot,
                        self.snapshot_gen,
                        &self.settings.pinned_apps,
                        self.settings.show_unattributed,
                        &mut self.assets,
                        &p,
                    ) {
                        match act {
                            MonitorAction::OpenRuleModal { exe_path, app_name } => {
                                self.open_rule_modal(exe_path, app_name);
                            }
                            MonitorAction::RequestBlockToggle {
                                exe_path,
                                app_name,
                                blocked,
                            } => {
                                if blocked {
                                    self.block_confirm =
                                        Some(BlockConfirmModal::new(exe_path, app_name));
                                } else {
                                    let _ = self.cmd_tx.send(Command::ToggleBlock {
                                        exe_path,
                                        blocked: false,
                                    });
                                }
                            }
                            MonitorAction::QuickDownLimit {
                                exe_path,
                                down_limit,
                            } => {
                                let _ = self.cmd_tx.send(Command::QuickDownLimit {
                                    exe_path,
                                    down_limit,
                                });
                            }
                            MonitorAction::TogglePin(pin_key) => {
                                if let Some(pos) =
                                    self.settings.pinned_apps.iter().position(|k| k == &pin_key)
                                {
                                    self.settings.pinned_apps.remove(pos);
                                } else {
                                    self.settings.pinned_apps.push(pin_key);
                                }
                                self.persist_settings();
                            }
                            MonitorAction::ClearRule(exe_path) => {
                                let _ = self.cmd_tx.send(Command::RemoveRule(exe_path));
                            }
                            MonitorAction::SaveColWeights(w) => {
                                self.settings.monitor_col_weights = Some(w);
                                self.persist_settings();
                            }
                            MonitorAction::KillConnection {
                                protocol,
                                local,
                                remote,
                            } => {
                                let _ = self.cmd_tx.send(Command::KillConnection {
                                    protocol,
                                    local,
                                    remote,
                                });
                            }
                        }
                    }

                    let want_inspect = if self.monitor_state.connections_open {
                        self.monitor_state.selected_exe.clone()
                    } else {
                        None
                    };
                    if want_inspect != self.last_inspected_exe {
                        let _ = self
                            .cmd_tx
                            .send(Command::InspectProcess(want_inspect.clone()));
                        self.last_inspected_exe = want_inspect;
                    }
                }
                ActiveTab::History => {
                    if self.last_inspected_exe.is_some() {
                        let _ = self.cmd_tx.send(Command::InspectProcess(None));
                        self.last_inspected_exe = None;
                    }
                    if let Some(act) = show_history_view(
                        ui,
                        &mut self.history_state,
                        self.history_gen,
                        &mut self.assets,
                        &p,
                    ) {
                        match act {
                            HistoryAction::QueryRange(range) => {
                                let _ = self.cmd_tx.send(Command::QueryHistory(range));
                            }
                            HistoryAction::ClearHistory => {
                                let _ = self.cmd_tx.send(Command::ClearHistory);
                                let _ = self
                                    .cmd_tx
                                    .send(Command::QueryHistory(self.history_state.range));
                            }
                            HistoryAction::OpenRuleModal { exe_path, app_name } => {
                                self.open_rule_modal(exe_path, app_name);
                            }
                            HistoryAction::SaveColWeights(w) => {
                                self.settings.history_col_weights = Some(w);
                                self.persist_settings();
                            }
                        }
                    }
                }
            });

        // 无边框窗口 1px 极细外框描边
        let full_rect = ctx.content_rect();
        ui.painter().rect_stroke(
            full_rect,
            0.0,
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );

        if let Some(mut modal) = self.rule_modal.take() {
            match modal.show(&ctx, &mut self.assets, &p) {
                RuleModalOutcome::Open => self.rule_modal = Some(modal),
                RuleModalOutcome::Cancel => {}
                RuleModalOutcome::Save(rule) => {
                    let _ = self.cmd_tx.send(Command::SetRule(rule));
                }
                RuleModalOutcome::Remove(exe_path) => {
                    let _ = self.cmd_tx.send(Command::RemoveRule(exe_path));
                }
            }
        }

        if self.settings_modal.visible {
            let upd_state = self.updater.snapshot();
            let res = self
                .settings_modal
                .show(&ctx, &mut self.settings, &upd_state, &p);
            if res.theme_changed {
                self.palette = apply_theme(&ctx, self.settings.dark_mode);
            }
            if res.language_changed {
                i18n::apply_language_setting(&self.settings.language);
                self.last_tray_state = None;
                self.update_tray();
            }
            if res.settings_changed || res.theme_changed || res.language_changed {
                self.persist_settings();
            }
            if let Some(act) = res.update_action {
                self.handle_update_action(&ctx, act);
            }
        }

        if let Some(mut modal) = self.block_confirm.take() {
            match modal.show(&ctx, &mut self.assets, &p) {
                BlockConfirmOutcome::Open => self.block_confirm = Some(modal),
                BlockConfirmOutcome::Cancel => {}
                BlockConfirmOutcome::Confirm(exe_path) => {
                    let _ = self.cmd_tx.send(Command::ToggleBlock {
                        exe_path,
                        blocked: true,
                    });
                }
            }
        }
    }
}

impl Drop for NetPulseApp {
    fn drop(&mut self) {
        self.send_shutdown();
    }
}

fn schedule_working_set_trim(generation: &Arc<AtomicU64>) {
    let expected = generation.fetch_add(1, Ordering::AcqRel) + 1;
    let gen_ref = Arc::clone(generation);
    let _ = std::thread::Builder::new()
        .name("netpulse-ws-trim".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            if gen_ref.load(Ordering::Acquire) == expected {
                trim_process_working_set();
            }
        });
}

/// 窗口隐藏到托盘后请求 Windows 整理进程工作集，释放图形驱动初始化页与闲置冷页。
#[cfg(windows)]
fn trim_process_working_set() {
    use windows::Win32::System::Memory::{
        SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

#[cfg(not(windows))]
fn trim_process_working_set() {}
