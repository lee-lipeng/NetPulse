//! 历史排行表只负责列布局、排序交互和可见行渲染。分组和统计由 ranking 处理。
use eframe::egui::{self, Align, Layout, Pos2, Rect, RichText, Sense, Vec2};

use super::{DEFAULT_HISTORY_COL_WEIGHTS, HistoryAction, HistorySort, HistoryViewState};
use crate::backend::sockets::{UNKNOWN_EXE, is_controllable};
use crate::i18n::tr;
use crate::ui::assets::AppAssets;
use crate::ui::columns::{
    compute_column_spans, draw_column_resizers, full_hairline, paint_cell_left, paint_cell_right,
    sortable_header, span_rect,
};
use crate::ui::theme::{Palette, toggle_pill};
use crate::units::format_bytes;

const HISTORY_COL_MINS: [f32; 7] = [34.0, 160.0, 84.0, 82.0, 82.0, 130.0, 60.0];
#[derive(Clone, Copy)]
struct HistoryColLayout {
    spans: [(f32, f32); 7],
}

impl HistoryColLayout {
    fn compute(row_rect: Rect, weights: &[f32; 7]) -> Self {
        let compact = row_rect.width() < 960.0;
        let gap = if compact { 12.0 } else { 16.0 };
        Self {
            spans: compute_column_spans(row_rect, weights, &HISTORY_COL_MINS, 20.0, gap),
        }
    }

    fn rect(&self, row: Rect, col_idx: usize) -> Rect {
        span_rect(row, self.spans[col_idx])
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut HistoryViewState,
    history_gen: u64,
    icons: &mut AppAssets,
    p: &Palette,
) -> Option<HistoryAction> {
    let mut action = header(ui, state, p);
    let total_f = state.report.total_bytes().max(1) as f64;
    state.refresh_rank(history_gen);
    let ranked = &state
        .rank_cache
        .as_ref()
        .expect("history rank cache populated")
        .ranked;

    if ranked.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(tr!(HistoryEmpty)).color(p.text_muted));
        });
        return action;
    }

    let popup_open = egui::Popup::is_any_open(ui.ctx());
    let scroll_h = ui.available_height().max(0.0);
    let col_weights = state.col_weights;
    // 等高虚拟滚动（每行 42px + 1px 底线 = 43px），仅渲染视口内可见行并按需加载对应图标
    egui::ScrollArea::vertical()
        .id_salt("geist_history_rank_list")
        .scroll_source(if popup_open {
            egui::scroll_area::ScrollSource::NONE
        } else {
            Default::default()
        })
        .min_scrolled_height(0.0)
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .show_rows(ui, 43.0, ranked.len(), |ui, row_range| {
            ui.spacing_mut().item_spacing.y = 0.0;

            for idx in row_range {
                let item = &ranked[idx];
                let (row_rect, row_sense) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
                let hovered =
                    !popup_open && (row_sense.hovered() || ui.rect_contains_pointer(row_rect));
                if hovered {
                    ui.painter().rect_filled(row_rect, 0.0, p.bg_hover);
                }

                let c = HistoryColLayout::compute(row_rect, &col_weights);
                let share = (item.total_bytes() as f64 / total_f) as f32;

                // Col 0: 极简序号（前三名加粗墨色，去掉冗余彩色方块）
                paint_cell_left(ui, c.rect(row_rect, 0), |ui| {
                    let rank_txt = RichText::new(format!("{}", idx + 1))
                        .monospace()
                        .size(11.5)
                        .color(if idx == 0 {
                            p.text_primary
                        } else if idx < 3 {
                            p.text_secondary
                        } else {
                            p.text_muted
                        });
                    ui.label(if idx < 3 { rank_txt.strong() } else { rank_txt });
                });

                // Col 1: 真实图标 + 软件名 + 次要信息
                paint_cell_left(ui, c.rect(row_rect, 1), |ui| {
                    ui.spacing_mut().item_spacing.x = 9.0;
                    let tex = icons.app_texture(ui.ctx(), &item.primary_exe);
                    ui.add(egui::Image::new((tex.id(), Vec2::splat(19.0))).corner_radius(4.0));

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.title)
                                        .strong()
                                        .size(12.5)
                                        .color(p.text_primary),
                                )
                                .truncate(),
                            );
                            if item.instance_count > 1 {
                                ui.label(
                                    RichText::new(item.instance_count.to_string())
                                        .monospace()
                                        .size(10.0)
                                        .color(p.text_muted),
                                );
                            }
                        });
                        let hint = if item.primary_exe == UNKNOWN_EXE {
                            tr!(UnattributedTooltip)
                        } else {
                            item.primary_exe.as_str()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(&item.subtitle).size(10.5).color(p.text_muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(hint);
                    });
                });

                // Col 2: 总流量
                paint_cell_right(ui, c.rect(row_rect, 2), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.total_bytes()))
                            .monospace()
                            .strong()
                            .size(12.0)
                            .color(p.text_primary),
                    );
                });

                // Col 3: 下载
                paint_cell_right(ui, c.rect(row_rect, 3), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.down_bytes))
                            .monospace()
                            .size(11.5)
                            .color(if item.down_bytes > 0 {
                                p.down
                            } else {
                                p.text_muted
                            }),
                    );
                });

                // Col 4: 上传
                paint_cell_right(ui, c.rect(row_rect, 4), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.up_bytes))
                            .monospace()
                            .size(11.5)
                            .color(if item.up_bytes > 0 {
                                p.up
                            } else {
                                p.text_muted
                            }),
                    );
                });

                // Col 5: 纤细双色占比条
                draw_dual_share_bar(
                    ui,
                    c.rect(row_rect, 5),
                    share,
                    item.down_bytes,
                    item.up_bytes,
                    p,
                );

                // Col 6: 悬停显现文字限速入口
                paint_cell_right(ui, c.rect(row_rect, 6), |ui| {
                    if is_controllable(&item.primary_exe) {
                        let col = if hovered {
                            p.text_primary
                        } else {
                            p.text_muted
                        };
                        let font = egui::FontId::proportional(11.5);
                        let lbl = tr!(BtnLimit);
                        let m = ui
                            .painter()
                            .layout_no_wrap(lbl.to_string(), font.clone(), col);
                        let (r, resp) = ui.allocate_exact_size(
                            Vec2::new(m.size().x + 10.0, 22.0),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            ui.painter().rect_filled(r, 4.0, p.bg_elevated);
                        }
                        let fg = if resp.hovered() { p.text_primary } else { col };
                        let g = ui.painter().layout_no_wrap(lbl.to_string(), font, fg);
                        ui.painter().galley(
                            Pos2::new(
                                r.center().x - g.size().x * 0.5,
                                r.center().y - g.size().y * 0.5,
                            ),
                            g,
                            fg,
                        );
                        if resp.clicked() {
                            action = Some(HistoryAction::OpenRuleModal {
                                exe_path: item.primary_exe.clone(),
                                app_name: item.title.clone(),
                            });
                        }
                    } else {
                        ui.label(RichText::new("—").color(p.text_muted));
                    }
                });

                full_hairline(ui, p.border_subtle);
            }
        });

    action
}

fn header(ui: &mut egui::Ui, state: &mut HistoryViewState, p: &Palette) -> Option<HistoryAction> {
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .inner_margin(egui::Margin::symmetric(20, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!(HistoryRankTitle))
                        .strong()
                        .size(12.0)
                        .color(p.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toggle_pill(ui, &mut state.group_by_app, tr!(GroupAppsToggle), p);
                });
            });
        });
    full_hairline(ui, p.border);

    let full_w = ui.available_width();
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, 30.0), Sense::hover());
    ui.painter().rect_filled(hdr_rect, 0.0, p.bg_canvas);
    let hdr_content = Rect::from_min_max(
        hdr_rect.min,
        Pos2::new(hdr_rect.right() - 8.0, hdr_rect.bottom()),
    );
    let cols = HistoryColLayout::compute(hdr_content, &state.col_weights);

    paint_cell_left(ui, cols.rect(hdr_content, 0), |ui| {
        ui.label(RichText::new("#").size(11.0).color(p.text_muted));
    });

    let columns = [
        (HistorySort::Name, tr!(ColApp), false),
        (HistorySort::Total, tr!(HistoryColTotal), true),
        (HistorySort::Down, tr!(HistoryColDown), true),
        (HistorySort::Up, tr!(HistoryColUp), true),
    ];
    for (index, (sort, label, numeric)) in columns.into_iter().enumerate() {
        if sortable_header(
            ui,
            cols.rect(hdr_content, index + 1),
            label,
            numeric,
            state.sort == sort,
            state.sort_desc,
            p,
        ) {
            state.sort_desc = if state.sort == sort {
                !state.sort_desc
            } else {
                numeric
            };
            state.sort = sort;
        }
    }
    paint_cell_left(ui, cols.rect(hdr_content, 5), |ui| {
        ui.label(
            RichText::new(tr!(HistoryColShare))
                .size(11.0)
                .color(p.text_muted),
        );
    });
    paint_cell_right(ui, cols.rect(hdr_content, 6), |ui| {
        ui.label(
            RichText::new(tr!(ColActions))
                .size(11.0)
                .color(p.text_muted),
        );
    });

    let (_, persist_cols) = draw_column_resizers(
        ui,
        hdr_content,
        &cols.spans,
        &mut state.col_weights,
        &DEFAULT_HISTORY_COL_WEIGHTS,
        &HISTORY_COL_MINS,
        "history_table",
        p,
    );
    full_hairline(ui, p.border);
    persist_cols.then_some(HistoryAction::SaveColWeights(state.col_weights))
}

fn draw_dual_share_bar(ui: &mut egui::Ui, rect: Rect, share: f32, down: u64, up: u64, p: &Palette) {
    let pct_w = 46.0;
    let bar_w = (rect.width() - pct_w - 10.0).max(40.0);
    let bar_h = 4.0;
    let bar_y = rect.center().y - bar_h * 0.5;
    let track = Rect::from_min_size(Pos2::new(rect.left(), bar_y), Vec2::new(bar_w, bar_h));
    ui.painter().rect_filled(track, 2.0, p.bg_elevated);

    let total = down.saturating_add(up);
    if total > 0 && share > 0.0 {
        let filled_w = (bar_w * share.clamp(0.0, 1.0)).max(3.0).min(bar_w);
        let down_w = filled_w * (down as f32 / total as f32);
        let up_w = (filled_w - down_w).max(0.0);

        if down_w > 0.5 {
            let r = Rect::from_min_size(track.min, Vec2::new(down_w, bar_h));
            ui.painter().rect_filled(r, 2.0, p.down);
        }
        if up_w > 0.5 {
            let r = Rect::from_min_size(
                Pos2::new(track.left() + down_w, bar_y),
                Vec2::new(up_w, bar_h),
            );
            ui.painter().rect_filled(r, 2.0, p.up);
        }
    }

    let pct_rect = Rect::from_min_max(Pos2::new(track.right() + 6.0, rect.top()), rect.max);
    paint_cell_right(ui, pct_rect, |ui| {
        ui.label(
            RichText::new(format!("{:.1}%", share * 100.0))
                .monospace()
                .size(11.0)
                .color(p.text_muted),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_col_layout_never_overlaps_across_widths() {
        for w in [900.0f32, 960.0, 1180.0, 1920.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 42.0));
            let c = HistoryColLayout::compute(rect, &DEFAULT_HISTORY_COL_WEIGHTS);
            for (idx, &(l, r)) in c.spans.iter().enumerate() {
                assert!(
                    r > l + 24.0,
                    "history col {idx} collapsed at width {w}: ({l}, {r})"
                );
                if idx > 0 {
                    assert!(
                        c.spans[idx - 1].1 + 6.0 <= l,
                        "history col {idx} overlaps prev at width {w}"
                    );
                }
            }
        }
    }
}
