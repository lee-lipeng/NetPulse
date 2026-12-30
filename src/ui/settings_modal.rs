//! 应用设置的启动、外观与更新操作。
mod startup;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};

use super::modal::{
    close_x_button, esc_keycap_hint, full_hairline, modal_footer_frame, modal_shell_frame,
};
use crate::i18n::{Lang, tr, trf};
use crate::types::AppSettings;
use crate::ui::theme::{
    Palette, geist_primary_button, paint_gear_icon, segmented_frame, segmented_item, toggle_switch,
};
use crate::units::format_bytes;
use crate::updater::{ReleaseInfo, UpdateState};

use crate::updater::CURRENT_VERSION;

/// 设置弹窗触发的更新操作。
pub enum UpdateUiAction {
    CheckNow,
    Download(ReleaseInfo),
    Install,
    OpenUrl(String),
}

#[derive(Default)]
pub struct SettingsModal {
    pub visible: bool,
    startup: startup::Startup,
}

/// 设置弹窗在当前帧产生的变更事件。
#[derive(Default)]
pub struct SettingsModalResult {
    pub closed: bool,
    pub settings_changed: bool,
    pub theme_changed: bool,
    pub language_changed: bool,
    pub update_action: Option<UpdateUiAction>,
}

impl SettingsModal {
    pub fn toggle(&mut self, ctx: &egui::Context) {
        self.visible = !self.visible;
        if self.visible {
            self.startup.refresh(ctx);
        }
    }

    pub fn poll_startup(&mut self, settings: &mut AppSettings, exiting: bool) -> bool {
        self.startup.poll(&mut settings.start_minimized, exiting)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut AppSettings,
        update_state: &UpdateState,
        p: &Palette,
    ) -> SettingsModalResult {
        const MODAL_W: f32 = 504.0;
        let mut res = SettingsModalResult::default();

        let screen = ctx.content_rect();
        let modal_id = egui::Id::new("settings_modal_area");
        let modal_resp = egui::Modal::new(modal_id)
            .area(
                egui::Modal::default_area(modal_id)
                    .fade_in(false)
                    .default_size(Vec2::new(MODAL_W, 640.0)),
            )
            .backdrop_color(Color32::from_rgba_unmultiplied(15, 18, 25, 112))
            .frame(modal_shell_frame(p))
            .show(ctx, |ui| {
                ui.set_min_width(MODAL_W);
                ui.set_max_width(MODAL_W);
                ui.spacing_mut().item_spacing.y = 0.0;

                // 主体内容区：常规窗口高度直接展开渲染，彻底避免 ScrollArea auto_shrink 导致首帧从下往上跳动
                let need_scroll = screen.height() < 700.0;
                let fixed_scroll_h = (screen.height() - 180.0).max(220.0);
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: 22,
                        right: 20,
                        top: 20,
                        bottom: 16,
                    })
                    .show(ui, |ui| {
                        ui.set_width(MODAL_W - 42.0);
                        // 顶部标题栏
                        ui.horizontal(|ui| {
                            let (gr, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                            ui.painter().rect_filled(gr, 8.0, p.bg_elevated);
                            paint_gear_icon(ui.painter(), gr.center(), p.text_primary);
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(
                                    RichText::new(tr!(SettingsTitle))
                                        .strong()
                                        .size(15.0)
                                        .color(p.text_primary),
                                );
                                ui.label(
                                    RichText::new(tr!(SettingsSubtitle))
                                        .size(11.5)
                                        .color(p.text_muted),
                                );
                            });

                            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                if close_x_button(ui, p) {
                                    res.closed = true;
                                }
                            });
                        });

                        ui.add_space(14.0);

                        let mut render_sections = |ui: &mut egui::Ui| {
                            self.general(ui, settings, p, &mut res);
                            ui.add_space(12.0);
                            appearance(ui, settings, p, &mut res);
                            ui.add_space(12.0);
                            updates(ui, settings, update_state, p, &mut res);
                        };

                        if need_scroll {
                            egui::ScrollArea::vertical()
                                .id_salt("settings_modal_scroll")
                                .min_scrolled_height(fixed_scroll_h)
                                .max_height(fixed_scroll_h)
                                .auto_shrink([false, false])
                                .show(ui, render_sections);
                        } else {
                            render_sections(ui);
                        }
                    });

                // 底部分隔线 + 精致操作栏
                full_hairline(ui, MODAL_W, p);
                modal_footer_frame(p).show(ui, |ui| {
                    ui.set_width(MODAL_W - 42.0);
                    ui.horizontal(|ui| {
                        esc_keycap_hint(ui, p);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if geist_primary_button(ui, tr!(BtnDone), Vec2::new(82.0, 32.0), p)
                                .clicked()
                            {
                                res.closed = true;
                            }
                        });
                    });
                });
            });

        if modal_resp.should_close() {
            res.closed = true;
        }

        self.visible = !res.closed;
        res
    }

    fn general(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut AppSettings,
        p: &Palette,
        res: &mut SettingsModalResult,
    ) {
        section_title(ui, tr!(SettingsSecGeneral), p);
        ui.add_space(5.0);
        section_card(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let startup = &mut self.startup;
            ui.add_enabled_ui(!startup.busy(), |ui| {
                let mut enabled = startup.enabled;
                if switch_row(
                    ui,
                    tr!(SettingAutoStart),
                    tr!(SettingAutoStartDesc),
                    &mut enabled,
                    p.accent,
                    p,
                ) {
                    startup.change(ui.ctx(), enabled, settings.start_minimized);
                }
                row_divider(ui, p);
                let mut minimized = settings.start_minimized;
                if switch_row(
                    ui,
                    tr!(SettingStartMinimized),
                    tr!(SettingStartMinimizedDesc),
                    &mut minimized,
                    p.accent,
                    p,
                ) {
                    if startup.enabled {
                        startup.change(ui.ctx(), true, minimized);
                    } else {
                        settings.start_minimized = minimized;
                        res.settings_changed = true;
                    }
                }
            });
            if let Some(err) = &startup.error {
                ui.add_space(3.0);
                ui.label(RichText::new(err).size(11.0).color(p.danger));
            }
            row_divider(ui, p);

            if switch_row(
                ui,
                tr!(SettingCloseToTray),
                tr!(SettingCloseToTrayDesc),
                &mut settings.close_to_tray,
                p.accent,
                p,
            ) {
                res.settings_changed = true;
            }

            row_divider(ui, p);

            if switch_row(
                ui,
                tr!(SettingMinToTray),
                tr!(SettingMinToTrayDesc),
                &mut settings.minimize_to_tray,
                p.accent,
                p,
            ) {
                res.settings_changed = true;
            }

            row_divider(ui, p);

            if switch_row(
                ui,
                tr!(SettingShowUnattributed),
                tr!(SettingShowUnattributedDesc),
                &mut settings.show_unattributed,
                p.accent,
                p,
            ) {
                res.settings_changed = true;
            }
        });
    }
}

fn appearance(
    ui: &mut egui::Ui,
    settings: &mut AppSettings,
    p: &Palette,
    res: &mut SettingsModalResult,
) {
    section_title(ui, tr!(SettingsSecAppearance), p);
    ui.add_space(5.0);
    section_card(p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr!(SettingThemeLabel))
                    .strong()
                    .size(12.5)
                    .color(p.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                segmented_frame(p).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if segmented_item(ui, !settings.dark_mode, tr!(BtnThemeLight), p)
                            && settings.dark_mode
                        {
                            settings.dark_mode = false;
                            res.theme_changed = true;
                            res.settings_changed = true;
                        }
                        if segmented_item(ui, settings.dark_mode, tr!(BtnThemeDark), p)
                            && !settings.dark_mode
                        {
                            settings.dark_mode = true;
                            res.theme_changed = true;
                            res.settings_changed = true;
                        }
                    });
                });
            });
        });

        row_divider(ui, p);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr!(SettingLangLabel))
                    .strong()
                    .size(12.5)
                    .color(p.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                segmented_frame(p).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let is_auto = settings.language.eq_ignore_ascii_case("auto");
                        if segmented_item(ui, is_auto, tr!(LangAuto), p) && !is_auto {
                            settings.language = "auto".to_string();
                            res.language_changed = true;
                            res.settings_changed = true;
                        }
                        for &lang in Lang::ALL {
                            let is_cur = !is_auto && Lang::current() == lang;
                            if segmented_item(ui, is_cur, lang.native_label(), p) && !is_cur {
                                settings.language = lang.id().to_string();
                                res.language_changed = true;
                                res.settings_changed = true;
                            }
                        }
                    });
                });
            });
        });
    });
}

fn updates(
    ui: &mut egui::Ui,
    settings: &mut AppSettings,
    update_state: &UpdateState,
    p: &Palette,
    res: &mut SettingsModalResult,
) {
    section_title(ui, tr!(SettingsSecUpdates), p);
    ui.add_space(5.0);
    section_card(p).show(ui, |ui| {
        ui.set_width(ui.available_width());

        if switch_row(
            ui,
            tr!(SettingAutoUpdate),
            tr!(SettingAutoUpdateDesc),
            &mut settings.auto_check_updates,
            p.accent,
            p,
        ) {
            res.settings_changed = true;
        }

        row_divider(ui, p);

        update_controls(ui, update_state, p, res);
        update_feedback(ui, update_state, p, res);
    });
}

fn update_controls(
    ui: &mut egui::Ui,
    update_state: &UpdateState,
    p: &Palette,
    res: &mut SettingsModalResult,
) {
    let ver_text = trf!(
        SettingVersionInfo,
        ver = CURRENT_VERSION,
        driver = env!("WINDIVERT_VERSION")
    );
    let action_btn_label = match update_state {
        UpdateState::Idle | UpdateState::UpToDate => Some(tr!(BtnCheckUpdate)),
        UpdateState::ReadyToInstall { .. } => Some(tr!(BtnInstallUpdate)),
        UpdateState::Error(_) => Some(tr!(BtnRetry)),
        UpdateState::Checking | UpdateState::Available(_) | UpdateState::Downloading { .. } => None,
    };
    let right_reserve = action_btn_label.map_or(0.0, |lbl| {
        let w = ui
            .painter()
            .layout_no_wrap(
                lbl.to_string(),
                egui::FontId::proportional(11.0),
                p.text_primary,
            )
            .size()
            .x;
        w + 30.0
    });
    let ver_w = (ui.available_width() - right_reserve).max(160.0);

    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(ver_w, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&ver_text)
                            .monospace()
                            .size(11.0)
                            .color(p.text_muted),
                    )
                    .truncate(),
                )
                .on_hover_text(&ver_text);
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            match update_state {
                UpdateState::Idle | UpdateState::UpToDate => {
                    if small_outline_button(ui, tr!(BtnCheckUpdate), p) {
                        res.update_action = Some(UpdateUiAction::CheckNow);
                    }
                }
                UpdateState::ReadyToInstall { .. } => {
                    if geist_primary_button(ui, tr!(BtnInstallUpdate), Vec2::new(0.0, 24.0), p)
                        .clicked()
                    {
                        res.update_action = Some(UpdateUiAction::Install);
                    }
                }
                UpdateState::Error(_) => {
                    if small_outline_button(ui, tr!(BtnRetry), p) {
                        res.update_action = Some(UpdateUiAction::CheckNow);
                    }
                }
                UpdateState::Checking
                | UpdateState::Available(_)
                | UpdateState::Downloading { .. } => {}
            }
        });
    });
}

fn update_feedback(
    ui: &mut egui::Ui,
    update_state: &UpdateState,
    p: &Palette,
    res: &mut SettingsModalResult,
) {
    match update_state {
        UpdateState::Idle => {}
        UpdateState::Checking => {
            ui.add_space(4.0);
            update_status_line(ui, p.text_muted, tr!(UpdateChecking), p.text_muted);
        }
        UpdateState::UpToDate => {
            ui.add_space(4.0);
            update_status_line(ui, p.ok, tr!(UpdateUpToDate), p.ok);
        }
        UpdateState::Available(info) => {
            ui.add_space(6.0);
            let avail_text = trf!(UpdateAvailableBanner, tag = info.tag);
            let btn_reserve = if info.has_installer() { 210.0 } else { 104.0 };
            let msg_w = (ui.available_width() - btn_reserve).max(120.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(msg_w, 24.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        update_status_line(ui, p.accent, &avail_text, p.accent);
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if info.has_installer()
                        && geist_primary_button(ui, tr!(BtnUpdateNow), Vec2::new(0.0, 24.0), p)
                            .clicked()
                    {
                        res.update_action = Some(UpdateUiAction::Download(info.clone()));
                    }
                    if small_outline_button(ui, tr!(BtnOpenRelease), p) {
                        res.update_action = Some(UpdateUiAction::OpenUrl(info.release_url.clone()));
                    }
                });
            });
        }
        UpdateState::Downloading {
            info,
            downloaded,
            total,
        } => {
            ui.add_space(4.0);
            let prog = format_download_progress(*downloaded, *total);
            ui.label(
                RichText::new(trf!(UpdateDownloading, tag = info.tag, progress = prog))
                    .monospace()
                    .size(11.0)
                    .color(p.accent),
            );
            if let Some(total) = *total
                && total > 0
            {
                ui.add_space(5.0);
                let ratio = (*downloaded as f32 / total as f32).clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(ratio)
                        .desired_height(4.0)
                        .fill(p.accent),
                );
            }
        }
        UpdateState::ReadyToInstall { info, .. } => {
            ui.add_space(4.0);
            let ready_text = trf!(UpdateReady, tag = info.tag);
            update_status_line(ui, p.ok, &ready_text, p.ok);
        }
        UpdateState::Error(err) => {
            ui.add_space(4.0);
            let err_text = trf!(UpdateCheckFailed, err = err);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 2.8, p.danger);
                ui.add(
                    egui::Label::new(RichText::new(&err_text).size(10.8).color(p.danger))
                        .truncate(),
                )
                .on_hover_text(err);
            });
        }
    }
}

fn section_title(ui: &mut egui::Ui, title: &str, p: &Palette) {
    ui.label(
        RichText::new(title)
            .size(11.5)
            .strong()
            .color(p.text_secondary),
    );
}

fn section_card(p: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
}

fn row_divider(ui: &mut egui::Ui, p: &Palette) {
    ui.add_space(6.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, p.border_subtle);
    ui.add_space(6.0);
}

fn switch_row(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    value: &mut bool,
    active_color: Color32,
    p: &Palette,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(
                RichText::new(title)
                    .strong()
                    .size(12.5)
                    .color(p.text_primary),
            );
            ui.label(RichText::new(desc).size(11.0).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if toggle_switch(ui, value, active_color, p) {
                changed = true;
            }
        });
    });
    changed
}

fn update_status_line(ui: &mut egui::Ui, dot_color: Color32, text: &str, text_color: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (dr, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(dr.center(), 2.8, dot_color);
        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(text_color)).truncate())
            .on_hover_text(text);
    });
}

fn small_outline_button(ui: &mut egui::Ui, label: &str, p: &Palette) -> bool {
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(11.0).color(p.text_primary))
            .fill(p.bg_card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(0.0, 24.0)),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

fn format_download_progress(downloaded: u64, total: Option<u64>) -> String {
    match total {
        Some(t) if t > 0 => format!(
            "{:.0}% ({} / {})",
            (downloaded as f64 / t as f64 * 100.0).clamp(0.0, 100.0),
            format_bytes(downloaded),
            format_bytes(t)
        ),
        _ => format_bytes(downloaded),
    }
}
