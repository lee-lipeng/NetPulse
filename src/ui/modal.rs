//! 设置与确认弹窗共用的外框、关闭和键盘提示。
use super::theme::Palette;
use crate::i18n::tr;
use eframe::egui::{self, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};

pub(super) fn modal_shell_frame(p: &Palette) -> egui::Frame {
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

pub(super) fn modal_footer_frame(p: &Palette) -> egui::Frame {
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

pub(super) fn full_hairline(ui: &mut egui::Ui, width: f32, p: &Palette) {
    let (sep, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(sep, 0.0, p.border_subtle);
}

pub(super) fn esc_keycap_hint(ui: &mut egui::Ui, p: &Palette) {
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

pub(super) fn close_x_button(ui: &mut egui::Ui, p: &Palette) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(r, 6.0, p.bg_hover);
    }
    let c = r.center();
    let stroke = Stroke::new(1.4, p.text_secondary);
    ui.painter()
        .line_segment([c + Vec2::new(-4.2, -4.2), c + Vec2::new(4.2, 4.2)], stroke);
    ui.painter()
        .line_segment([c + Vec2::new(4.2, -4.2), c + Vec2::new(-4.2, 4.2)], stroke);
    resp.clicked()
}
