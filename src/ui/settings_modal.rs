//! Geist 瑞士极简弹窗集合（原生 `egui::Modal` + 分区视觉层级 + 独立操作底栏）：
//! 1. `SettingsModal` — 应用设置中心（开机自启、托盘行为、外观主题、多语言、版本与自动更新预留）
//! 2. `BlockConfirmModal` — 单程序「一键断网」二次确认弹窗（英雄图标角标 + 结构化影响说明 + 警示操作栏）

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI8, Ordering};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::autostart;
use crate::i18n::{Lang, tr, trf};
use crate::types::AppSettings;
use crate::ui::icons::IconCache;
use crate::ui::theme::{
    Palette, geist_primary_button, paint_ban_icon, paint_gear_icon, segmented_frame,
    segmented_item, toggle_switch,
};
use crate::units::format_bytes;
use crate::updater::{ReleaseInfo, UpdateState};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 设置弹窗触发的更新操作。
pub enum UpdateUiAction {
    CheckNow,
    Download(ReleaseInfo),
    Install(PathBuf),
    OpenUrl(String),
}

/// 设置弹窗运行状态。
pub struct SettingsModal {
    pub autostart_enabled: bool,
    pub autostart_error: Option<String>,
    autostart_dirty: bool,
    autostart_probe: Arc<AtomicI8>,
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
    /// 零阻塞打开设置弹窗：立即复用缓存自启状态，同时在后台静默刷新 `schtasks` 真实状态。
    pub fn open(ctx: &egui::Context, cached_autostart: Option<bool>) -> Self {
        let probe = Arc::new(AtomicI8::new(-1));
        let probe_bg = probe.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let enabled = autostart::is_enabled();
            probe_bg.store(if enabled { 1 } else { 0 }, Ordering::Release);
            wake.request_repaint();
        });

        Self {
            autostart_enabled: cached_autostart.unwrap_or(false),
            autostart_error: None,
            autostart_dirty: false,
            autostart_probe: probe,
        }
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

        if !self.autostart_dirty {
            match self.autostart_probe.load(Ordering::Acquire) {
                0 => self.autostart_enabled = false,
                1 => self.autostart_enabled = true,
                _ => {}
            }
        }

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
                            let (gr, _) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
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
                                    // 卡片 1：启动与系统行为
                                    section_title(ui, tr!(SettingsSecGeneral), p);
                                    ui.add_space(5.0);
                                    section_card(p).show(ui, |ui| {
                                        ui.set_width(ui.available_width());

                                        let mut auto_val = self.autostart_enabled;
                                        if switch_row(
                                            ui,
                                            tr!(SettingAutoStart),
                                            tr!(SettingAutoStartDesc),
                                            &mut auto_val,
                                            p.accent,
                                            p,
                                        ) {
                                            match autostart::set_enabled(
                                                auto_val,
                                                settings.start_minimized,
                                            ) {
                                                Ok(()) => {
                                                    self.autostart_enabled = auto_val;
                                                    self.autostart_dirty = true;
                                                    self.autostart_error = None;
                                                }
                                                Err(e) => {
                                                    self.autostart_error = Some(e);
                                                }
                                            }
                                        }

                                        if let Some(err) = &self.autostart_error {
                                            ui.add_space(3.0);
                                            ui.label(
                                                RichText::new(err).size(11.0).color(p.danger),
                                            );
                                        }

                                        row_divider(ui, p);

                                        if switch_row(
                                            ui,
                                            tr!(SettingStartMinimized),
                                            tr!(SettingStartMinimizedDesc),
                                            &mut settings.start_minimized,
                                            p.accent,
                                            p,
                                        ) {
                                            res.settings_changed = true;
                                            if self.autostart_enabled
                                                && let Err(e) = autostart::set_enabled(
                                                    true,
                                                    settings.start_minimized,
                                                )
                                            {
                                                self.autostart_error = Some(e);
                                            }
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

                                    ui.add_space(12.0);

                                    // 卡片 2：外观与语言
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
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    segmented_frame(p).show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 2.0;
                                                            if segmented_item(
                                                                ui,
                                                                !settings.dark_mode,
                                                                tr!(BtnThemeLight),
                                                                p,
                                                            ) && settings.dark_mode
                                                            {
                                                                settings.dark_mode = false;
                                                                res.theme_changed = true;
                                                                res.settings_changed = true;
                                                            }
                                                            if segmented_item(
                                                                ui,
                                                                settings.dark_mode,
                                                                tr!(BtnThemeDark),
                                                                p,
                                                            ) && !settings.dark_mode
                                                            {
                                                                settings.dark_mode = true;
                                                                res.theme_changed = true;
                                                                res.settings_changed = true;
                                                            }
                                                        });
                                                    });
                                                },
                                            );
                                        });

                                        row_divider(ui, p);

                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(tr!(SettingLangLabel))
                                                    .strong()
                                                    .size(12.5)
                                                    .color(p.text_primary),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    segmented_frame(p).show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 2.0;
                                                            let is_auto = settings
                                                                .language
                                                                .eq_ignore_ascii_case("auto");
                                                            if segmented_item(
                                                                ui,
                                                                is_auto,
                                                                tr!(LangAuto),
                                                                p,
                                                            ) && !is_auto
                                                            {
                                                                settings.language =
                                                                    "auto".to_string();
                                                                res.language_changed = true;
                                                                res.settings_changed = true;
                                                            }
                                                            for &lang in Lang::ALL {
                                                                let is_cur = !is_auto
                                                                    && Lang::current() == lang;
                                                                if segmented_item(
                                                                    ui,
                                                                    is_cur,
                                                                    lang.native_label(),
                                                                    p,
                                                                ) && !is_cur
                                                                {
                                                                    settings.language =
                                                                        lang.id().to_string();
                                                                    res.language_changed = true;
                                                                    res.settings_changed = true;
                                                                }
                                                            }
                                                        });
                                                    });
                                                },
                                            );
                                        });
                                    });

                                    ui.add_space(12.0);

                                    // 卡片 3：版本与自动更新预留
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

                                        // 第一行：左侧版本信息（按实际按钮文案动态预留右侧安全区，防止截断浪费与重叠），右侧仅放主操作按钮
                                        let ver_text =
                                            trf!(SettingVersionInfo, ver = APP_VERSION);
                                        let action_btn_label = match update_state {
                                            UpdateState::Idle | UpdateState::UpToDate => {
                                                Some(tr!(BtnCheckUpdate))
                                            }
                                            UpdateState::ReadyToInstall { .. } => {
                                                Some(tr!(BtnInstallUpdate))
                                            }
                                            UpdateState::Error(_) => Some(tr!(BtnRetry)),
                                            UpdateState::Checking
                                            | UpdateState::Available(_)
                                            | UpdateState::Downloading { .. } => None,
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
                                        let ver_w =
                                            (ui.available_width() - right_reserve).max(160.0);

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
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    match update_state {
                                                        UpdateState::Idle
                                                        | UpdateState::UpToDate => {
                                                            if small_outline_button(
                                                                ui,
                                                                tr!(BtnCheckUpdate),
                                                                p,
                                                            ) {
                                                                res.update_action =
                                                                    Some(UpdateUiAction::CheckNow);
                                                            }
                                                        }
                                                        UpdateState::ReadyToInstall {
                                                            file_path,
                                                            ..
                                                        } => {
                                                            if geist_primary_button(
                                                                ui,
                                                                tr!(BtnInstallUpdate),
                                                                Vec2::new(0.0, 24.0),
                                                                p,
                                                            )
                                                            .clicked()
                                                            {
                                                                res.update_action = Some(
                                                                    UpdateUiAction::Install(
                                                                        file_path.clone(),
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        UpdateState::Error(_) => {
                                                            if small_outline_button(
                                                                ui,
                                                                tr!(BtnRetry),
                                                                p,
                                                            ) {
                                                                res.update_action =
                                                                    Some(UpdateUiAction::CheckNow);
                                                            }
                                                        }
                                                        UpdateState::Checking
                                                        | UpdateState::Available(_)
                                                        | UpdateState::Downloading { .. } => {}
                                                    }
                                                },
                                            );
                                        });

                                        // 第二行：独立更新状态反馈行（避免与版本号同行挤压重叠）
                                        match update_state {
                                            UpdateState::Idle => {}
                                            UpdateState::Checking => {
                                                ui.add_space(4.0);
                                                update_status_line(
                                                    ui,
                                                    p.text_muted,
                                                    tr!(UpdateChecking),
                                                    p.text_muted,
                                                );
                                            }
                                            UpdateState::UpToDate => {
                                                ui.add_space(4.0);
                                                update_status_line(
                                                    ui,
                                                    p.ok,
                                                    tr!(UpdateUpToDate),
                                                    p.ok,
                                                );
                                            }
                                            UpdateState::Available(info) => {
                                                ui.add_space(6.0);
                                                let avail_text = trf!(
                                                    UpdateAvailableBanner,
                                                    tag = info.tag
                                                );
                                                let btn_reserve = if info.installer_url.is_some() {
                                                    210.0
                                                } else {
                                                    104.0
                                                };
                                                let msg_w = (ui.available_width() - btn_reserve)
                                                    .max(120.0);
                                                ui.horizontal(|ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(msg_w, 24.0),
                                                        Layout::left_to_right(Align::Center),
                                                        |ui| {
                                                            update_status_line(
                                                                ui,
                                                                p.accent,
                                                                &avail_text,
                                                                p.accent,
                                                            );
                                                        },
                                                    );
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.0;
                                                            if info.installer_url.is_some()
                                                                && geist_primary_button(
                                                                    ui,
                                                                    tr!(BtnUpdateNow),
                                                                    Vec2::new(0.0, 24.0),
                                                                    p,
                                                                )
                                                                .clicked()
                                                            {
                                                                res.update_action = Some(
                                                                    UpdateUiAction::Download(
                                                                        info.clone(),
                                                                    ),
                                                                );
                                                            }
                                                            if small_outline_button(
                                                                ui,
                                                                tr!(BtnOpenRelease),
                                                                p,
                                                            ) {
                                                                res.update_action = Some(
                                                                    UpdateUiAction::OpenUrl(
                                                                        info.release_url.clone(),
                                                                    ),
                                                                );
                                                            }
                                                        },
                                                    );
                                                });
                                            }
                                            UpdateState::Downloading {
                                                info,
                                                downloaded,
                                                total,
                                            } => {
                                                ui.add_space(4.0);
                                                let prog =
                                                    format_download_progress(*downloaded, *total);
                                                ui.label(
                                                    RichText::new(trf!(
                                                        UpdateDownloading,
                                                        tag = info.tag,
                                                        progress = prog
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(p.accent),
                                                );
                                                if let Some(total) = *total
                                                    && total > 0
                                                {
                                                    ui.add_space(5.0);
                                                    let ratio = (*downloaded as f32 / total as f32)
                                                        .clamp(0.0, 1.0);
                                                    ui.add(
                                                        egui::ProgressBar::new(ratio)
                                                            .desired_height(4.0)
                                                            .fill(p.accent),
                                                    );
                                                }
                                            }
                                            UpdateState::ReadyToInstall { info, .. } => {
                                                ui.add_space(4.0);
                                                let ready_text =
                                                    trf!(UpdateReady, tag = info.tag);
                                                update_status_line(ui, p.ok, &ready_text, p.ok);
                                            }
                                            UpdateState::Error(err) => {
                                                ui.add_space(4.0);
                                                let err_text =
                                                    trf!(UpdateCheckFailed, err = err);
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    let (dr, _) = ui.allocate_exact_size(
                                                        Vec2::splat(8.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter()
                                                        .circle_filled(dr.center(), 2.8, p.danger);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&err_text)
                                                                .size(10.8)
                                                                .color(p.danger),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(err);
                                                });
                                            }
                                        }
                                    });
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
                            if geist_primary_button(
                                ui,
                                tr!(BtnDone),
                                Vec2::new(82.0, 32.0),
                                p,
                            )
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

        res
    }
}

/// 一键断网二次确认弹窗（紧贴内容高度的 Geist 警示卡片）。
pub struct BlockConfirmModal {
    pub exe_path: String,
    pub app_name: String,
}

pub enum BlockConfirmOutcome {
    Open,
    Cancel,
    Confirm(String),
}

impl BlockConfirmModal {
    pub fn new(exe_path: String, app_name: String) -> Self {
        Self { exe_path, app_name }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        icons: &mut IconCache,
        p: &Palette,
    ) -> BlockConfirmOutcome {
        const MODAL_W: f32 = 420.0;
        let mut outcome = BlockConfirmOutcome::Open;

        let modal_id = egui::Id::new("block_confirm_modal_area");
        let modal_resp = egui::Modal::new(modal_id)
            .area(
                egui::Modal::default_area(modal_id)
                    .fade_in(false)
                    .default_size(Vec2::new(MODAL_W, 280.0)),
            )
            .backdrop_color(Color32::from_rgba_unmultiplied(15, 18, 25, 112))
            .frame(modal_shell_frame(p))
            .show(ctx, |ui| {
                ui.set_min_width(MODAL_W);
                ui.set_max_width(MODAL_W);
                ui.spacing_mut().item_spacing.y = 0.0;

                    // 1. 弹窗主内容区
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 22,
                            right: 20,
                            top: 20,
                            bottom: 18,
                        })
                        .show(ui, |ui| {
                            let content_w = MODAL_W - 42.0;
                            ui.set_width(content_w);

                            // 头部：程序英雄图标（附带断网红点角标） + 标题路径 + 关闭按钮
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;

                                // 46×46 组合图标容器：圆角软件图标底座 + 右下角白色描边红色禁止徽标
                                let (tile_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                                let icon_box =
                                    Rect::from_min_size(tile_rect.min, Vec2::splat(42.0));
                                ui.painter().rect_filled(icon_box, 10.0, p.bg_table_header);
                                ui.painter().rect_stroke(
                                    icon_box,
                                    10.0,
                                    Stroke::new(1.0, p.border_subtle),
                                    egui::StrokeKind::Inside,
                                );

                                let tex = icons.app_texture(ui.ctx(), &self.exe_path);
                                let img_rect =
                                    Rect::from_center_size(icon_box.center(), Vec2::splat(26.0));
                                ui.put(
                                    img_rect,
                                    egui::Image::new((tex.id(), Vec2::splat(26.0)))
                                        .corner_radius(6.0),
                                );

                                // 右下角禁止角标（2px 与卡片同色的净空外环，高 DPI 依然清晰锐利）
                                let badge_c = Pos2::new(icon_box.right() - 1.5, icon_box.bottom() - 1.5);
                                ui.painter().circle_filled(badge_c, 9.5, p.bg_card);
                                ui.painter().circle_filled(badge_c, 7.5, p.danger);
                                ui.painter().rect_filled(
                                    Rect::from_center_size(badge_c, Vec2::new(7.4, 2.0)),
                                    1.0,
                                    Color32::WHITE,
                                );

                                // 中间：直击主题的确认标题 + 单行截断程序路径
                                let title_w = (content_w - 46.0 - 26.0 - 24.0).max(160.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(title_w, 44.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.add_space(2.0);
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(trf!(
                                                    BlockConfirmTitle,
                                                    name = self.app_name
                                                ))
                                                .strong()
                                                .size(15.5)
                                                .color(p.text_primary),
                                            )
                                            .truncate(),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&self.exe_path)
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(p.text_muted),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&self.exe_path);
                                    },
                                );

                                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                                    if close_x_button(ui, p) {
                                        outcome = BlockConfirmOutcome::Cancel;
                                    }
                                });
                            });

                            ui.add_space(16.0);

                            // 结构化影响提示卡片（左侧 3px 警示竖条 + 两条高可读性要点）
                            let callout_resp = egui::Frame::NONE
                                .fill(p.bg_table_header)
                                .stroke(Stroke::new(1.0, p.border_subtle))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin {
                                    left: 16,
                                    right: 14,
                                    top: 12,
                                    bottom: 12,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(content_w - 30.0);
                                    impact_bullet_row(
                                        ui,
                                        p.danger,
                                        tr!(BlockConfirmImpactBlock),
                                        p.text_primary,
                                    );
                                    ui.add_space(8.0);
                                    impact_bullet_row(
                                        ui,
                                        p.ok,
                                        tr!(BlockConfirmImpactRestore),
                                        p.text_secondary,
                                    );
                                });

                            let cr = callout_resp.response.rect;
                            let accent_bar = Rect::from_min_max(
                                Pos2::new(cr.left() + 1.0, cr.top() + 9.0),
                                Pos2::new(cr.left() + 4.0, cr.bottom() - 9.0),
                            );
                            ui.painter().rect_filled(accent_bar, 1.5, p.danger);
                        });

                    // 2. 全宽 1px 细腻分隔线
                    full_hairline(ui, MODAL_W, p);

                    // 3. 底部独立操作栏（单行紧贴，绝不出现下方空白塌陷）
                    modal_footer_frame(p).show(ui, |ui| {
                        ui.set_width(MODAL_W - 42.0);
                        ui.horizontal(|ui| {
                            esc_keycap_hint(ui, p);

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                if danger_confirm_button(ui, tr!(BtnConfirmBlock), p).clicked() {
                                    outcome = BlockConfirmOutcome::Confirm(self.exe_path.clone());
                                }

                                let cancel_resp = ui.add(
                                    egui::Button::new(
                                        RichText::new(tr!(BtnCancel))
                                            .size(12.5)
                                            .color(p.text_primary),
                                    )
                                    .fill(p.bg_card)
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(Vec2::new(72.0, 32.0)),
                                );
                                if cancel_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if cancel_resp.clicked() {
                                    outcome = BlockConfirmOutcome::Cancel;
                                }
                            });
                        });
                    });
            });

        if matches!(outcome, BlockConfirmOutcome::Open) && modal_resp.should_close() {
            outcome = BlockConfirmOutcome::Cancel;
        }

        outcome
    }
}

fn modal_shell_frame(p: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .shadow(egui::Shadow {
            offset: [0, 18],
            blur: 42,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(10, 14, 24, 52),
        })
        .inner_margin(egui::Margin::same(1))
}

fn modal_footer_frame(p: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: 13,
            se: 13,
        })
        .inner_margin(egui::Margin {
            left: 22,
            right: 20,
            top: 12,
            bottom: 12,
        })
}

fn full_hairline(ui: &mut egui::Ui, width: f32, p: &Palette) {
    let (sep, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(sep, 0.0, p.border_subtle);
}

fn impact_bullet_row(ui: &mut egui::Ui, dot: Color32, text: &str, text_color: Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (dr, _) = ui.allocate_exact_size(Vec2::new(8.0, 16.0), Sense::hover());
        ui.painter()
            .circle_filled(Pos2::new(dr.center().x, dr.top() + 7.5), 2.8, dot);
        ui.add(egui::Label::new(RichText::new(text).size(12.2).color(text_color)).wrap());
    });
}

fn esc_keycap_hint(ui: &mut egui::Ui, p: &Palette) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        egui::Frame::NONE
            .fill(p.bg_card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(5, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Esc")
                        .monospace()
                        .size(10.0)
                        .color(p.text_muted),
                );
            });
        ui.label(
            RichText::new(tr!(ModalEscHint))
                .size(11.0)
                .color(p.text_muted),
        );
    });
}

fn danger_confirm_button(ui: &mut egui::Ui, label: &str, p: &Palette) -> egui::Response {
    let font = egui::FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE);
    let w = (14.0 + 12.0 + 6.0 + galley.size().x + 14.0).max(102.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fill = if resp.is_pointer_button_down_on() {
        p.danger.gamma_multiply(0.84)
    } else if resp.hovered() {
        p.danger.gamma_multiply(0.92)
    } else {
        p.danger
    };
    ui.painter().rect_filled(rect, 8.0, fill);

    let total_inner = 11.0 + 6.0 + galley.size().x;
    let start_x = rect.center().x - total_inner * 0.5;
    paint_ban_icon(
        ui.painter(),
        Pos2::new(start_x + 5.5, rect.center().y),
        Color32::WHITE,
    );
    ui.painter().galley(
        Pos2::new(start_x + 17.0, rect.center().y - galley.size().y * 0.5),
        galley,
        Color32::WHITE,
    );
    resp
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
            ui.label(RichText::new(title).strong().size(12.5).color(p.text_primary));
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
        ui.add(
            egui::Label::new(RichText::new(text).size(11.0).color(text_color)).truncate(),
        )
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

fn close_x_button(ui: &mut egui::Ui, p: &Palette) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(r, 6.0, p.bg_hover);
    }
    let c = r.center();
    let stroke = Stroke::new(1.4, p.text_secondary);
    ui.painter().line_segment(
        [c + Vec2::new(-4.2, -4.2), c + Vec2::new(4.2, 4.2)],
        stroke,
    );
    ui.painter().line_segment(
        [c + Vec2::new(4.2, -4.2), c + Vec2::new(-4.2, 4.2)],
        stroke,
    );
    resp.clicked()
}
