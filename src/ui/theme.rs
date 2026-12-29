//! Geist 瑞士极简视觉系统（Vercel Geist + Radix Neutral 12-Step 灰阶范式）。
//!
//! 设计原则：
//! - 95% 纯净黑白灰阶 + 5% 高精度信号色，所有面板/横幅底色严格采用 100% 不透明实色，
//!   彻底杜绝半透明 RGBA 与原生窗口黑色底板叠加产生黑条的视觉事故。
//! - 摒弃卡片套卡片的冗余边框，用 1px 极细发丝分割线与字号/字重对比建立清晰层次。
//! - 统一底划线页签、高对比单色主操作按钮、5.5px 语义指示点与极简矢量图标。

use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Style, Vec2, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_canvas: Color32,
    pub bg_card: Color32,
    pub bg_table_header: Color32,
    pub bg_elevated: Color32,
    pub bg_segment_track: Color32,
    pub bg_segment_active: Color32,
    pub bg_row_alt: Color32,
    pub bg_hover: Color32,
    pub bg_selected: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    /// Geist 标志性高对比主按钮底色（浅色近黑 #111 / 深色近白 #EDEDED）。
    pub primary_btn_bg: Color32,
    pub primary_btn_fg: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub down: Color32,
    pub down_fill: Color32,
    pub up: Color32,
    pub up_fill: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub warn_accent: Color32,
    pub warn_bg: Color32,
    pub warn_border: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
}

impl Palette {
    /// Geist Obsidian 极简深色主题（所有面板表面严格不透明，层级清晰）。
    pub fn dark() -> Self {
        Self {
            bg_canvas: Color32::from_rgb(10, 10, 11),          // #0A0A0B
            bg_card: Color32::from_rgb(20, 20, 23),            // #141417（弹窗/浮层清晰抬升）
            bg_table_header: Color32::from_rgb(15, 15, 17),    // #0F0F11
            bg_elevated: Color32::from_rgb(28, 28, 32),        // #1C1C20
            bg_segment_track: Color32::from_rgb(22, 22, 26),
            bg_segment_active: Color32::from_rgb(40, 40, 46),
            bg_row_alt: Color32::from_rgb(13, 13, 15),
            bg_hover: Color32::from_rgb(22, 22, 26),
            bg_selected: Color32::from_rgb(25, 28, 35),
            border: Color32::from_rgb(40, 40, 45),             // #28282D
            border_subtle: Color32::from_rgb(28, 28, 33),      // #1C1C21
            text_primary: Color32::from_rgb(237, 237, 237),    // #EDEDED
            text_secondary: Color32::from_rgb(154, 154, 162),  // #9A9AA2
            text_muted: Color32::from_rgb(102, 102, 110),      // #66666E
            primary_btn_bg: Color32::from_rgb(237, 237, 237),  // #EDEDED
            primary_btn_fg: Color32::from_rgb(10, 10, 11),     // #0A0A0B
            accent: Color32::from_rgb(50, 145, 255),           // #3291FF
            accent_soft: Color32::from_rgb(18, 34, 56),        // 不透明深蓝底
            down: Color32::from_rgb(45, 212, 191),             // #2DD4BF
            down_fill: Color32::from_rgba_unmultiplied(45, 212, 191, 30),
            up: Color32::from_rgb(167, 139, 250),              // #A78BFA
            up_fill: Color32::from_rgba_unmultiplied(167, 139, 250, 24),
            ok: Color32::from_rgb(45, 212, 191),
            warn: Color32::from_rgb(245, 196, 81),             // #F5C451
            warn_accent: Color32::from_rgb(245, 158, 11),      // #F59E0B
            warn_bg: Color32::from_rgb(29, 23, 12),            // 不透明暖深琥珀底
            warn_border: Color32::from_rgb(61, 47, 21),
            danger: Color32::from_rgb(244, 63, 94),
            danger_bg: Color32::from_rgb(43, 18, 24),
        }
    }

    /// Geist Pure 瑞士极简浅色主题（纯白通透画布 + 1px 发丝灰线 + 高对比墨黑字）。
    pub fn light() -> Self {
        Self {
            bg_canvas: Color32::from_rgb(255, 255, 255),       // #FFFFFF
            bg_card: Color32::from_rgb(255, 255, 255),         // #FFFFFF
            bg_table_header: Color32::from_rgb(250, 250, 250), // #FAFAFA
            bg_elevated: Color32::from_rgb(243, 244, 246),     // #F3F4F6
            bg_segment_track: Color32::from_rgb(242, 243, 245),
            bg_segment_active: Color32::from_rgb(255, 255, 255),
            bg_row_alt: Color32::from_rgb(250, 250, 251),
            bg_hover: Color32::from_rgb(246, 247, 249),        // 不透明柔灰悬停
            bg_selected: Color32::from_rgb(242, 245, 249),     // 不透明冷静选中底
            border: Color32::from_rgb(230, 232, 236),          // #E6E8EC
            border_subtle: Color32::from_rgb(239, 240, 242),   // #EFF0F2
            text_primary: Color32::from_rgb(17, 17, 17),       // #111111
            text_secondary: Color32::from_rgb(85, 85, 85),     // #555555
            text_muted: Color32::from_rgb(148, 153, 163),      // #9499A3
            primary_btn_bg: Color32::from_rgb(17, 17, 17),     // #111111
            primary_btn_fg: Color32::from_rgb(255, 255, 255),  // #FFFFFF
            accent: Color32::from_rgb(0, 112, 243),            // #0070F3
            accent_soft: Color32::from_rgb(234, 243, 255),     // 不透明浅蓝底
            down: Color32::from_rgb(13, 148, 136),             // #0D9488
            down_fill: Color32::from_rgba_unmultiplied(13, 148, 136, 24),
            up: Color32::from_rgb(124, 58, 237),               // #7C3AED
            up_fill: Color32::from_rgba_unmultiplied(124, 58, 237, 18),
            ok: Color32::from_rgb(13, 148, 136),
            warn: Color32::from_rgb(138, 82, 0),               // 高对比深琥珀文字
            warn_accent: Color32::from_rgb(217, 119, 6),       // 图标/指示点琥珀
            warn_bg: Color32::from_rgb(252, 247, 236),         // #FCF7EC 100% 不透明暖杏底
            warn_border: Color32::from_rgb(235, 217, 178),     // #EBD9B2
            danger: Color32::from_rgb(225, 29, 72),
            danger_bg: Color32::from_rgb(254, 242, 244),       // 不透明浅红底
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}

/// 将 Geist 极简视觉系统应用至 egui 上下文。
pub fn apply_theme(ctx: &egui::Context, dark: bool) -> Palette {
    let p = Palette::for_mode(dark);
    let mut style = Style::default();
    let mut visuals = if dark { Visuals::dark() } else { Visuals::light() };

    visuals.panel_fill = p.bg_canvas;
    visuals.window_fill = p.bg_card;
    visuals.extreme_bg_color = p.bg_canvas;
    visuals.faint_bg_color = p.bg_table_header;
    visuals.code_bg_color = p.bg_elevated;
    visuals.override_text_color = Some(p.text_primary);
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.window_stroke = Stroke::new(1.0, p.border);
    visuals.window_corner_radius = CornerRadius::same(8);

    visuals.widgets.noninteractive.bg_fill = p.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = p.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = p.bg_card;
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = p.bg_hover;
    visuals.widgets.hovered.weak_bg_fill = p.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = p.bg_selected;
    visuals.widgets.active.weak_bg_fill = p.bg_selected;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(9.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.indent = 16.0;

    let (pref, theme) = if dark {
        (egui::ThemePreference::Dark, egui::Theme::Dark)
    } else {
        (egui::ThemePreference::Light, egui::Theme::Light)
    };
    ctx.set_theme(pref);
    ctx.set_style_of(theme, style);
    p
}

/// 现代分段胶囊容器（用于弹窗内的枚举切换）。
pub fn segmented_frame(p: &Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.bg_segment_track)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(2))
}

/// 分段胶囊中的单个选项按钮。
pub fn segmented_item(ui: &mut egui::Ui, selected: bool, label: &str, p: &Palette) -> bool {
    let btn = if selected {
        egui::Button::new(
            egui::RichText::new(label)
                .size(12.0)
                .color(p.text_primary)
                .strong(),
        )
        .fill(p.bg_segment_active)
        .stroke(Stroke::new(0.8, p.border_subtle))
        .corner_radius(CornerRadius::same(4))
        .min_size(Vec2::new(0.0, 22.0))
    } else {
        egui::Button::new(egui::RichText::new(label).size(12.0).color(p.text_secondary))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(0.0, 22.0))
    };
    ui.add(btn).clicked()
}

/// Geist 标志性底划线导航页签（无塑料底槽，选中时底部绘 2px 高对比墨黑/亮白下划线）。
pub fn geist_tab_button(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    height: f32,
    p: &Palette,
) -> bool {
    let font = FontId::proportional(12.5);
    let color = if selected {
        p.text_primary
    } else {
        p.text_secondary
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let w = galley.size().x + 14.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fg = if selected || resp.hovered() {
        p.text_primary
    } else {
        p.text_secondary
    };
    let galley_draw = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(12.5), fg);
    let text_pos = Pos2::new(
        rect.center().x - galley_draw.size().x * 0.5,
        rect.center().y - galley_draw.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley_draw, fg);

    if selected {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 4.0, rect.bottom() - 2.0),
            Pos2::new(rect.right() - 4.0, rect.bottom()),
        );
        ui.painter().rect_filled(bar, 1.0, p.text_primary);
    }
    resp.clicked()
}

/// Geist 极简纯文字筛选标签（用于筛选栏，无冗余框线）。
pub fn geist_filter_tab(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    count_hint: Option<usize>,
    p: &Palette,
) -> bool {
    let full = match count_hint {
        Some(n) => format!("{label} {n}"),
        None => label.to_string(),
    };
    let font = FontId::proportional(12.0);
    let measure = ui.painter().layout_no_wrap(full, font.clone(), p.text_primary);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(measure.size().x + 12.0, 24.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if selected {
        ui.painter().rect_filled(rect, 5.0, p.bg_elevated);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bg_hover);
    }

    let lbl_col = if selected || resp.hovered() {
        p.text_primary
    } else {
        p.text_secondary
    };
    let lbl_galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), lbl_col);
    let x_start = rect.left() + 6.0;
    let ty = rect.center().y - lbl_galley.size().y * 0.5;
    let lbl_w = lbl_galley.size().x;
    ui.painter().galley(Pos2::new(x_start, ty), lbl_galley, lbl_col);

    if let Some(n) = count_hint {
        let cnt_galley = ui.painter().layout_no_wrap(
            n.to_string(),
            FontId::monospace(10.5),
            p.text_muted,
        );
        let cy = rect.center().y - cnt_galley.size().y * 0.5;
        ui.painter()
            .galley(Pos2::new(x_start + lbl_w + 4.0, cy), cnt_galley, p.text_muted);
    }
    resp.clicked()
}

/// Geist 高对比单色主行动按钮（浅色纯黑底白字 / 深色亮白底黑字）。
pub fn geist_primary_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    p: &Palette,
) -> egui::Response {
    let btn = egui::Button::new(
        egui::RichText::new(label)
            .size(12.0)
            .color(p.primary_btn_fg)
            .strong(),
    )
    .fill(p.primary_btn_bg)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(6))
    .min_size(min_size);
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 现代胶囊切换开关（克制中性配色，开启用高对比主色）。
pub fn toggle_pill(ui: &mut egui::Ui, value: &mut bool, label: &str, p: &Palette) -> bool {
    let text_color = if *value { p.text_primary } else { p.text_secondary };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 14.0), Sense::click());
    let lbl_resp = ui.add(
        egui::Label::new(egui::RichText::new(label).size(11.5).color(text_color))
            .sense(Sense::click()),
    );
    if resp.hovered() || lbl_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let toggled = resp.clicked() || lbl_resp.clicked();
    if toggled {
        *value = !*value;
    }

    let track_col = if *value { p.primary_btn_bg } else { p.border };
    let knob_col = if *value { p.primary_btn_fg } else { Color32::WHITE };
    ui.painter().rect_filled(rect, 7.0, track_col);
    let knob_x = if *value {
        rect.right() - 7.0
    } else {
        rect.left() + 7.0
    };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, rect.center().y), 4.8, knob_col);
    toggled
}

/// 仅绘制现代胶囊开关本体（用于设置页和规则弹窗）。
pub fn toggle_switch(ui: &mut egui::Ui, value: &mut bool, active_color: Color32, p: &Palette) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(32.0, 18.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *value = !*value;
    }
    let track_col = if *value { active_color } else { p.border };
    ui.painter().rect_filled(rect, 9.0, track_col);
    let knob_x = if *value {
        rect.right() - 9.0
    } else {
        rect.left() + 9.0
    };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, rect.center().y), 6.4, Color32::WHITE);
    resp.clicked()
}

/// 绘制极简矢量盾牌警示图标（用于只读降级提示条）。
pub fn paint_shield_alert_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.35, color);
    let pts = [
        center + Vec2::new(0.0, -6.2),
        center + Vec2::new(5.2, -4.0),
        center + Vec2::new(4.8, 1.4),
        center + Vec2::new(0.0, 6.2),
        center + Vec2::new(-4.8, 1.4),
        center + Vec2::new(-5.2, -4.0),
        center + Vec2::new(0.0, -6.2),
    ];
    painter.add(egui::Shape::line(pts.to_vec(), stroke));
    painter.line_segment(
        [center + Vec2::new(0.0, -2.5), center + Vec2::new(0.0, 1.0)],
        Stroke::new(1.4, color),
    );
    painter.circle_filled(center + Vec2::new(0.0, 3.2), 0.9, color);
}

/// 绘制精致矢量图钉图标（用于进程置顶固定按钮）。
pub fn paint_pin_icon(painter: &egui::Painter, center: Pos2, pinned: bool, color: Color32) {
    if pinned {
        let head = [
            center + Vec2::new(-1.5, -5.0),
            center + Vec2::new(4.5, -1.5),
            center + Vec2::new(1.5, 1.8),
            center + Vec2::new(-2.2, -1.8),
        ];
        painter.add(egui::Shape::convex_polygon(
            head.to_vec(),
            color,
            Stroke::NONE,
        ));
        painter.line_segment(
            [center + Vec2::new(-0.5, 0.2), center + Vec2::new(-4.5, 4.5)],
            Stroke::new(1.5, color),
        );
    } else {
        let stroke = Stroke::new(1.2, color);
        painter.line_segment(
            [center + Vec2::new(-0.8, -4.6), center + Vec2::new(4.2, 0.4)],
            stroke,
        );
        painter.line_segment(
            [center + Vec2::new(-2.8, -1.6), center + Vec2::new(1.4, 2.6)],
            stroke,
        );
        painter.line_segment(
            [center + Vec2::new(-0.2, -3.8), center + Vec2::new(-1.9, -0.7)],
            stroke,
        );
        painter.line_segment(
            [center + Vec2::new(3.4, -0.2), center + Vec2::new(0.4, 1.6)],
            stroke,
        );
        painter.line_segment(
            [center + Vec2::new(-0.8, 0.6), center + Vec2::new(-4.4, 4.2)],
            stroke,
        );
    }
}

/// 绘制矢量放大镜图标。
pub fn paint_search_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let c = center + Vec2::new(-1.5, -1.5);
    painter.circle_stroke(c, 4.0, Stroke::new(1.25, color));
    painter.line_segment(
        [c + Vec2::new(2.9, 2.9), c + Vec2::new(6.0, 6.0)],
        Stroke::new(1.35, color),
    );
}

/// 绘制矢量暂停图标。
pub fn paint_pause_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let r1 = Rect::from_center_size(center + Vec2::new(-2.3, 0.0), Vec2::new(1.8, 8.2));
    let r2 = Rect::from_center_size(center + Vec2::new(2.3, 0.0), Vec2::new(1.8, 8.2));
    painter.rect_filled(r1, 0.8, color);
    painter.rect_filled(r2, 0.8, color);
}

/// 绘制矢量播放图标。
pub fn paint_play_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let pts = vec![
        center + Vec2::new(-2.8, -4.2),
        center + Vec2::new(3.8, 0.0),
        center + Vec2::new(-2.8, 4.2),
    ];
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// 绘制矢量重置圆弧箭头图标。
pub fn paint_reset_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let r = 4.2;
    let stroke = Stroke::new(1.25, color);
    let segments = 12;
    let start_deg: f32 = -45.0;
    let sweep_deg: f32 = 285.0;
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let a = (start_deg + sweep_deg * (i as f32 / segments as f32)).to_radians();
        pts.push(center + Vec2::new(a.cos() * r, a.sin() * r));
    }
    painter.add(egui::Shape::line(pts, stroke));
    let tip = center + Vec2::new(3.0, -3.0);
    painter.line_segment([tip, tip + Vec2::new(-3.0, -0.3)], stroke);
    painter.line_segment([tip, tip + Vec2::new(0.2, 3.0)], stroke);
}

/// 绘制矢量设置齿轮图标。
pub fn paint_gear_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.25, color);
    painter.circle_stroke(center, 2.2, stroke);
    for i in 0..6 {
        let a = (i as f32 * 60.0).to_radians();
        let p0 = center + Vec2::new(a.cos() * 3.6, a.sin() * 3.6);
        let p1 = center + Vec2::new(a.cos() * 5.4, a.sin() * 5.4);
        painter.line_segment([p0, p1], Stroke::new(1.5, color));
    }
}

/// 绘制矢量禁止图标。
pub fn paint_ban_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    let r = 4.8;
    let stroke = Stroke::new(1.4, color);
    painter.circle_stroke(center, r, stroke);
    let d = r * 0.68;
    painter.line_segment(
        [center + Vec2::new(-d, -d), center + Vec2::new(d, d)],
        stroke,
    );
}

/// 顶栏统一风格的极简矢量图标 + 文字按钮。
pub fn header_icon_button(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    bg: Color32,
    border: Stroke,
    paint_icon: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> egui::Response {
    let font = FontId::proportional(11.8);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let w = 13.0 + 5.0 + galley.size().x + 14.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fill = if bg != Color32::TRANSPARENT {
        bg
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(128, 136, 150, 22)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 5.0, fill);
    }
    if border != Stroke::NONE {
        ui.painter()
            .rect_stroke(rect, 5.0, border, egui::StrokeKind::Inside);
    }
    let icon_center = Pos2::new(rect.left() + 12.0, rect.center().y);
    paint_icon(ui.painter(), icon_center, fg);
    let text_pos = Pos2::new(rect.left() + 22.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, fg);
    resp
}

/// 绘制克制的 5.5px 语义小圆点 + 文字（替代满屏彩色边框药丸），返回文本响应以便挂载悬浮完整提示。
pub fn status_dot_label(
    ui: &mut egui::Ui,
    dot: Color32,
    text: &str,
    text_color: Color32,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 2.8, dot);
        ui.add(
            egui::Label::new(egui::RichText::new(text).size(11.5).color(text_color)).truncate(),
        )
    })
    .inner
}

/// 绘制 1px 极细竖分隔线。
pub fn v_divider(ui: &mut egui::Ui, height: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    ui.painter().rect_filled(
        Rect::from_center_size(rect.center(), Vec2::new(1.0, height)),
        0.0,
        color,
    );
}
