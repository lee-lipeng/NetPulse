//! NetPulse 主界面应用层（Geist 瑞士极简设计系统 + 无边框一体顶栏）。

pub mod charts;
pub mod columns;
pub mod history_view;
pub mod icons;
pub mod monitor_view;
pub mod rule_modal;
pub mod settings_modal;
pub mod theme;
pub mod window_chrome;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke, Vec2};
use tray_icon::TrayIcon;

use crate::elevation;
use crate::i18n::{self, Lang, tr, trf};
use crate::single_instance;
use crate::storage::db::TrafficDb;
use crate::tray::{self, TrayAction, TrayMenuState};
use crate::types::{
    AppRule, AppSettings, CaptureMode, Command, GLOBAL_HISTORY_LEN, HistoryReport, Snapshot,
};
use crate::ui::history_view::{
    DEFAULT_HISTORY_COL_WEIGHTS, HistoryAction, HistoryViewState, show_history_view,
};
use crate::ui::icons::IconCache;
use crate::ui::monitor_view::{
    DEFAULT_MONITOR_COL_WEIGHTS, MonitorAction, MonitorViewState, show_monitor_view,
};
use crate::ui::rule_modal::{RuleModalOutcome, RuleModalState};
use crate::ui::settings_modal::{
    BlockConfirmModal, BlockConfirmOutcome, SettingsModal, UpdateUiAction,
};
use crate::ui::theme::{
    Palette, apply_theme, geist_primary_button, geist_tab_button, header_icon_button,
    paint_gear_icon, paint_pause_icon, paint_play_icon, paint_reset_icon, paint_shield_alert_icon,
    v_divider,
};
use crate::ui::window_chrome::{
    WindowControlAction, apply_win11_rounded_corners_once, draw_window_controls_rtl,
    handle_window_resize_edges,
};
use crate::units::{format_bytes, format_rate};
use crate::updater::{self, UpdateController, UpdateState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Monitor,
    History,
}

pub struct NetPulseApp {
    db_path: PathBuf,
    settings: AppSettings,
    palette: Palette,
    active_tab: ActiveTab,

    snapshot_rx: Receiver<Snapshot>,
    history_rx: Receiver<HistoryReport>,
    cmd_tx: Sender<Command>,

    tray: Option<TrayIcon>,
    tray_rx: Receiver<TrayAction>,
    last_tray_state: Option<TrayMenuState>,

    icon_cache: IconCache,
    rounded_corners_applied: bool,

    last_snapshot: Snapshot,
    last_inspected_exe: Option<String>,
    global_down_hist: VecDeque<u64>,
    global_up_hist: VecDeque<u64>,

    monitor_state: MonitorViewState,
    history_state: HistoryViewState,
    rule_modal: Option<RuleModalState>,
    settings_modal: Option<SettingsModal>,
    cached_autostart: Option<bool>,
    block_confirm: Option<BlockConfirmModal>,
    relaunch_error: Option<String>,
    updater: UpdateController,
    startup_update_checked: bool,
    dismissed_update_tag: Option<String>,
    update_launch_error: Option<String>,

    start_hidden_pending: bool,
    hidden_to_tray: bool,
    was_minimized: bool,
    exiting: bool,
    shutdown_sent: bool,
}

impl NetPulseApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_path: PathBuf,
        settings: AppSettings,
        initial_mode: CaptureMode,
        snapshot_rx: Receiver<Snapshot>,
        history_rx: Receiver<HistoryReport>,
        cmd_tx: Sender<Command>,
        start_hidden: bool,
    ) -> Self {
        i18n::font::install_system_fonts(&cc.egui_ctx);
        let palette = apply_theme(&cc.egui_ctx, settings.dark_mode);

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

        let mut global_down_hist = VecDeque::with_capacity(GLOBAL_HISTORY_LEN);
        let mut global_up_hist = VecDeque::with_capacity(GLOBAL_HISTORY_LEN);
        for _ in 0..GLOBAL_HISTORY_LEN {
            global_down_hist.push_back(0);
            global_up_hist.push_back(0);
        }

        let monitor_state = MonitorViewState {
            col_weights: settings
                .monitor_col_weights
                .filter(|w| w.iter().all(|v| v.is_finite() && *v > 0.01))
                .unwrap_or(DEFAULT_MONITOR_COL_WEIGHTS),
            ..Default::default()
        };

        let history_state = HistoryViewState {
            col_weights: settings
                .history_col_weights
                .filter(|w| w.iter().all(|v| v.is_finite() && *v > 0.01))
                .unwrap_or(DEFAULT_HISTORY_COL_WEIGHTS),
            ..Default::default()
        };

        Self {
            db_path,
            settings,
            palette,
            active_tab: ActiveTab::Monitor,
            snapshot_rx,
            history_rx,
            cmd_tx,
            tray,
            tray_rx,
            last_tray_state: None,
            icon_cache: IconCache::default(),
            rounded_corners_applied: false,
            last_snapshot: initial_snap,
            last_inspected_exe: None,
            global_down_hist,
            global_up_hist,
            monitor_state,
            history_state,
            rule_modal: None,
            settings_modal: None,
            cached_autostart: None,
            block_confirm: None,
            relaunch_error: None,
            updater: UpdateController::default(),
            startup_update_checked: false,
            dismissed_update_tag: None,
            update_launch_error: None,
            start_hidden_pending: start_hidden,
            hidden_to_tray: false,
            was_minimized: start_hidden,
            exiting: false,
            shutdown_sent: false,
        }
    }

    fn persist_settings(&self) {
        if let Ok(db) = TrafficDb::open(&self.db_path)
            && let Err(e) = db.save_settings(&self.settings)
        {
            tracing::warn!("save_settings failed: {e}");
        }
    }

    fn send_shutdown(&mut self) {
        if !self.shutdown_sent {
            let _ = self.cmd_tx.send(Command::Shutdown);
            self.shutdown_sent = true;
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden_to_tray = true;
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.hidden_to_tray = false;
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

    fn apply_quick_down_limit(&self, exe_path: String, down_limit: Option<u64>) {
        let key = exe_path.to_lowercase();
        let mut rule = self
            .last_snapshot
            .rules
            .get(&key)
            .cloned()
            .unwrap_or_else(|| AppRule::new(&key));
        rule.down_limit = down_limit;
        if down_limit.is_some() {
            rule.enabled = true;
            rule.blocked = false;
        }
        let _ = self.cmd_tx.send(Command::SetRule(rule));
    }

    fn update_tray(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let tip = tray::format_tooltip(&self.last_snapshot);
        let _ = tray.set_tooltip(Some(tip));

        let next_state = TrayMenuState::from_snapshot(&self.last_snapshot, Lang::current().id());
        if self.last_tray_state.as_ref() != Some(&next_state) {
            let menu = tray::build_menu(&next_state);
            tray.set_menu(Some(Box::new(menu)));
            self.last_tray_state = Some(next_state);
        }
    }

    /// Geist 极简一体顶栏（44px 纯净表面 + 底划线导航页签 + 零冗余留白）。
    fn draw_geist_titlebar(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        let frame = egui::Frame::NONE
            .fill(p.bg_canvas)
            .stroke(Stroke::NONE)
            .inner_margin(egui::Margin {
                left: 18,
                right: 10,
                top: 0,
                bottom: 0,
            });

        egui::Panel::top("geist_titlebar")
            .exact_size(44.0)
            .frame(frame)
            .show(ui, |ui| {
                let bar_rect = ui.max_rect();
                let drag_resp = ui.interact(
                    bar_rect,
                    ui.id().with("titlebar_drag_zone"),
                    Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    let is_max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    // 左侧：品牌图标 + 字标 + 运行态圆点
                    let brand_tex = self.icon_cache.brand_texture(ui.ctx());
                    ui.add(egui::Image::new((brand_tex.id(), Vec2::splat(18.0))).corner_radius(4.0));
                    ui.label(
                        RichText::new(tr!(AppName))
                            .strong()
                            .size(13.5)
                            .color(p.text_primary),
                    );
                    let (dot_color, dot_tip) = if self.last_snapshot.paused {
                        (p.text_muted, tr!(TooltipDriverPaused))
                    } else if matches!(self.last_snapshot.mode, CaptureMode::FullDriver) {
                        (p.ok, tr!(TooltipDriverRunning))
                    } else {
                        (p.warn_accent, tr!(TooltipDriverDegraded))
                    };
                    let (dr, dr_resp) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(dr.center(), 3.0, dot_color);
                    dr_resp.on_hover_text(dot_tip);

                    ui.add_space(16.0);

                    // Geist 招牌底划线导航页签（淘汰塑料胶囊槽）
                    for (tab, label) in [
                        (ActiveTab::Monitor, tr!(NavMonitor)),
                        (ActiveTab::History, tr!(NavHistory)),
                    ] {
                        if geist_tab_button(ui, self.active_tab == tab, label, 44.0, &p)
                            && self.active_tab != tab
                        {
                            self.active_tab = tab;
                            if tab == ActiveTab::History {
                                let _ = self
                                    .cmd_tx
                                    .send(Command::QueryHistory(self.history_state.range));
                            }
                        }
                    }

                    // 仅在历史统计页静默展示一行实时速率，实时页由下方 Hero 脉搏带承载，绝不重复
                    if self.active_tab == ActiveTab::History {
                        ui.add_space(12.0);
                        v_divider(ui, 14.0, p.border);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "↓ {}  ·  ↑ {}",
                                format_rate(self.last_snapshot.total_down_rate),
                                format_rate(self.last_snapshot.total_up_rate)
                            ))
                            .monospace()
                            .size(11.5)
                            .color(p.text_muted),
                        );
                    }

                    // 右侧：极简图标动作 + 融合原生窗口控制按钮
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        match draw_window_controls_rtl(ui, p.text_secondary, p.bg_hover) {
                            WindowControlAction::Minimize => {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                            }
                            WindowControlAction::ToggleMaximize => {
                                let is_max =
                                    ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                            }
                            WindowControlAction::Close => {
                                if self.settings.close_to_tray && self.tray.is_some() {
                                    self.hide_to_tray(ui.ctx());
                                } else {
                                    self.quit_app(ui.ctx());
                                }
                            }
                            WindowControlAction::None => {}
                        }

                        ui.add_space(4.0);
                        v_divider(ui, 16.0, p.border);
                        ui.add_space(4.0);

                        let settings_open = self.settings_modal.is_some();
                        let (set_fg, set_bg) = if settings_open {
                            (p.text_primary, p.bg_elevated)
                        } else {
                            (p.text_secondary, Color32::TRANSPARENT)
                        };
                        let set_resp = header_icon_button(
                            ui,
                            tr!(BtnSettings),
                            set_fg,
                            set_bg,
                            Stroke::NONE,
                            paint_gear_icon,
                        )
                        .on_hover_text(tr!(TooltipSettings));
                        if set_resp.clicked() {
                            if settings_open {
                                self.settings_modal = None;
                            } else {
                                self.settings_modal =
                                    Some(SettingsModal::open(ui.ctx(), self.cached_autostart));
                            }
                        }

                        let reset_resp = header_icon_button(
                            ui,
                            tr!(BtnResetSession),
                            p.text_secondary,
                            Color32::TRANSPARENT,
                            Stroke::NONE,
                            paint_reset_icon,
                        )
                        .on_hover_text(tr!(TooltipResetSession));
                        if reset_resp.clicked() {
                            let _ = self.cmd_tx.send(Command::ResetSessionStats);
                        }

                        let paused = self.last_snapshot.paused;
                        let pause_resp = if paused {
                            header_icon_button(
                                ui,
                                tr!(BtnResume),
                                p.warn,
                                p.warn_bg,
                                Stroke::new(1.0, p.warn_border),
                                paint_play_icon,
                            )
                            .on_hover_text(tr!(TooltipResume))
                        } else {
                            header_icon_button(
                                ui,
                                tr!(BtnPause),
                                p.text_secondary,
                                Color32::TRANSPARENT,
                                Stroke::NONE,
                                paint_pause_icon,
                            )
                            .on_hover_text(tr!(TooltipPause))
                        };
                        if pause_resp.clicked() {
                            let _ = self.cmd_tx.send(Command::SetPaused(!paused));
                        }
                    });
                });
            });

        // 顶栏 1px 瑞士发丝底线
        egui::Panel::top("geist_titlebar_sep")
            .exact_size(1.0)
            .frame(egui::Frame::NONE.fill(p.border))
            .show(ui, |_| {});
    }

    /// 100% 不透明实色 Geist 精简状态通告条（彻底杜绝浅色模式底色混黑问题）。
    fn draw_status_banners(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;

        if let CaptureMode::Degraded { reason } = self.last_snapshot.mode.clone() {
            let banner_frame = egui::Frame::NONE
                .fill(p.warn_bg)
                .stroke(Stroke::NONE)
                .inner_margin(egui::Margin::symmetric(20, 7));

            egui::Panel::top("degraded_banner")
                .frame(banner_frame)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        let (sr, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_shield_alert_icon(ui.painter(), sr.center(), p.warn_accent);

                        ui.label(
                            RichText::new(tr!(DegradedTitle))
                                .strong()
                                .size(12.0)
                                .color(p.warn),
                        );

                        let right_reserve = if !elevation::is_elevated() { 196.0 } else { 8.0 };
                        let msg_w = (ui.available_width() - right_reserve).max(120.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(msg_w, 20.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                let hint_resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(tr!(DegradedElevationHint))
                                            .size(11.5)
                                            .color(p.text_secondary),
                                    )
                                    .truncate(),
                                );
                                hint_resp.on_hover_text(&reason);
                            },
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !elevation::is_elevated()
                                && geist_primary_button(
                                    ui,
                                    tr!(BtnRelaunchAdmin),
                                    Vec2::new(0.0, 26.0),
                                    &p,
                                )
                                .clicked()
                            {
                                match elevation::relaunch_as_admin() {
                                    Ok(()) => self.quit_app(ui.ctx()),
                                    Err(e) => self.relaunch_error = Some(e),
                                }
                            }
                        });
                    });
                    if let Some(err) = &self.relaunch_error {
                        ui.add_space(3.0);
                        ui.label(RichText::new(err).size(11.0).color(p.danger));
                    }
                });

            egui::Panel::top("degraded_banner_sep")
                .exact_size(1.0)
                .frame(egui::Frame::NONE.fill(p.warn_border))
                .show(ui, |_| {});
        }

        if self.last_snapshot.paused {
            let frame = egui::Frame::NONE
                .fill(p.accent_soft)
                .inner_margin(egui::Margin::symmetric(20, 6));
            egui::Panel::top("paused_banner")
                .frame(frame)
                .show(ui, |ui| {
                    ui.label(RichText::new(tr!(PausedBanner)).size(11.5).color(p.accent));
                });
            egui::Panel::top("paused_banner_sep")
                .exact_size(1.0)
                .frame(egui::Frame::NONE.fill(p.border))
                .show(ui, |_| {});
        }

        // 发现新版本 / 正在下载 / 已就绪时的克制单行更新提示条（支持关闭隐藏）
        let upd_state = self.updater.snapshot();
        let show_upd_banner = match &upd_state {
            UpdateState::Available(info) => {
                self.dismissed_update_tag.as_deref() != Some(info.tag.as_str())
            }
            UpdateState::Downloading { .. } | UpdateState::ReadyToInstall { .. } => true,
            _ => false,
        };
        if show_upd_banner {
            let mut banner_action: Option<UpdateUiAction> = None;
            let mut dismiss_tag: Option<String> = None;

            let frame = egui::Frame::NONE
                .fill(p.accent_soft)
                .inner_margin(egui::Margin::symmetric(20, 6));
            egui::Panel::top("update_banner")
                .frame(frame)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        match &upd_state {
                            UpdateState::Available(info) => {
                                ui.label(
                                    RichText::new(trf!(UpdateAvailableBanner, tag = info.tag))
                                        .strong()
                                        .size(12.0)
                                        .color(p.accent),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let close_resp = ui.add(
                                        egui::Button::new(
                                            RichText::new("×").size(13.0).color(p.text_secondary),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE)
                                        .min_size(Vec2::new(22.0, 22.0)),
                                    );
                                    if close_resp.clicked() {
                                        dismiss_tag = Some(info.tag.clone());
                                    }
                                    if info.installer_url.is_some()
                                        && geist_primary_button(
                                            ui,
                                            tr!(BtnUpdateNow),
                                            Vec2::new(0.0, 24.0),
                                            &p,
                                        )
                                        .clicked()
                                    {
                                        banner_action =
                                            Some(UpdateUiAction::Download(info.clone()));
                                    }
                                    let rel_btn = ui.add(
                                        egui::Button::new(
                                            RichText::new(tr!(BtnOpenRelease))
                                                .size(11.5)
                                                .color(p.text_primary),
                                        )
                                        .fill(p.bg_card)
                                        .stroke(Stroke::new(1.0, p.border))
                                        .corner_radius(egui::CornerRadius::same(5))
                                        .min_size(Vec2::new(0.0, 24.0)),
                                    );
                                    if rel_btn.clicked() {
                                        banner_action = Some(UpdateUiAction::OpenUrl(
                                            info.release_url.clone(),
                                        ));
                                    }
                                });
                            }
                            UpdateState::Downloading {
                                info,
                                downloaded,
                                total,
                            } => {
                                let prog = match total {
                                    Some(t) if *t > 0 => format!(
                                        "{:.0}% ({} / {})",
                                        (*downloaded as f64 / *t as f64 * 100.0).clamp(0.0, 100.0),
                                        format_bytes(*downloaded),
                                        format_bytes(*t)
                                    ),
                                    _ => format_bytes(*downloaded),
                                };
                                ui.label(
                                    RichText::new(trf!(
                                        UpdateDownloading,
                                        tag = info.tag,
                                        progress = prog
                                    ))
                                    .monospace()
                                    .size(11.5)
                                    .color(p.accent),
                                );
                            }
                            UpdateState::ReadyToInstall { info, file_path } => {
                                ui.label(
                                    RichText::new(trf!(UpdateReady, tag = info.tag))
                                        .strong()
                                        .size(12.0)
                                        .color(p.ok),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if geist_primary_button(
                                        ui,
                                        tr!(BtnInstallUpdate),
                                        Vec2::new(0.0, 24.0),
                                        &p,
                                    )
                                    .clicked()
                                    {
                                        banner_action =
                                            Some(UpdateUiAction::Install(file_path.clone()));
                                    }
                                });
                            }
                            _ => {}
                        }
                    });
                    if let Some(err) = &self.update_launch_error {
                        ui.add_space(3.0);
                        ui.label(RichText::new(err).size(11.0).color(p.danger));
                    }
                });
            egui::Panel::top("update_banner_sep")
                .exact_size(1.0)
                .frame(egui::Frame::NONE.fill(p.border))
                .show(ui, |_| {});

            if let Some(tag) = dismiss_tag {
                self.dismissed_update_tag = Some(tag);
            }
            if let Some(act) = banner_action {
                let ctx = ui.ctx().clone();
                self.handle_update_action(&ctx, act);
            }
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
            UpdateUiAction::Install(path) => match updater::launch_installer(&path) {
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
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
        for snap in self.snapshot_rx.try_iter() {
            self.global_down_hist.push_back(snap.total_down_rate);
            while self.global_down_hist.len() > GLOBAL_HISTORY_LEN {
                self.global_down_hist.pop_front();
            }
            self.global_up_hist.push_back(snap.total_up_rate);
            while self.global_up_hist.len() > GLOBAL_HISTORY_LEN {
                self.global_up_hist.pop_front();
            }
            self.last_snapshot = snap;
            got_snap = true;
        }

        for report in self.history_rx.try_iter() {
            if report.range.is_none() || report.range == Some(self.history_state.range) {
                self.history_state.report = report;
            }
        }

        if got_snap {
            self.update_tray();
        }

        for act in self.tray_rx.try_iter().collect::<Vec<_>>() {
            match act {
                TrayAction::Show => self.show_window(ctx),
                TrayAction::TogglePause => {
                    let next = !self.last_snapshot.paused;
                    let _ = self.cmd_tx.send(Command::SetPaused(next));
                }
                TrayAction::ToggleRule(exe_key) => {
                    if let Some(r) = self.last_snapshot.rules.get(&exe_key) {
                        let _ = self.cmd_tx.send(Command::ToggleRuleEnabled {
                            exe_path: exe_key,
                            enabled: !r.enabled,
                        });
                    }
                }
                TrayAction::Exit => self.quit_app(ctx),
            }
        }

        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized && !self.was_minimized && self.settings.minimize_to_tray && !self.hidden_to_tray {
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

        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        apply_win11_rounded_corners_once(&mut self.rounded_corners_applied);
        handle_window_resize_edges(&ctx);

        self.draw_geist_titlebar(ui);
        self.draw_status_banners(ui);

        let p = self.palette;
        let central_frame = egui::Frame::NONE
            .fill(p.bg_canvas)
            .inner_margin(egui::Margin::ZERO);

        egui::CentralPanel::default()
            .frame(central_frame)
            .show(ui, |ui| match self.active_tab {
                ActiveTab::Monitor => {
                    if let Some(act) = show_monitor_view(
                        ui,
                        &mut self.monitor_state,
                        &self.last_snapshot,
                        &self.global_down_hist,
                        &self.global_up_hist,
                        &self.settings.pinned_apps,
                        self.settings.show_unattributed,
                        &mut self.icon_cache,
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
                            MonitorAction::QuickDownLimit { exe_path, down_limit } => {
                                self.apply_quick_down_limit(exe_path, down_limit);
                            }
                            MonitorAction::TogglePin(pin_key) => {
                                if let Some(pos) = self
                                    .settings
                                    .pinned_apps
                                    .iter()
                                    .position(|k| k == &pin_key)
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
                        let _ = self.cmd_tx.send(Command::InspectProcess(want_inspect.clone()));
                        self.last_inspected_exe = want_inspect;
                    }
                }
                ActiveTab::History => {
                    if self.last_inspected_exe.is_some() {
                        let _ = self.cmd_tx.send(Command::InspectProcess(None));
                        self.last_inspected_exe = None;
                    }
                    if let Some(act) =
                        show_history_view(ui, &mut self.history_state, &mut self.icon_cache, &p)
                    {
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
            match modal.show(&ctx, &mut self.icon_cache, &p) {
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

        if let Some(mut modal) = self.settings_modal.take() {
            let upd_state = self.updater.snapshot();
            let res = modal.show(&ctx, &mut self.settings, &upd_state, &p);
            self.cached_autostart = Some(modal.autostart_enabled);
            if res.theme_changed {
                self.palette = apply_theme(&ctx, self.settings.dark_mode);
            }
            if res.language_changed {
                i18n::apply_language_setting(&self.settings.language);
                self.last_tray_state = None;
            }
            if res.settings_changed || res.theme_changed || res.language_changed {
                self.persist_settings();
            }
            if let Some(act) = res.update_action {
                self.handle_update_action(&ctx, act);
            }
            if !res.closed {
                self.settings_modal = Some(modal);
            }
        }

        if let Some(mut modal) = self.block_confirm.take() {
            match modal.show(&ctx, &mut self.icon_cache, &p) {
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
