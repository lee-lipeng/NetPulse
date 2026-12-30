//! 历史流量的时间范围、汇总、使用趋势与程序排行。

mod ranking;
mod table;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, RichText, Sense, Stroke, Vec2,
};

use crate::i18n::{tr, trf};
use crate::types::{HistoryRange, HistoryReport};
use crate::ui::assets::AppAssets;
use crate::ui::charts::draw_history_bar_chart;
use crate::ui::columns::full_hairline;
use crate::ui::theme::{Palette, geist_filter_tab};
use crate::units::format_bytes;

/// 历史排行表默认 7 列权重。
pub const DEFAULT_HISTORY_COL_WEIGHTS: [f32; 7] = [0.03, 0.28, 0.12, 0.12, 0.12, 0.26, 0.07];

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

pub fn show_history_view(
    ui: &mut egui::Ui,
    state: &mut HistoryViewState,
    history_gen: u64,
    icons: &mut AppAssets,
    p: &Palette,
) -> Option<HistoryAction> {
    ui.spacing_mut().item_spacing.y = 0.0;
    let range_action = range_controls(ui, state, p);
    state.refresh_rank(history_gen);
    summary(ui, state, icons, p);
    timeline(ui, &state.report, p);
    table::show(ui, state, history_gen, icons, p).or(range_action)
}

fn range_controls(
    ui: &mut egui::Ui,
    state: &mut HistoryViewState,
    p: &Palette,
) -> Option<HistoryAction> {
    let mut action = None;
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .inner_margin(egui::Margin::symmetric(20, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for range in HistoryRange::ALL {
                    if geist_filter_tab(ui, state.range == range, range_label(range), None, p) {
                        if state.range != range {
                            state.report = HistoryReport::default();
                            state.clear_cache();
                        }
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
    action
}

fn summary(ui: &mut egui::Ui, state: &HistoryViewState, icons: &mut AppAssets, p: &Palette) {
    let grand_total = state.report.total_bytes();
    let total_f = grand_total.max(1) as f64;
    let down_pct = format!("{:.1}", (state.report.total_down as f64 / total_f) * 100.0);
    let up_pct = format!("{:.1}", (state.report.total_up as f64 / total_f) * 100.0);

    let ranked_len = state.rank_cache.as_ref().map_or(0, |c| c.ranked.len());
    let top_consumer = state
        .rank_cache
        .as_ref()
        .and_then(|c| c.top_consumer.as_ref());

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
                top_app_cell(&mut cols[3], top_consumer, icons, p);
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
            [
                Pos2::new(x, kr.top() + 12.0),
                Pos2::new(x, kr.bottom() - 12.0),
            ],
            Stroke::new(1.0, p.border_subtle),
        );
    }
    full_hairline(ui, p.border);
}

fn timeline(ui: &mut egui::Ui, report: &HistoryReport, p: &Palette) {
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
                    ui.label(
                        RichText::new(tr!(ChartLegendUp))
                            .size(11.0)
                            .color(p.text_secondary),
                    );
                    let (ur, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(ur.center(), 3.0, p.up);

                    ui.add_space(10.0);

                    ui.label(
                        RichText::new(tr!(ChartLegendDown))
                            .size(11.0)
                            .color(p.text_secondary),
                    );
                    let (dr, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dr.center(), 3.0, p.down);
                });
            });
            ui.add_space(4.0);
            draw_history_bar_chart(ui, &report.buckets, 146.0, p);
        });
    full_hairline(ui, p.border);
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
    icons: &mut AppAssets,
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
                ui.label(
                    RichText::new(tr!(HistoryKpiTopApp))
                        .size(11.0)
                        .color(p.text_muted),
                );
            });
            match top {
                Some((exe, title, meta)) => {
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let tex = icons.app_texture(ui.ctx(), exe);
                            ui.add(
                                egui::Image::new((tex.id(), Vec2::splat(19.0))).corner_radius(4.0),
                            );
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
                    ui.label(
                        RichText::new(meta)
                            .monospace()
                            .size(10.8)
                            .color(p.text_muted),
                    );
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
