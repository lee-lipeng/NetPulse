//! 管控前的二次确认。只有显式点击确认才会产生断网指令。
use super::assets::AppAssets;
use super::modal::{
    close_x_button, esc_keycap_hint, full_hairline, modal_footer_frame, modal_shell_frame,
};
use super::theme::{Palette, paint_ban_icon};
use crate::i18n::{tr, trf};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};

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
        icons: &mut AppAssets,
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
                            let icon_box = Rect::from_min_size(tile_rect.min, Vec2::splat(42.0));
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
                                egui::Image::new((tex.id(), Vec2::splat(26.0))).corner_radius(6.0),
                            );

                            // 右下角禁止角标（2px 与卡片同色的净空外环，高 DPI 依然清晰锐利）
                            let badge_c =
                                Pos2::new(icon_box.right() - 1.5, icon_box.bottom() - 1.5);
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

fn impact_bullet_row(ui: &mut egui::Ui, dot: Color32, text: &str, text_color: Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (dr, _) = ui.allocate_exact_size(Vec2::new(8.0, 16.0), Sense::hover());
        ui.painter()
            .circle_filled(Pos2::new(dr.center().x, dr.top() + 7.5), 2.8, dot);
        ui.add(egui::Label::new(RichText::new(text).size(12.2).color(text_color)).wrap());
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
