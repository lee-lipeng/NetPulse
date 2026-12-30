//! Geist 瑞士极简数据可视化组件：
//! - 采用 Fritsch-Carlson 单调三次样条（Monotone Cubic Hermite）生成顺滑不穿底的流量曲线
//! - 支持：
//!   1. 实时监控顶部通透 Hero 脉搏波形（`draw_hero_pulse_chart`）
//!   2. 底部详情面板单程序微波形（`draw_mini_sparkline`）
//!   3. 历史分析页时间分布双色堆叠柱状图（`draw_history_bar_chart`）

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use crate::i18n::tr;
use crate::types::HistoryBucket;
use crate::ui::theme::Palette;
use crate::units::{format_bytes, format_rate};

/// 实时监控顶部 Hero 脉搏波形（无外框，极细参考线 + 柔和单调样条 + 实时末端脉冲点 + 悬浮读数）。
pub fn draw_hero_pulse_chart(
    ui: &mut egui::Ui,
    down_series: &[u64],
    up_series: &[u64],
    height: f32,
    p: &Palette,
) {
    let avail_w = ui.available_width().max(180.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::hover());
    let painter = ui.painter_at(rect);

    let plot_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 2.0, rect.top() + 14.0),
        Pos2::new(rect.right() - 6.0, rect.bottom() - 4.0),
    );
    if plot_rect.width() < 40.0 || plot_rect.height() < 18.0 {
        return;
    }

    // 两条极细 1px 瑞士水平参考线（顶线 + 中线）+ 底基线
    for frac in [0.0f32, 0.5, 1.0] {
        let y = plot_rect.top() + frac * plot_rect.height();
        let col = if frac == 1.0 {
            p.border
        } else {
            p.border_subtle
        };
        painter.line_segment(
            [
                Pos2::new(plot_rect.left(), y),
                Pos2::new(plot_rect.right(), y),
            ],
            Stroke::new(1.0, col),
        );
    }

    let peak = down_series
        .iter()
        .chain(up_series.iter())
        .copied()
        .max()
        .unwrap_or(0);

    if peak == 0 {
        painter.text(
            Pos2::new(plot_rect.right() - 4.0, plot_rect.center().y),
            Align2::RIGHT_CENTER,
            tr!(HeroIdleChart),
            FontId::proportional(11.0),
            p.text_muted,
        );
        return;
    }

    let y_max = nice_ceil(peak.max(32 * 1024));

    // 右上角极简峰值刻度标签（严格位于 plot_rect 上方 14px 安全区内，绝不裁切）
    painter.text(
        Pos2::new(plot_rect.right(), rect.top() + 1.0),
        Align2::RIGHT_TOP,
        format_rate(y_max),
        FontId::monospace(9.5),
        p.text_muted,
    );

    // 上传曲线（纤细清晰）+ 下载主曲线（平滑渐变面积 + 末端实时圆点）
    if up_series.iter().any(|&v| v > 0) {
        draw_smooth_area_curve(
            &painter,
            plot_rect,
            up_series,
            y_max,
            p.up,
            Color32::TRANSPARENT,
            1.25,
        );
    }
    let last_pt = draw_smooth_area_curve(
        &painter,
        plot_rect,
        down_series,
        y_max,
        p.down,
        p.down_fill,
        1.85,
    );
    if let Some(tip) = last_pt {
        painter.circle_filled(tip, 4.5, p.down_fill);
        painter.circle_filled(tip, 2.7, p.down);
    }

    // 悬停垂直准星 + 精确读数浮签
    if let Some(hover) = response.hover_pos() {
        let n = down_series.len().max(up_series.len());
        if plot_rect.contains(hover) && n >= 2 {
            let rel = ((hover.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
            let idx = (rel * (n - 1) as f32).round() as usize;
            let x = plot_rect.left() + (idx as f32 / (n - 1) as f32) * plot_rect.width();
            painter.line_segment(
                [
                    Pos2::new(x, plot_rect.top()),
                    Pos2::new(x, plot_rect.bottom()),
                ],
                Stroke::new(1.0, p.border),
            );
            let d = sample_tail_aligned(down_series, n, idx);
            let u = sample_tail_aligned(up_series, n, idx);
            let dy = value_to_y(plot_rect, d as f32, y_max as f32);
            painter.circle_filled(Pos2::new(x, dy), 3.0, p.down);

            let secs_ago = (n - 1).saturating_sub(idx);
            let tip = format!("-{secs_ago}s   ↓ {}   ↑ {}", format_rate(d), format_rate(u));
            draw_floating_tag(&painter, plot_rect, hover, &tip, p);
        }
    }
}

/// 底部详情面板单程序平滑实时波形。
pub fn draw_mini_sparkline(
    ui: &mut egui::Ui,
    down_series: &[u64],
    up_series: &[u64],
    height: f32,
    p: &Palette,
) {
    let avail_w = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(6), p.bg_canvas);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, p.border_subtle),
        egui::StrokeKind::Inside,
    );

    let plot_rect = rect.shrink2(Vec2::new(6.0, 5.0));
    let peak = down_series
        .iter()
        .chain(up_series.iter())
        .copied()
        .max()
        .unwrap_or(0);
    let y_max = nice_ceil(peak.max(16 * 1024));

    if peak > 0 {
        draw_smooth_area_curve(
            &painter,
            plot_rect,
            down_series,
            y_max,
            p.down,
            p.down_fill,
            1.5,
        );
        if up_series.iter().any(|&v| v > 0) {
            draw_smooth_area_curve(&painter, plot_rect, up_series, y_max, p.up, p.up_fill, 1.15);
        }
    } else {
        painter.line_segment(
            [
                Pos2::new(plot_rect.left(), plot_rect.bottom()),
                Pos2::new(plot_rect.right(), plot_rect.bottom()),
            ],
            Stroke::new(1.0, p.border_subtle),
        );
    }

    if let Some(hover) = response.hover_pos() {
        let n = down_series.len().max(up_series.len());
        if plot_rect.contains(hover) && n > 1 {
            let rel_x = ((hover.x - plot_rect.left()) / plot_rect.width()).clamp(0.0, 1.0);
            let idx = (rel_x * (n - 1) as f32).round() as usize;
            let d = sample_tail_aligned(down_series, n, idx);
            let u = sample_tail_aligned(up_series, n, idx);
            let tip = format!("↓ {}  ↑ {}", format_rate(d), format_rate(u));
            draw_floating_tag(&painter, plot_rect, hover, &tip, p);
        }
    }
}

/// 历史分析页面时间分布双色堆叠柱状图。
pub fn draw_history_bar_chart(
    ui: &mut egui::Ui,
    buckets: &[HistoryBucket],
    height: f32,
    p: &Palette,
) {
    let avail_w = ui.available_width().max(200.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(avail_w, height), Sense::hover());
    let painter = ui.painter_at(rect);

    if buckets.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr!(HistoryEmpty),
            FontId::proportional(13.0),
            p.text_muted,
        );
        return;
    }

    let plot_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top() + 10.0),
        Pos2::new(rect.right() - 72.0, rect.bottom() - 22.0),
    );
    if plot_rect.width() <= 16.0 || plot_rect.height() <= 20.0 {
        return;
    }

    let peak = buckets.iter().map(|b| b.total_bytes()).max().unwrap_or(0);
    let y_max = nice_ceil(peak.max(1024 * 1024));

    for step in 0..=2 {
        let frac = step as f32 / 2.0;
        let y = plot_rect.bottom() - frac * plot_rect.height();
        painter.line_segment(
            [
                Pos2::new(plot_rect.left(), y),
                Pos2::new(plot_rect.right(), y),
            ],
            Stroke::new(1.0, p.border_subtle),
        );
        let val = (y_max as f64 * frac as f64).round() as u64;
        painter.text(
            Pos2::new(plot_rect.right() + 6.0, y),
            Align2::LEFT_CENTER,
            format_bytes(val),
            FontId::monospace(10.5),
            p.text_muted,
        );
    }

    let count = buckets.len();
    let slot_w = plot_rect.width() / count as f32;
    let bar_w = (slot_w * 0.54).clamp(3.0, 20.0);
    let top_radius: u8 = if bar_w >= 8.0 { 3 } else { 2 };

    let hovered_idx = response.hover_pos().and_then(|pos| {
        if plot_rect.contains(pos) {
            let i = ((pos.x - plot_rect.left()) / slot_w).floor() as isize;
            if i >= 0 && (i as usize) < count {
                Some(i as usize)
            } else {
                None
            }
        } else {
            None
        }
    });

    for (idx, b) in buckets.iter().enumerate() {
        let cx = plot_rect.left() + (idx as f32 + 0.5) * slot_w;
        let is_hovered = hovered_idx == Some(idx);

        if is_hovered {
            let col_rect = Rect::from_min_max(
                Pos2::new(plot_rect.left() + idx as f32 * slot_w, plot_rect.top()),
                Pos2::new(
                    plot_rect.left() + (idx + 1) as f32 * slot_w,
                    plot_rect.bottom(),
                ),
            );
            painter.rect_filled(col_rect, CornerRadius::same(4), p.bg_hover);
        }

        let total = b.total_bytes();
        if total > 0 {
            let total_h =
                ((total as f64 / y_max as f64) * plot_rect.height() as f64).max(2.5) as f32;
            let bar_top = (plot_rect.bottom() - total_h).max(plot_rect.top());
            let down_ratio = b.down_bytes as f32 / total as f32;
            let down_h = if b.down_bytes > 0 {
                (total_h * down_ratio).max(if b.up_bytes > 0 { 1.5 } else { total_h })
            } else {
                0.0
            };
            let split_y = (plot_rect.bottom() - down_h).max(bar_top);

            if b.down_bytes > 0 {
                let down_rect = Rect::from_min_max(
                    Pos2::new(cx - bar_w * 0.5, split_y),
                    Pos2::new(cx + bar_w * 0.5, plot_rect.bottom()),
                );
                let cr = if b.up_bytes == 0 {
                    CornerRadius {
                        nw: top_radius,
                        ne: top_radius,
                        sw: 0,
                        se: 0,
                    }
                } else {
                    CornerRadius::ZERO
                };
                painter.rect_filled(down_rect, cr, p.down);
            }

            if b.up_bytes > 0 && split_y > bar_top {
                let up_rect = Rect::from_min_max(
                    Pos2::new(cx - bar_w * 0.5, bar_top),
                    Pos2::new(cx + bar_w * 0.5, split_y),
                );
                painter.rect_filled(
                    up_rect,
                    CornerRadius {
                        nw: top_radius,
                        ne: top_radius,
                        sw: 0,
                        se: 0,
                    },
                    p.up,
                );
            }
        }

        if !b.label.is_empty() {
            painter.text(
                Pos2::new(cx, plot_rect.bottom() + 11.0),
                Align2::CENTER_CENTER,
                &b.label,
                FontId::monospace(10.5),
                if is_hovered {
                    p.text_primary
                } else {
                    p.text_muted
                },
            );
        }
    }

    if let (Some(idx), Some(hover)) = (hovered_idx, response.hover_pos()) {
        let b = &buckets[idx];
        let tip = format!(
            "{}   {} {}   (↓ {}  ↑ {})",
            b.full_label,
            tr!(HistoryChartTotalLabel),
            format_bytes(b.total_bytes()),
            format_bytes(b.down_bytes),
            format_bytes(b.up_bytes),
        );
        draw_floating_tag(&painter, plot_rect, hover, &tip, p);
    }
}

/// 将采样序列通过轻度平滑 + Monotone Cubic Hermite 样条细分，绘制顺滑曲线与垂直渐变面积，返回最末端像素坐标。
fn draw_smooth_area_curve(
    painter: &egui::Painter,
    rect: Rect,
    series: &[u64],
    y_max: u64,
    line_color: Color32,
    fill_color: Color32,
    stroke_width: f32,
) -> Option<Pos2> {
    let n = series.len();
    if n < 2 {
        return None;
    }

    let denom = (n - 1) as f32;
    let y_max_f = y_max.max(1) as f32;

    // 常见 60 点实时序列走栈上数组零堆分配
    const STACK_CAP: usize = 128;
    let pts = if n <= STACK_CAP {
        let mut xs = [0.0f32; STACK_CAP];
        let mut ys = [0.0f32; STACK_CAP];
        for i in 0..n {
            let cur = series[i] as f32;
            let prev = if i > 0 { series[i - 1] as f32 } else { cur };
            let next = if i + 1 < n { series[i + 1] as f32 } else { cur };
            let v = if cur == 0.0 && prev == 0.0 && next == 0.0 {
                0.0
            } else {
                0.22 * prev + 0.56 * cur + 0.22 * next
            };
            xs[i] = rect.left() + (i as f32 / denom) * rect.width();
            ys[i] = value_to_y(rect, v, y_max_f);
        }
        monotone_cubic_points(&xs[..n], &ys[..n], rect.top(), rect.bottom(), 4)
    } else {
        let mut xs = Vec::with_capacity(n);
        let mut ys = Vec::with_capacity(n);
        for i in 0..n {
            let cur = series[i] as f32;
            let prev = if i > 0 { series[i - 1] as f32 } else { cur };
            let next = if i + 1 < n { series[i + 1] as f32 } else { cur };
            let v = if cur == 0.0 && prev == 0.0 && next == 0.0 {
                0.0
            } else {
                0.22 * prev + 0.56 * cur + 0.22 * next
            };
            xs.push(rect.left() + (i as f32 / denom) * rect.width());
            ys.push(value_to_y(rect, v, y_max_f));
        }
        monotone_cubic_points(&xs, &ys, rect.top(), rect.bottom(), 4)
    };
    if pts.len() < 2 {
        return None;
    }
    let last = *pts.last().unwrap();

    if fill_color != Color32::TRANSPARENT {
        let mut mesh = egui::Mesh::default();
        let bottom_y = rect.bottom();
        let segs = pts.len().saturating_sub(1);
        mesh.vertices.reserve(segs * 4);
        mesh.indices.reserve(segs * 6);
        for pair in pts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(a, fill_color);
            mesh.colored_vertex(b, fill_color);
            mesh.colored_vertex(Pos2::new(b.x, bottom_y), Color32::TRANSPARENT);
            mesh.colored_vertex(Pos2::new(a.x, bottom_y), Color32::TRANSPARENT);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
        painter.add(egui::Shape::mesh(mesh));
    }

    painter.add(egui::Shape::line(
        pts,
        Stroke::new(stroke_width, line_color),
    ));
    Some(last)
}

fn monotone_cubic_points(
    xs: &[f32],
    ys: &[f32],
    y_min: f32,
    y_max: f32,
    sub_steps: usize,
) -> Vec<Pos2> {
    let n = xs.len();
    if n < 2 {
        return Vec::new();
    }
    let mut d = vec![0.0f32; n - 1];
    for i in 0..n - 1 {
        let dx = (xs[i + 1] - xs[i]).max(1e-4);
        d[i] = (ys[i + 1] - ys[i]) / dx;
    }

    let mut m = vec![0.0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        if d[i - 1] * d[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            m[i] = 0.5 * (d[i - 1] + d[i]);
        }
    }

    for i in 0..n - 1 {
        if d[i].abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let s = a * a + b * b;
            if s > 9.0 {
                let tau = 3.0 / s.sqrt();
                m[i] = tau * a * d[i];
                m[i + 1] = tau * b * d[i];
            }
        }
    }

    let steps = sub_steps.max(1);
    let mut out = Vec::with_capacity((n - 1) * steps + 1);
    for i in 0..n - 1 {
        let x0 = xs[i];
        let x1 = xs[i + 1];
        let h = x1 - x0;
        let y0 = ys[i];
        let y1 = ys[i + 1];
        let m0 = m[i];
        let m1 = m[i + 1];
        for s in 0..steps {
            let t = s as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
            let h10 = t3 - 2.0 * t2 + t;
            let h01 = -2.0 * t3 + 3.0 * t2;
            let h11 = t3 - t2;
            let y = (h00 * y0 + h10 * h * m0 + h01 * y1 + h11 * h * m1).clamp(y_min, y_max);
            out.push(Pos2::new(x0 + h * t, y));
        }
    }
    out.push(Pos2::new(xs[n - 1], ys[n - 1].clamp(y_min, y_max)));
    out
}

fn sample_tail_aligned(series: &[u64], total: usize, idx: usize) -> u64 {
    let offset = total.saturating_sub(series.len());
    if idx < offset {
        0
    } else {
        series.get(idx - offset).copied().unwrap_or(0)
    }
}

fn value_to_y(rect: Rect, val: f32, y_max: f32) -> f32 {
    let frac = (val / y_max.max(1.0)).clamp(0.0, 1.0);
    rect.bottom() - frac * rect.height()
}

fn draw_floating_tag(painter: &egui::Painter, bounds: Rect, anchor: Pos2, text: &str, p: &Palette) {
    let galley = painter.layout_no_wrap(text.to_string(), FontId::monospace(11.0), p.text_primary);
    let pad = Vec2::new(8.0, 4.0);
    let box_size = galley.size() + pad * 2.0;
    let mut x = anchor.x + 12.0;
    if x + box_size.x > bounds.right() {
        x = (anchor.x - 12.0 - box_size.x).max(bounds.left() + 4.0);
    }
    let y = (bounds.top() + 4.0).min(bounds.bottom() - box_size.y - 4.0);
    let tag_rect = Rect::from_min_size(Pos2::new(x, y), box_size);
    painter.rect_filled(tag_rect, CornerRadius::same(6), p.bg_card);
    painter.rect_stroke(
        tag_rect,
        CornerRadius::same(6),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    painter.galley(tag_rect.min + pad, galley, p.text_primary);
}

fn nice_ceil(v: u64) -> u64 {
    if v == 0 {
        return 1024;
    }
    let mut base = 1024u64;
    while base.saturating_mul(1024) < v {
        base = base.saturating_mul(1024);
    }
    for mult in [1u64, 2, 4, 5, 8, 10, 20, 50, 100, 200, 500, 1024] {
        let cand = base.saturating_mul(mult);
        if cand >= v {
            return cand;
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotone_cubic_never_overshoots_bounds() {
        let xs = [0.0, 10.0, 20.0, 30.0, 40.0];
        let ys = [100.0, 100.0, 20.0, 100.0, 100.0];
        let pts = monotone_cubic_points(&xs, &ys, 0.0, 100.0, 4);
        assert_eq!(pts.len(), 17);
        for pt in pts {
            assert!(pt.y >= 19.99 && pt.y <= 100.01, "overshoot at y={}", pt.y);
        }
    }
}
