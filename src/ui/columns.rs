//! 通用响应式可拖拽列宽布局引擎（实时监控页与历史分析页共享）。
//!
//! 特性：
//! - 严格保证所有列满足最小像素宽度且任意两列永不交叠；
//! - 表头列间自带柔和 1px 暗示线与 8px 拖拽热区，支持左右自由拖动调节相邻两列宽；
//! - 双击任意列分割线一键恢复默认黄金比例，拖拽结束后由调用方持久化保存。

use eframe::egui::{self, CursorIcon, Pos2, Rect, Sense, Stroke, Vec2};

use crate::i18n::tr;
use crate::ui::theme::Palette;

/// 根据列权重与最小宽度，将 `row_rect` 划分为 `N` 个互不重叠的 `(x_left, x_right)` 区间。
pub fn compute_column_spans<const N: usize>(
    row_rect: Rect,
    weights: &[f32; N],
    min_widths: &[f32; N],
    pad_x: f32,
    gap: f32,
) -> [(f32, f32); N] {
    let left = row_rect.left() + pad_x;
    let total_gaps = gap * (N.saturating_sub(1) as f32);
    let usable = (row_rect.width() - pad_x * 2.0 - total_gaps).max(200.0);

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
        let w_sum: f32 = weights.iter().map(|w| w.max(0.01)).sum();
        for i in 0..N {
            widths[i] = min_widths[i] + extra * (weights[i].max(0.01) / w_sum);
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
    Rect::from_min_max(Pos2::new(span.0, row.top()), Pos2::new(span.1, row.bottom()))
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
    if idx + 1 >= N {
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
    let mut new_extra_sum = 0.0f32;
    for i in 0..N {
        let e = (cur_widths[i] - min_widths[i]).max(0.0);
        weights[i] = e.max(0.01);
        new_extra_sum += weights[i];
    }
    if new_extra_sum > 0.0 {
        for w in weights.iter_mut() {
            *w /= new_extra_sum;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
