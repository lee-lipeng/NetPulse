//! 无边框现代窗口底座：
//! - 通过 Win11 DWM API 为无边框窗口启用原生圆角与阴影（Win10 下静默降级无副作用）。
//! - 提供四边 + 四角 6px 隐形缩放热区，恢复与原生窗口一致的自由缩放体验。
//! - 绘制融合式最小化 / 最大化 / 关闭窗口控制按钮。

use eframe::egui::{self, Color32, CursorIcon, Pos2, Rect, ResizeDirection, Sense, Stroke, Vec2};

/// 为当前进程的 NetPulse 窗口启用 Windows 11 原生圆角阴影（仅执行一次）。
#[cfg(windows)]
pub fn apply_win11_rounded_corners_once(applied: &mut bool) {
    if *applied {
        return;
    }
    use std::ffi::c_void;
    use windows::Win32::Graphics::Dwm::{
        DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
    use windows::core::w;

    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("NetPulse"))
            && !hwnd.is_invalid()
        {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id() {
                let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &pref as *const _ as *const c_void,
                    std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
                );
                *applied = true;
            }
        }
    }
}

#[cfg(not(windows))]
pub fn apply_win11_rounded_corners_once(applied: &mut bool) {
    *applied = true;
}

/// 处理无边框窗口四周 6px 拖拽缩放热区（最大化时自动禁用）。
pub fn handle_window_resize_edges(ctx: &egui::Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        return;
    }

    let rect = ctx.content_rect();
    let edge = 6.0;
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };

    let on_left = pos.x <= rect.left() + edge;
    let on_right = pos.x >= rect.right() - edge;
    let on_top = pos.y <= rect.top() + edge;
    let on_bottom = pos.y >= rect.bottom() - edge;

    let dir = match (on_left, on_right, on_top, on_bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    };

    if let Some(direction) = dir {
        let cursor = match direction {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

/// 在顶栏最右侧绘制融合式原生风格窗口按钮（最小化 / 最大化 / 关闭）。
/// 按钮按从右到左的顺序调用（适合置于 `right_to_left` 布局中）。
pub fn draw_window_controls_rtl(
    ui: &mut egui::Ui,
    fg: Color32,
    hover_bg: Color32,
) -> WindowControlAction {
    let mut action = WindowControlAction::None;
    let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));

    // 关闭（最右）
    if draw_win_btn(
        ui,
        hover_bg,
        Some(Color32::from_rgb(232, 17, 35)),
        fg,
        |p, c, col| {
            let r = 4.2;
            p.line_segment(
                [c + Vec2::new(-r, -r), c + Vec2::new(r, r)],
                Stroke::new(1.2, col),
            );
            p.line_segment(
                [c + Vec2::new(r, -r), c + Vec2::new(-r, r)],
                Stroke::new(1.2, col),
            );
        },
    ) {
        action = WindowControlAction::Close;
    }

    // 最大化 / 还原
    if draw_win_btn(ui, hover_bg, None, fg, |p, c, col| {
        if maximized {
            let r1 = Rect::from_center_size(c + Vec2::new(-1.2, 1.2), Vec2::splat(7.2));
            p.rect_stroke(r1, 1.0, Stroke::new(1.15, col), egui::StrokeKind::Inside);
            p.line_segment(
                [
                    Pos2::new(r1.left() + 2.0, r1.top() - 2.2),
                    Pos2::new(r1.right() + 2.2, r1.top() - 2.2),
                ],
                Stroke::new(1.1, col),
            );
            p.line_segment(
                [
                    Pos2::new(r1.right() + 2.2, r1.top() - 2.2),
                    Pos2::new(r1.right() + 2.2, r1.bottom() - 2.0),
                ],
                Stroke::new(1.1, col),
            );
        } else {
            let r = Rect::from_center_size(c, Vec2::splat(8.5));
            p.rect_stroke(r, 1.5, Stroke::new(1.15, col), egui::StrokeKind::Inside);
        }
    }) {
        action = WindowControlAction::ToggleMaximize;
    }

    // 最小化
    if draw_win_btn(ui, hover_bg, None, fg, |p, c, col| {
        p.line_segment(
            [c + Vec2::new(-4.5, 0.5), c + Vec2::new(4.5, 0.5)],
            Stroke::new(1.2, col),
        );
    }) {
        action = WindowControlAction::Minimize;
    }

    action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowControlAction {
    None,
    Minimize,
    ToggleMaximize,
    Close,
}

fn draw_win_btn(
    ui: &mut egui::Ui,
    hover_bg: Color32,
    danger_hover: Option<Color32>,
    fg: Color32,
    paint_glyph: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(34.0, 28.0), Sense::click());
    let hovered = resp.hovered();
    let (bg, col) = if hovered {
        if let Some(danger) = danger_hover {
            (danger, Color32::WHITE)
        } else {
            (hover_bg, fg)
        }
    } else {
        (Color32::TRANSPARENT, fg)
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 5.0, bg);
    }
    paint_glyph(ui.painter(), rect.center(), col);
    resp.clicked()
}
