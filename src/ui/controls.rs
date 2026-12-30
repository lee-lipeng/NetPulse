//! 窗口顶栏与状态提示，仅将用户动作转交给应用和后台控制器。
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke, Vec2};

use super::theme::{
    geist_primary_button, geist_tab_button, header_icon_button, paint_gear_icon, paint_pause_icon,
    paint_play_icon, paint_reset_icon, paint_shield_alert_icon, v_divider,
};
use super::window_chrome::{WindowControlAction, draw_window_controls_rtl};
use super::{ActiveTab, NetPulseApp, settings_modal::UpdateUiAction};
use crate::elevation;
use crate::i18n::{tr, trf};
use crate::types::{CaptureMode, Command};
use crate::units::{format_bytes, format_rate};
use crate::updater::UpdateState;

impl NetPulseApp {
    pub(super) fn draw_titlebar(&mut self, ui: &mut egui::Ui) {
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
                    let brand_tex = self.assets.brand_texture(ui.ctx());
                    ui.add(
                        egui::Image::new((brand_tex.id(), Vec2::splat(18.0))).corner_radius(4.0),
                    );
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
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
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

                        let settings_open = self.settings_modal.visible;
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
                            self.settings_modal.toggle(ui.ctx());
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
                            let _ = self.cmd_tx.send(Command::TogglePause);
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

    pub(super) fn draw_status_banners(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;

        if let Some((reason, detail)) = &self.backend_error {
            let mut dismiss = false;
            egui::Panel::top("backend_error")
                .frame(
                    egui::Frame::NONE
                        .fill(p.warn_bg)
                        .inner_margin(egui::Margin::symmetric(20, 6)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.colored_label(p.warn, reason.text())
                            .on_hover_text(detail);
                        dismiss = ui.small_button("×").clicked();
                    });
                });
            if dismiss {
                self.backend_error = None;
            }
        }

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

                        let can_elevate = !elevation::is_elevated();
                        let right_reserve = if can_elevate { 196.0 } else { 8.0 };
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
                            if can_elevate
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
                                    if info.has_installer()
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
                                        banner_action =
                                            Some(UpdateUiAction::OpenUrl(info.release_url.clone()));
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
                            UpdateState::ReadyToInstall { info, .. } => {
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
                                        banner_action = Some(UpdateUiAction::Install);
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
}
