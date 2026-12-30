//! 通用响应式可拖拽列宽布局引擎（实时监控页与历史分析页共享）。
//!
//! 特性：
//! - 优先保证列的最小宽度，空间不足时等比压缩；
//! - 表头列间自带柔和 1px 暗示线与 8px 拖拽热区，支持左右自由拖动调节相邻两列宽；
//! - 双击任意列分割线一键恢复默认黄金比例，拖拽结束后由调用方持久化保存。

use eframe::egui::{self, Align, Color32, CursorIcon, Layout, Pos2, Rect, Sense, Stroke, Vec2};

use crate::i18n::tr;
use crate::ui::theme::Palette;

/// 权重仅分配最小宽度之外的空间，恰好拖到最小宽度的列权重为零。
pub fn valid_weights<const N: usize>(weights: &[f32; N]) -> bool {
    let sum: f32 = weights.iter().sum();
    sum.is_finite() && sum > 0.0 && weights.iter().all(|w| *w >= 0.0)
}

/// 根据列权重与最小宽度，将 `row_rect` 划分为 `N` 个互不重叠的 `(x_left, x_right)` 区间。
pub fn compute_column_spans<const N: usize>(
    row_rect: Rect,
    weights: &[f32; N],
    min_widths: &[f32; N],
    pad_x: f32,
    gap: f32,
) -> [(f32, f32); N] {
    let pad_x = pad_x.min(row_rect.width() * 0.5);
    let left = row_rect.left() + pad_x;
    let inner = row_rect.width() - pad_x * 2.0;
    let gap = gap.min(inner / N.max(1) as f32);
    let usable = inner - gap * N.saturating_sub(1) as f32;

    let min_sum: f32 = min_widths.iter().sum();
    let mut widths = [0.0f32; N];

    if usable <= min_sum {
        // 极端窄窗时按最小宽度等比缩放，确保仍保持严格不重叠
        let scale = usable / min_sum.max(1.0);
        for i in 0..N {
            widths[i] = min_widths[i] * scale;
        }
    } else {
        let extra = usable - min_sum;
        let weights = if valid_weights(weights) {
            *weights
        } else {
            [1.0; N]
        };
        let w_sum: f32 = weights.iter().sum();
        for i in 0..N {
            widths[i] = min_widths[i] + extra * (weights[i] / w_sum);
        }
    }

    let mut spans = [(0.0f32, 0.0f32); N];
    let mut x = left;
    for i in 0..N {
        spans[i] = (x, x + widths[i]);
        x += widths[i] + gap;
    }
    spans
}

/// 将单列区间映射为与 `row` 等高的 `Rect`。
pub fn span_rect(row: Rect, span: (f32, f32)) -> Rect {
    Rect::from_min_max(
        Pos2::new(span.0, row.top()),
        Pos2::new(span.1, row.bottom()),
    )
}

/// 在表头相邻列分界处绘制可拖拽调宽手柄。
/// 返回 `(changed_now, drag_finished_or_reset)`：
/// - `changed_now` 表示当前帧列宽已变动；
/// - `persist_now` 表示松手或双击重置，应落盘保存。
#[allow(clippy::too_many_arguments)]
pub fn draw_column_resizers<const N: usize>(
    ui: &mut egui::Ui,
    hdr_rect: Rect,
    spans: &[(f32, f32); N],
    weights: &mut [f32; N],
    default_weights: &[f32; N],
    min_widths: &[f32; N],
    id_salt: &str,
    p: &Palette,
) -> (bool, bool) {
    let mut changed = false;
    let mut persist = false;

    for i in 0..N.saturating_sub(1) {
        let mid_x = (spans[i].1 + spans[i + 1].0) * 0.5;
        let handle = Rect::from_center_size(
            Pos2::new(mid_x, hdr_rect.center().y),
            Vec2::new(8.0, hdr_rect.height()),
        );
        let resp = ui.interact(
            handle,
            ui.id().with((id_salt, "col_resize", i)),
            Sense::click_and_drag(),
        );

        let active = resp.hovered() || resp.dragged();
        if active {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            let line_top = Pos2::new(mid_x, hdr_rect.top() + 5.0);
            let line_bot = Pos2::new(mid_x, hdr_rect.bottom() - 5.0);
            ui.painter()
                .line_segment([line_top, line_bot], Stroke::new(1.8, p.accent));
        } else {
            // 平时极淡 1px 短竖线，优雅提示此处可拖动调宽
            let line_top = Pos2::new(mid_x, hdr_rect.center().y - 6.0);
            let line_bot = Pos2::new(mid_x, hdr_rect.center().y + 6.0);
            ui.painter()
                .line_segment([line_top, line_bot], Stroke::new(1.0, p.border_subtle));
        }

        if resp.double_clicked() {
            *weights = *default_weights;
            changed = true;
            persist = true;
        } else if resp.dragged() {
            let dx = resp.drag_delta().x;
            if dx.abs() > 0.01 && apply_resize_delta(spans, weights, min_widths, i, dx) {
                changed = true;
            }
        }
        if resp.drag_stopped() {
            persist = true;
        }

        resp.on_hover_text(tr!(TooltipColResize));
    }

    (changed, persist)
}

/// 根据鼠标水平拖拽位移 `dx` 调整第 `idx` 与 `idx + 1` 两列的权重，保持其余列稳定且不低于最小宽度。
pub fn apply_resize_delta<const N: usize>(
    spans: &[(f32, f32); N],
    weights: &mut [f32; N],
    min_widths: &[f32; N],
    idx: usize,
    dx: f32,
) -> bool {
    if idx >= N.saturating_sub(1) || !dx.is_finite() {
        return false;
    }
    let mut cur_widths = [0.0f32; N];
    let mut total_extra = 0.0f32;
    for i in 0..N {
        cur_widths[i] = (spans[i].1 - spans[i].0).max(min_widths[i]);
        total_extra += (cur_widths[i] - min_widths[i]).max(0.0);
    }
    if total_extra < 8.0 {
        return false;
    }

    let left_cur = cur_widths[idx];
    let right_cur = cur_widths[idx + 1];
    let min_dx = min_widths[idx] - left_cur;
    let max_dx = right_cur - min_widths[idx + 1];
    let clamped = dx.clamp(min_dx, max_dx);
    if clamped.abs() < 0.01 {
        return false;
    }

    cur_widths[idx] = left_cur + clamped;
    cur_widths[idx + 1] = right_cur - clamped;

    // 将更新后的超额像素直接归一化回相对权重，使所有列保持拖拽后的精确比例
    for i in 0..N {
        weights[i] = (cur_widths[i] - min_widths[i]).max(0.0) / total_extra;
    }
    true
}

pub(super) const HAIRLINE_HEIGHT: f32 = 1.0;

pub(super) fn full_hairline(ui: &mut egui::Ui, color: Color32) {
    let (sep, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), HAIRLINE_HEIGHT),
        Sense::hover(),
    );
    ui.painter().rect_filled(sep, 0.0, color);
}

pub(super) fn paint_cell_left(
    ui: &mut egui::Ui,
    rect: Rect,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

pub(super) fn paint_cell_right(
    ui: &mut egui::Ui,
    rect: Rect,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

#[derive(Clone, Copy)]
pub(super) enum ChevronDir {
    Right,
    Down,
    Up,
}

pub(super) fn draw_chevron(painter: &egui::Painter, center: Pos2, dir: ChevronDir, color: Color32) {
    let stroke = Stroke::new(1.35, color);
    let pts = match dir {
        ChevronDir::Right => [
            Pos2::new(center.x - 2.2, center.y - 3.6),
            Pos2::new(center.x + 2.2, center.y),
            Pos2::new(center.x - 2.2, center.y + 3.6),
        ],
        ChevronDir::Down => [
            Pos2::new(center.x - 3.6, center.y - 1.8),
            Pos2::new(center.x, center.y + 2.2),
            Pos2::new(center.x + 3.6, center.y - 1.8),
        ],
        ChevronDir::Up => [
            Pos2::new(center.x - 3.6, center.y + 2.0),
            Pos2::new(center.x, center.y - 2.0),
            Pos2::new(center.x + 3.6, center.y + 2.0),
        ],
    };
    painter.line_segment([pts[0], pts[1]], stroke);
    painter.line_segment([pts[1], pts[2]], stroke);
}

pub(super) fn sortable_header(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    right_aligned: bool,
    active: bool,
    desc: bool,
    p: &Palette,
) -> bool {
    let font = egui::FontId::proportional(11.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let text_w = galley.size().x;
    let arrow_w = if active { 13.0 } else { 0.0 };
    let pad_x = 4.0;
    let pad_y = 4.0;
    let hit_w = (text_w + arrow_w + pad_x * 2.0).min(rect.width());

    let hit_rect = if right_aligned {
        Rect::from_min_max(
            Pos2::new((rect.right() - hit_w).max(rect.left()), rect.top() + pad_y),
            Pos2::new(rect.right(), rect.bottom() - pad_y),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + pad_y),
            Pos2::new(
                (rect.left() + hit_w).min(rect.right()),
                rect.bottom() - pad_y,
            ),
        )
    };

    let resp = ui.interact(hit_rect, ui.id().with(("hdr_sort", label)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let text_col = if active || resp.hovered() {
        p.text_primary
    } else {
        p.text_muted
    };

    let text_x = if right_aligned {
        (hit_rect.right() - pad_x - arrow_w - text_w).max(hit_rect.left() + 2.0)
    } else {
        hit_rect.left() + pad_x
    };
    let text_y = hit_rect.center().y - galley.size().y * 0.5;
    let painter = ui.painter_at(rect);
    painter.galley(Pos2::new(text_x, text_y), galley, text_col);
    if active {
        let x = if right_aligned {
            hit_rect.right() - pad_x - 4.0
        } else {
            text_x + text_w + 7.0
        };
        if x + 5.0 <= hit_rect.right() {
            let direction = if desc {
                ChevronDir::Down
            } else {
                ChevronDir::Up
            };
            draw_chevron(
                &painter,
                Pos2::new(x, hit_rect.center().y),
                direction,
                p.text_primary,
            );
        }
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_to_minimum_survives_reload_without_shifting_other_columns() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 40.0));
        let mins = [160.0, 90.0, 70.0];
        let mut weights = [0.4, 0.4, 0.2];
        let before = compute_column_spans(rect, &weights, &mins, 16.0, 14.0);
        assert!(apply_resize_delta(&before, &mut weights, &mins, 0, -2000.0));
        assert_eq!(weights[0], 0.0);
        assert!(valid_weights(&weights));
        let after = compute_column_spans(rect, &weights, &mins, 16.0, 14.0);
        assert_eq!(after[0].1 - after[0].0, mins[0]);
        assert!((after[2].0 - before[2].0).abs() < 0.001);
        assert!(!apply_resize_delta(
            &after,
            &mut weights,
            &mins,
            usize::MAX,
            1.0
        ));
        assert!(!apply_resize_delta(
            &after,
            &mut weights,
            &mins,
            1,
            f32::NAN
        ));
    }

    #[test]
    fn narrow_windows_and_invalid_preferences_keep_columns_inside_the_row() {
        for weights in [
            [0.0; 3],
            [0.2, f32::NAN, 0.5],
            [-1.0, 1.0, 1.0],
            [f32::MAX; 3],
        ] {
            assert!(!valid_weights(&weights));
            for width in [20.0, 44.0, 130.0, 700.0] {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 44.0));
                let spans = compute_column_spans(rect, &weights, &[70.0; 3], 16.0, 14.0);
                assert!(
                    spans.iter().all(|(left, right)| *left >= 0.0
                        && left <= right
                        && *right <= width + 0.001)
                );
            }
        }
    }

    #[test]
    fn column_spans_never_overlap_and_preserve_order() {
        let weights = [0.24, 0.22, 0.11, 0.11, 0.10, 0.09, 0.13];
        let mins = [160.0, 90.0, 84.0, 82.0, 80.0, 74.0, 134.0];
        for w in [860.0f32, 960.0, 1180.0, 1600.0, 2560.0] {
            let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 44.0));
            let spans = compute_column_spans(r, &weights, &mins, 16.0, 14.0);
            for i in 0..7 {
                assert!(spans[i].1 > spans[i].0 + 20.0);
                if i > 0 {
                    assert!(spans[i - 1].1 + 10.0 <= spans[i].0);
                }
            }
        }
    }

    #[test]
    fn resize_delta_shifts_adjacent_columns_within_min_bounds() {
        let mut weights = [0.24, 0.22, 0.11, 0.11, 0.10, 0.09, 0.13];
        let mins = [160.0, 90.0, 84.0, 82.0, 80.0, 74.0, 134.0];
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 44.0));
        let before = compute_column_spans(r, &weights, &mins, 16.0, 14.0);
        let w0_before = before[0].1 - before[0].0;
        let w1_before = before[1].1 - before[1].0;

        assert!(apply_resize_delta(&before, &mut weights, &mins, 0, -40.0));
        let after = compute_column_spans(r, &weights, &mins, 16.0, 14.0);
        let w0_after = after[0].1 - after[0].0;
        let w1_after = after[1].1 - after[1].0;

        assert!((w0_after - (w0_before - 40.0)).abs() < 2.0);
        assert!((w1_after - (w1_before + 40.0)).abs() < 2.0);
    }
}
