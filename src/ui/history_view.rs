//! Geist 瑞士极简历史流量统计分析视图：
//! - 齐边通透四段式结构（时间筛选条 | 4 列无边框指标网格 | 全宽双色堆叠柱状图 | 齐边程序流量排行表）
//! - 彻底移除重复卡片套壳，以 1px 极细发丝线、高对比等宽数字与留白建立秩序感

use std::collections::HashMap;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::backend::app_meta::friendly_app_title;
use crate::backend::sockets::{SYSTEM_EXE, UNKNOWN_EXE, is_controllable};
use crate::i18n::{Lang, tr, trf};
use crate::types::{HistoryRange, HistoryReport};
use crate::ui::charts::draw_history_bar_chart;
use crate::ui::columns::{compute_column_spans, draw_column_resizers, span_rect};
use crate::ui::icons::IconCache;
use crate::ui::theme::{Palette, geist_filter_tab, toggle_pill};
use crate::units::format_bytes;

/// 历史排行表默认 7 列权重。
pub const DEFAULT_HISTORY_COL_WEIGHTS: [f32; 7] = [0.03, 0.28, 0.12, 0.12, 0.12, 0.26, 0.07];
const HISTORY_COL_MINS: [f32; 7] = [34.0, 160.0, 84.0, 82.0, 82.0, 130.0, 60.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistorySort {
    Name,
    Total,
    Down,
    Up,
}

#[derive(PartialEq, Eq)]
struct HistoryCacheKey {
    history_gen: u64,
    group_by_app: bool,
    sort: HistorySort,
    sort_desc: bool,
    lang_id: &'static str,
}

struct HistoryRankCache {
    key: HistoryCacheKey,
    ranked: Vec<RankedApp>,
    top_consumer: Option<(String, String, String)>,
}

pub struct HistoryViewState {
    pub range: HistoryRange,
    pub sort: HistorySort,
    pub sort_desc: bool,
    pub group_by_app: bool,
    pub report: HistoryReport,
    pub confirm_clear: bool,
    pub col_weights: [f32; 7],
    rank_cache: Option<HistoryRankCache>,
}

impl Default for HistoryViewState {
    fn default() -> Self {
        Self {
            range: HistoryRange::Today,
            sort: HistorySort::Total,
            sort_desc: true,
            group_by_app: true,
            report: HistoryReport::default(),
            confirm_clear: false,
            col_weights: DEFAULT_HISTORY_COL_WEIGHTS,
            rank_cache: None,
        }
    }
}

impl HistoryViewState {
    pub fn clear_cache(&mut self) {
        self.rank_cache = None;
    }
}

pub enum HistoryAction {
    QueryRange(HistoryRange),
    ClearHistory,
    OpenRuleModal { exe_path: String, app_name: String },
    SaveColWeights([f32; 7]),
}

struct RankedApp {
    title: String,
    title_lower: String,
    subtitle: String,
    primary_exe: String,
    down_bytes: u64,
    up_bytes: u64,
    instance_count: usize,
}

impl RankedApp {
    fn total_bytes(&self) -> u64 {
        self.down_bytes.saturating_add(self.up_bytes)
    }
}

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

pub fn show_history_view(
    ui: &mut egui::Ui,
    state: &mut HistoryViewState,
    history_gen: u64,
    icons: &mut IconCache,
    p: &Palette,
) -> Option<HistoryAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.0;

    // 1. 顶部齐边时间筛选条（纯文字页签 + 极简刷新/清空动作）
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .inner_margin(egui::Margin::symmetric(20, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for range in HistoryRange::ALL {
                    if geist_filter_tab(ui, state.range == range, range_label(range), None, p) {
                        state.range = range;
                        state.confirm_clear = false;
                        action = Some(HistoryAction::QueryRange(range));
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if state.confirm_clear {
                        let confirm_btn = egui::Button::new(
                            RichText::new(tr!(ConfirmClearHistory))
                                .size(11.5)
                                .color(Color32::WHITE)
                                .strong(),
                        )
                        .fill(p.danger)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(0.0, 24.0));
                        if ui.add(confirm_btn).clicked() {
                            state.confirm_clear = false;
                            action = Some(HistoryAction::ClearHistory);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr!(BtnCancel))
                                        .size(11.5)
                                        .color(p.text_secondary),
                                )
                                .fill(p.bg_canvas)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(0.0, 24.0)),
                            )
                            .clicked()
                        {
                            state.confirm_clear = false;
                        }
                    } else if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr!(BtnClearHistory))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(0.0, 24.0)),
                        )
                        .clicked()
                    {
                        state.confirm_clear = true;
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr!(BtnRefresh))
                                    .size(11.5)
                                    .color(p.text_primary),
                            )
                            .fill(p.bg_canvas)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(0.0, 24.0)),
                        )
                        .clicked()
                    {
                        action = Some(HistoryAction::QueryRange(state.range));
                    }
                });
            });
        });
    full_hairline(ui, p.border);

    let grand_total = state.report.total_bytes();
    let total_f = grand_total.max(1) as f64;
    let down_pct = format!("{:.1}", (state.report.total_down as f64 / total_f) * 100.0);
    let up_pct = format!("{:.1}", (state.report.total_up as f64 / total_f) * 100.0);

    let ensure_rank_cache = |state: &mut HistoryViewState| {
        let cur_key = HistoryCacheKey {
            history_gen,
            group_by_app: state.group_by_app,
            sort: state.sort,
            sort_desc: state.sort_desc,
            lang_id: Lang::current().id(),
        };
        if state.rank_cache.as_ref().is_some_and(|c| c.key == cur_key) {
            return;
        }
        let mut ranked = build_ranked_apps(&state.report, state.group_by_app);
        let top_consumer = ranked
            .iter()
            .max_by_key(|a| a.total_bytes())
            .map(|a| {
                let pct = (a.total_bytes() as f64 / total_f) * 100.0;
                (
                    a.primary_exe.clone(),
                    a.title.clone(),
                    format!("{} ({:.1}%)", format_bytes(a.total_bytes()), pct),
                )
            });
        let sort = state.sort;
        let sort_desc = state.sort_desc;
        ranked.sort_by(|a, b| {
            let ord = match sort {
                HistorySort::Name => a.title_lower.cmp(&b.title_lower),
                HistorySort::Total => a.total_bytes().cmp(&b.total_bytes()),
                HistorySort::Down => a.down_bytes.cmp(&b.down_bytes),
                HistorySort::Up => a.up_bytes.cmp(&b.up_bytes),
            };
            if sort_desc { ord.reverse() } else { ord }.then_with(|| a.title_lower.cmp(&b.title_lower))
        });
        state.rank_cache = Some(HistoryRankCache {
            key: cur_key,
            ranked,
            top_consumer,
        });
    };
    ensure_rank_cache(state);

    let ranked_len = state.rank_cache.as_ref().map_or(0, |c| c.ranked.len());
    let top_consumer = state
        .rank_cache
        .as_ref()
        .and_then(|c| c.top_consumer.clone());

    // 2. 4 列无边框统一 KPI 指标带（竖向 1px 极细发丝线分隔，零冗余卡片套壳）
    let kpi_resp = egui::Frame::NONE
        .fill(p.bg_canvas)
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.columns(4, |cols| {
                kpi_cell(
                    &mut cols[0],
                    tr!(HistoryKpiTotal),
                    &format_bytes(grand_total),
                    &trf!(HistoryKpiAppsCount, count = ranked_len),
                    p.text_primary,
                    0.0,
                    p,
                );
                kpi_cell(
                    &mut cols[1],
                    tr!(HistoryKpiDown),
                    &format_bytes(state.report.total_down),
                    &trf!(HistoryKpiShareOfTotal, pct = down_pct),
                    p.down,
                    16.0,
                    p,
                );
                kpi_cell(
                    &mut cols[2],
                    tr!(HistoryKpiUp),
                    &format_bytes(state.report.total_up),
                    &trf!(HistoryKpiShareOfTotal, pct = up_pct),
                    p.up,
                    16.0,
                    p,
                );
                top_app_cell(&mut cols[3], top_consumer.as_ref(), icons, p);
            });
        })
        .response;

    // 绘制 3 条列间 1px 竖向细线
    let kr = kpi_resp.rect;
    let inner_l = kr.left() + 20.0;
    let inner_w = (kr.width() - 40.0).max(1.0);
    for i in 1..4 {
        let x = inner_l + inner_w * (i as f32 / 4.0);
        ui.painter().line_segment(
            [Pos2::new(x, kr.top() + 12.0), Pos2::new(x, kr.bottom() - 12.0)],
            Stroke::new(1.0, p.border_subtle),
        );
    }
    full_hairline(ui, p.border);

    // 3. 通透时间分布柱状图带
    egui::Frame::NONE
        .fill(p.bg_canvas)
        .inner_margin(egui::Margin::symmetric(20, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!(HistoryChartTitle))
                        .strong()
                        .size(12.5)
                        .color(p.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new(tr!(ChartLegendUp)).size(11.0).color(p.text_secondary));
                    let (ur, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(ur.center(), 3.0, p.up);

                    ui.add_space(10.0);

                    ui.label(RichText::new(tr!(ChartLegendDown)).size(11.0).color(p.text_secondary));
                    let (dr, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dr.center(), 3.0, p.down);
                });
            });
            ui.add_space(4.0);
            draw_history_bar_chart(ui, &state.report.buckets, 146.0, p);
        });
    full_hairline(ui, p.border);

    // 4. 齐边程序流量排行表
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

    paint_left(ui, cols.rect(hdr_content, 0), |ui| {
        ui.label(RichText::new("#").size(11.0).color(p.text_muted));
    });

    let mut clicked_sort: Option<HistorySort> = None;
    if history_sort_header(
        ui,
        cols.rect(hdr_content, 1),
        tr!(ColApp),
        false,
        state.sort == HistorySort::Name,
        state.sort_desc,
        p,
    ) {
        clicked_sort = Some(HistorySort::Name);
    }
    if history_sort_header(
        ui,
        cols.rect(hdr_content, 2),
        tr!(HistoryColTotal),
        true,
        state.sort == HistorySort::Total,
        state.sort_desc,
        p,
    ) {
        clicked_sort = Some(HistorySort::Total);
    }
    if history_sort_header(
        ui,
        cols.rect(hdr_content, 3),
        tr!(HistoryColDown),
        true,
        state.sort == HistorySort::Down,
        state.sort_desc,
        p,
    ) {
        clicked_sort = Some(HistorySort::Down);
    }
    if history_sort_header(
        ui,
        cols.rect(hdr_content, 4),
        tr!(HistoryColUp),
        true,
        state.sort == HistorySort::Up,
        state.sort_desc,
        p,
    ) {
        clicked_sort = Some(HistorySort::Up);
    }
    if let Some(s) = clicked_sort {
        if state.sort == s {
            state.sort_desc = !state.sort_desc;
        } else {
            state.sort = s;
            state.sort_desc = s != HistorySort::Name;
        }
    }

    paint_left(ui, cols.rect(hdr_content, 5), |ui| {
        ui.label(RichText::new(tr!(HistoryColShare)).size(11.0).color(p.text_muted));
    });
    paint_right(ui, cols.rect(hdr_content, 6), |ui| {
        ui.label(RichText::new(tr!(ColActions)).size(11.0).color(p.text_muted));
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
    if persist_cols {
        action = Some(HistoryAction::SaveColWeights(state.col_weights));
    }

    full_hairline(ui, p.border);

    ensure_rank_cache(state);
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
    let scroll_h = ui.available_height().max(90.0);
    let col_weights = state.col_weights;
    // 等高虚拟滚动（每行 42px + 1px 底线 = 43px），仅渲染视口内可见行并按需加载对应图标
    egui::ScrollArea::vertical()
        .id_salt("geist_history_rank_list")
        .vscroll(!popup_open)
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .show_rows(ui, 43.0, ranked.len(), |ui, row_range| {
            ui.spacing_mut().item_spacing.y = 0.0;

            for idx in row_range {
                let item = &ranked[idx];
                let (row_rect, row_sense) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
                let hovered = !popup_open
                    && (row_sense.hovered() || ui.rect_contains_pointer(row_rect));
                if hovered {
                    ui.painter().rect_filled(row_rect, 0.0, p.bg_hover);
                }

                let c = HistoryColLayout::compute(row_rect, &col_weights);
                let share = (item.total_bytes() as f64 / total_f) as f32;

                // Col 0: 极简序号（前三名加粗墨色，去掉冗余彩色方块）
                paint_left(ui, c.rect(row_rect, 0), |ui| {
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
                paint_left(ui, c.rect(row_rect, 1), |ui| {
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
                paint_right(ui, c.rect(row_rect, 2), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.total_bytes()))
                            .monospace()
                            .strong()
                            .size(12.0)
                            .color(p.text_primary),
                    );
                });

                // Col 3: 下载
                paint_right(ui, c.rect(row_rect, 3), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.down_bytes))
                            .monospace()
                            .size(11.5)
                            .color(if item.down_bytes > 0 { p.down } else { p.text_muted }),
                    );
                });

                // Col 4: 上传
                paint_right(ui, c.rect(row_rect, 4), |ui| {
                    ui.label(
                        RichText::new(format_bytes(item.up_bytes))
                            .monospace()
                            .size(11.5)
                            .color(if item.up_bytes > 0 { p.up } else { p.text_muted }),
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
                paint_right(ui, c.rect(row_rect, 6), |ui| {
                    if is_controllable(&item.primary_exe) {
                        let col = if hovered { p.text_primary } else { p.text_muted };
                        let font = egui::FontId::proportional(11.5);
                        let lbl = tr!(BtnLimit);
                        let m = ui.painter().layout_no_wrap(lbl.to_string(), font.clone(), col);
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

fn build_ranked_apps(report: &HistoryReport, group_by_app: bool) -> Vec<RankedApp> {
    if !group_by_app {
        return report
            .apps
            .iter()
            .map(|r| {
                let title = friendly_app_title(&r.exe_path);
                let title_lower = title.to_lowercase();
                let subtitle = compact_exe_subtitle(&r.exe_path, &title);
                RankedApp {
                    title,
                    title_lower,
                    subtitle,
                    primary_exe: r.exe_path.clone(),
                    down_bytes: r.down_bytes,
                    up_bytes: r.up_bytes,
                    instance_count: 1,
                }
            })
            .collect();
    }

    let mut buckets: HashMap<String, Vec<(&str, String, u64, u64)>> = HashMap::new();
    for r in &report.apps {
        let title = friendly_app_title(&r.exe_path);
        let key = title.trim().to_lowercase();
        buckets
            .entry(key)
            .or_default()
            .push((r.exe_path.as_str(), title, r.down_bytes, r.up_bytes));
    }

    buckets
        .into_values()
        .map(|mut list| {
            list.sort_by_key(|b| std::cmp::Reverse(b.2 + b.3));
            let primary_exe = list[0].0.to_string();
            let title = list[0].1.clone();
            let title_lower = title.to_lowercase();
            let down_bytes: u64 = list.iter().map(|x| x.2).sum();
            let up_bytes: u64 = list.iter().map(|x| x.3).sum();
            let instance_count = list.len();
            let subtitle = if instance_count > 1 {
                trf!(SubAppsSummary, count = instance_count)
            } else {
                compact_exe_subtitle(&primary_exe, &title)
            };
            RankedApp {
                title,
                title_lower,
                subtitle,
                primary_exe,
                down_bytes,
                up_bytes,
                instance_count,
            }
        })
        .collect()
}

fn compact_exe_subtitle(exe_path: &str, title: &str) -> String {
    if exe_path == SYSTEM_EXE {
        return "NT Kernel · PID 4".to_string();
    }
    if exe_path == UNKNOWN_EXE {
        return tr!(SyntheticUnknown).to_string();
    }
    let file = std::path::Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe_path.to_string());
    if file.eq_ignore_ascii_case(title) {
        exe_path.to_string()
    } else {
        file
    }
}

fn draw_dual_share_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    share: f32,
    down: u64,
    up: u64,
    p: &Palette,
) {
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
            let r = Rect::from_min_size(Pos2::new(track.left() + down_w, bar_y), Vec2::new(up_w, bar_h));
            ui.painter().rect_filled(r, 2.0, p.up);
        }
    }

    let pct_rect = Rect::from_min_max(Pos2::new(track.right() + 6.0, rect.top()), rect.max);
    paint_right(ui, pct_rect, |ui| {
        ui.label(
            RichText::new(format!("{:.1}%", share * 100.0))
                .monospace()
                .size(11.0)
                .color(p.text_muted),
        );
    });
}

fn history_sort_header(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    right_aligned: bool,
    active: bool,
    desc: bool,
    p: &Palette,
) -> bool {
    let font = egui::FontId::proportional(11.0);
    let measure = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE);
    let text_w = measure.size().x;
    let arrow_w = if active { 13.0 } else { 0.0 };
    let pad_x = 4.0;
    let hit_w = (text_w + arrow_w + pad_x * 2.0).min(rect.width());
    let hit_rect = if right_aligned {
        Rect::from_min_max(
            Pos2::new((rect.right() - hit_w).max(rect.left()), rect.top() + 4.0),
            Pos2::new(rect.right(), rect.bottom() - 4.0),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + 4.0),
            Pos2::new((rect.left() + hit_w).min(rect.right()), rect.bottom() - 4.0),
        )
    };

    let resp = ui.interact(hit_rect, ui.id().with(("hist_hdr", label)), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let col = if active || resp.hovered() {
        p.text_primary
    } else {
        p.text_muted
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, col);
    let ty = hit_rect.center().y - galley.size().y * 0.5;
    if right_aligned {
        let tx = (hit_rect.right() - pad_x - arrow_w - galley.size().x).max(hit_rect.left() + 2.0);
        ui.painter().galley(Pos2::new(tx, ty), galley, col);
        if active {
            let cx = hit_rect.right() - pad_x - 4.0;
            let cy = hit_rect.center().y;
            let stroke = Stroke::new(1.35, p.text_primary);
            if desc {
                ui.painter().line_segment([Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)], stroke);
                ui.painter().line_segment([Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)], stroke);
            } else {
                ui.painter().line_segment([Pos2::new(cx - 3.5, cy + 1.8), Pos2::new(cx, cy - 1.8)], stroke);
                ui.painter().line_segment([Pos2::new(cx, cy - 1.8), Pos2::new(cx + 3.5, cy + 1.8)], stroke);
            }
        }
    } else {
        let tx = hit_rect.left() + pad_x;
        ui.painter().galley(Pos2::new(tx, ty), galley, col);
        if active {
            let cx = tx + text_w + 7.0;
            let cy = hit_rect.center().y;
            let stroke = Stroke::new(1.35, p.text_primary);
            if cx + 4.0 <= hit_rect.right() {
                if desc {
                    ui.painter().line_segment([Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)], stroke);
                    ui.painter().line_segment([Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)], stroke);
                } else {
                    ui.painter().line_segment([Pos2::new(cx - 3.5, cy + 1.8), Pos2::new(cx, cy - 1.8)], stroke);
                    ui.painter().line_segment([Pos2::new(cx, cy - 1.8), Pos2::new(cx + 3.5, cy + 1.8)], stroke);
                }
            }
        }
    }

    resp.clicked()
}

fn full_hairline(ui: &mut egui::Ui, color: Color32) {
    let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(sep, 0.0, color);
}

fn paint_left(ui: &mut egui::Ui, rect: Rect, add_contents: impl FnOnce(&mut egui::Ui)) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

fn paint_right(ui: &mut egui::Ui, rect: Rect, add_contents: impl FnOnce(&mut egui::Ui)) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

fn kpi_cell(
    ui: &mut egui::Ui,
    title: &str,
    value: &str,
    subtitle: &str,
    dot_color: Color32,
    left_pad: f32,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        if left_pad > 0.0 {
            ui.add_space(left_pad);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 2.6, dot_color);
                ui.label(RichText::new(title).size(11.0).color(p.text_muted));
            });
            ui.label(
                RichText::new(value)
                    .size(20.0)
                    .strong()
                    .monospace()
                    .color(p.text_primary),
            );
            ui.label(RichText::new(subtitle).size(10.8).color(p.text_muted));
        });
    });
}

fn top_app_cell(
    ui: &mut egui::Ui,
    top: Option<&(String, String, String)>,
    icons: &mut IconCache,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 2.6, p.warn_accent);
                ui.label(RichText::new(tr!(HistoryKpiTopApp)).size(11.0).color(p.text_muted));
            });
            match top {
                Some((exe, title, meta)) => {
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let tex = icons.app_texture(ui.ctx(), exe);
                            ui.add(egui::Image::new((tex.id(), Vec2::splat(19.0))).corner_radius(4.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title)
                                        .size(15.5)
                                        .strong()
                                        .color(p.text_primary),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.label(RichText::new(meta).monospace().size(10.8).color(p.text_muted));
                }
                None => {
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(RichText::new("—").size(18.0).color(p.text_muted));
                        },
                    );
                }
            }
        });
    });
}

fn range_label(range: HistoryRange) -> &'static str {
    match range {
        HistoryRange::LastHour => tr!(RangeLastHour),
        HistoryRange::Today => tr!(RangeToday),
        HistoryRange::Last7Days => tr!(RangeLast7Days),
        HistoryRange::Last30Days => tr!(RangeLast30Days),
        HistoryRange::AllTime => tr!(RangeAllTime),
    }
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
                assert!(r > l + 24.0, "history col {idx} collapsed at width {w}: ({l}, {r})");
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
