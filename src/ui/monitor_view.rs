//! 实时监控页面负责协调筛选状态、可见行渲染与用户操作。

mod details;
mod groups;
mod header;
mod rows;

use crate::i18n::{tr, trf};
use crate::types::{AdapterKind, ProcessStats, Snapshot, TrafficRoute};
use crate::ui::assets::AppAssets;
use crate::ui::columns::{
    ChevronDir, HAIRLINE_HEIGHT, compute_column_spans, draw_chevron, draw_column_resizers,
    full_hairline, paint_cell_left, paint_cell_right, sortable_header, span_rect,
};
use crate::ui::theme::Palette;
use eframe::egui::{self, Align, Color32, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use std::collections::HashSet;
use std::net::SocketAddr;

use details::draw_bottom_bar;
use header::{draw_filter_strip, draw_hero_pulse_strip};
use rows::{SubRowEvent, draw_group_row, draw_sub_exe_row, draw_sub_pid_row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    All,
    ActiveOnly,
    ProxyOnly,
    ControlledOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdapterFilter {
    #[default]
    All,
    PhysicalOnly,
    ByIndex(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Route,
    DownRate,
    UpRate,
    SessionTotal,
    Policy,
    Name,
}

impl SortField {
    fn default_desc(self) -> bool {
        !matches!(self, SortField::Name | SortField::Route)
    }
}

/// 实时监控表默认 7 列权重（应用程序 | 出口与路由 | ↓下载 | ↑上传 | 本次开销 | 管控状态 | 操作）。
pub const DEFAULT_MONITOR_COL_WEIGHTS: [f32; 7] = [0.33, 0.16, 0.11, 0.10, 0.10, 0.09, 0.11];
const MONITOR_COL_MINS: [f32; 7] = [180.0, 108.0, 80.0, 78.0, 76.0, 70.0, 118.0];

const HEADER_HEIGHT: f32 = 32.0;
const GROUP_HEIGHT: f32 = 46.0;
const EXE_HEIGHT: f32 = 34.0;
const PID_HEIGHT: f32 = 28.0;
const PINNED_BAND_HEIGHT: f32 = 22.0;

#[derive(PartialEq, Eq)]
struct MonitorCacheKey {
    snapshot_gen: u64,
    search: String,
    filter: FilterMode,
    adapter_filter: AdapterFilter,
    sort_by: SortField,
    sort_desc: bool,
    group_by_app: bool,
    show_unattributed: bool,
    pinned_apps: Vec<String>,
    lang_id: &'static str,
}

struct MonitorGroupCache {
    key: MonitorCacheKey,
    all_groups_count: usize,
    pinned_visible_count: usize,
    groups: Vec<DisplayGroup>,
    rows: Vec<VirtualRow>,
}

pub struct MonitorViewState {
    pub search: String,
    pub filter: FilterMode,
    pub adapter_filter: AdapterFilter,
    pub sort_by: SortField,
    pub sort_desc: bool,
    pub group_by_app: bool,
    pub hide_loopback: bool,
    pub hide_multicast: bool,
    expanded_groups: HashSet<String>,
    pub selected_exe: Option<String>,
    pub connections_open: bool,
    pub col_weights: [f32; 7],
    group_cache: Option<MonitorGroupCache>,
}

impl Default for MonitorViewState {
    fn default() -> Self {
        Self {
            search: String::new(),
            filter: FilterMode::All,
            adapter_filter: AdapterFilter::All,
            sort_by: SortField::DownRate,
            sort_desc: true,
            group_by_app: true,
            hide_loopback: true,
            hide_multicast: false,
            expanded_groups: HashSet::new(),
            selected_exe: None,
            connections_open: false,
            col_weights: DEFAULT_MONITOR_COL_WEIGHTS,
            group_cache: None,
        }
    }
}

impl MonitorViewState {
    pub fn clear_cache(&mut self) {
        self.group_cache = None;
    }
}

pub enum MonitorAction {
    OpenRuleModal {
        exe_path: String,
        app_name: String,
    },
    RequestBlockToggle {
        exe_path: String,
        app_name: String,
        blocked: bool,
    },
    QuickDownLimit {
        exe_path: String,
        down_limit: Option<u64>,
    },
    TogglePin(String),
    ClearRule(String),
    SaveColWeights([f32; 7]),
    KillConnection {
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
    },
}

#[derive(Clone, Copy)]
struct ColLayout {
    spans: [(f32, f32); 7],
}

impl ColLayout {
    fn compute(row_rect: Rect, weights: &[f32; 7]) -> Self {
        let compact = row_rect.width() < 960.0;
        let gap = if compact { 10.0 } else { 14.0 };
        Self {
            spans: compute_column_spans(row_rect, weights, &MONITOR_COL_MINS, 20.0, gap),
        }
    }

    fn rect(&self, row: Rect, col_idx: usize) -> Rect {
        span_rect(row, self.spans[col_idx])
    }
}

struct DisplayGroup {
    group_key: String,
    pin_key: String,
    title: String,
    title_lower: String,
    subtitle: String,
    primary_exe: String,
    primary_adapter_name: String,
    primary_adapter_kind: AdapterKind,
    primary_route: Option<TrafficRoute>,
    member_exes: Vec<String>,
    down_rate: u64,
    up_rate: u64,
    session_down: u64,
    session_up: u64,
    child_count: usize,
    policy_rank: u8,
    expandable: bool,
    is_pinned: bool,
}

impl DisplayGroup {
    fn total_rate(&self) -> u64 {
        self.down_rate.saturating_add(self.up_rate)
    }

    fn session_total(&self) -> u64 {
        self.session_down.saturating_add(self.session_up)
    }

    fn is_expandable(&self) -> bool {
        self.expandable
    }
}

#[derive(Clone, Copy)]
enum VirtualRowKind {
    Group(usize),
    SubExe { group_idx: usize, member_idx: usize },
    SubPid { group_idx: usize, child_idx: usize },
    PinnedBand,
    Hairline,
}

#[derive(Clone, Copy)]
struct VirtualRow {
    y: f32,
    height: f32,
    kind: VirtualRowKind,
}

#[allow(clippy::too_many_arguments)]
pub fn show_monitor_view(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    snap: &Snapshot,
    snapshot_gen: u64,
    pinned_apps: &[String],
    show_unattributed: bool,
    icons: &mut AppAssets,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.0;

    if let AdapterFilter::ByIndex(idx) = state.adapter_filter
        && !snap.adapters.iter().any(|a| a.if_idx == idx)
    {
        state.adapter_filter = AdapterFilter::All;
    }

    state.refresh_groups(snap, snapshot_gen, pinned_apps, show_unattributed);
    let cache = state
        .group_cache
        .as_ref()
        .expect("monitor group cache populated");
    let all_groups_count = cache.all_groups_count;
    let pinned_visible_count = cache.pinned_visible_count;
    let groups_len = cache.groups.len();
    draw_hero_pulse_strip(ui, snap, p);
    full_hairline(ui, p.border);
    let has_active_filter = !state.search.trim().is_empty()
        || state.filter != FilterMode::All
        || state.adapter_filter != AdapterFilter::All;
    draw_filter_strip(
        ui,
        state,
        snap,
        groups_len,
        all_groups_count,
        has_active_filter,
        p,
    );
    full_hairline(ui, p.border);

    let avail_h = ui.available_height();
    let footer_h =
        details::preferred_height(state.connections_open && state.selected_exe.is_some());
    let list_h = (avail_h - footer_h).max(HEADER_HEIGHT + HAIRLINE_HEIGHT + GROUP_HEIGHT);

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), list_h),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let full_w = ui.available_width();

            // 极简表头（32px）
            let (hdr_rect, _) =
                ui.allocate_exact_size(Vec2::new(full_w, HEADER_HEIGHT), Sense::hover());
            ui.painter().rect_filled(hdr_rect, 0.0, p.bg_canvas);

            let hdr_content = Rect::from_min_max(
                hdr_rect.min,
                Pos2::new(hdr_rect.right() - 8.0, hdr_rect.bottom()),
            );
            let hdr_cols = ColLayout::compute(hdr_content, &state.col_weights);

            let columns = [
                (SortField::Name, tr!(ColApp), false),
                (SortField::Route, tr!(ColRouteNic), false),
                (SortField::DownRate, tr!(ColDownSpeed), true),
                (SortField::UpRate, tr!(ColUpSpeed), true),
                (SortField::SessionTotal, tr!(ColSessionUsage), true),
                (SortField::Policy, tr!(ColStatus), false),
            ];
            for (idx, (field, label, numeric)) in columns.into_iter().enumerate() {
                if sortable_header(
                    ui,
                    hdr_cols.rect(hdr_content, idx),
                    label,
                    numeric,
                    state.sort_by == field,
                    state.sort_desc,
                    p,
                ) {
                    if state.sort_by == field {
                        state.sort_desc = !state.sort_desc;
                    } else {
                        state.sort_by = field;
                        state.sort_desc = field.default_desc();
                    }
                }
            }
            paint_cell_right(ui, hdr_cols.rect(hdr_content, 6), |ui| {
                ui.label(
                    RichText::new(tr!(ColActions))
                        .size(11.0)
                        .color(p.text_muted),
                );
            });

            let (_, persist_cols) = draw_column_resizers(
                ui,
                hdr_content,
                &hdr_cols.spans,
                &mut state.col_weights,
                &DEFAULT_MONITOR_COL_WEIGHTS,
                &MONITOR_COL_MINS,
                "monitor_table",
                p,
            );
            if persist_cols {
                action = Some(MonitorAction::SaveColWeights(state.col_weights));
            }

            full_hairline(ui, p.border);

            if groups_len == 0 {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new(tr!(EmptyProcessList)).color(p.text_muted));
                });
                return;
            }

            let cache = state
                .group_cache
                .as_ref()
                .expect("monitor group cache populated");
            let groups = &cache.groups;

            let vrows = &cache.rows;
            let total_h = vrows.last().map_or(0.0, |row| row.y + row.height);
            let popup_open = egui::Popup::is_any_open(ui.ctx());
            let scroll_h = list_h - HEADER_HEIGHT - HAIRLINE_HEIGHT;
            let col_weights = state.col_weights;
            let mut toggle_expand_key: Option<String> = None;
            let mut next_selected: Option<String> = None;

            egui::ScrollArea::vertical()
                .id_salt("geist_process_list")
                .scroll_source(if popup_open {
                    egui::scroll_area::ScrollSource::NONE
                } else {
                    Default::default()
                })
                .min_scrolled_height(GROUP_HEIGHT)
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let content_w = ui.available_width();
                    let min_y = (viewport.min.y - GROUP_HEIGHT).max(0.0);
                    let max_y = viewport.max.y + GROUP_HEIGHT;

                    let first = vrows.partition_point(|r| r.y + r.height < min_y);
                    let last = vrows.partition_point(|r| r.y <= max_y);

                    let top_pad = vrows.get(first).map_or(total_h, |r| r.y);
                    if top_pad > 0.0 {
                        ui.allocate_space(Vec2::new(content_w, top_pad));
                    }

                    let mut rendered_end_y = top_pad;
                    for vr in &vrows[first..last] {
                        rendered_end_y = vr.y + vr.height;
                        match vr.kind {
                            VirtualRowKind::Group(row_idx) => {
                                let g = &groups[row_idx];
                                let expanded = state.expanded_groups.contains(&g.group_key);
                                let is_selected = state
                                    .selected_exe
                                    .as_deref()
                                    .is_some_and(|sel| g.member_exes.iter().any(|exe| exe == sel));
                                let row_resp = draw_group_row(
                                    ui,
                                    g,
                                    snap,
                                    icons,
                                    p,
                                    &col_weights,
                                    expanded,
                                    is_selected,
                                    g.is_pinned,
                                    popup_open,
                                );
                                if row_resp.toggle_expand {
                                    toggle_expand_key = Some(g.group_key.clone());
                                }
                                if row_resp.select {
                                    next_selected = Some(g.primary_exe.clone());
                                }
                                if let Some(a) = row_resp.action {
                                    action = Some(a);
                                }
                            }
                            VirtualRowKind::SubExe {
                                group_idx,
                                member_idx,
                            } => {
                                let exe = &groups[group_idx].member_exes[member_idx];
                                if let Some(m) = snap.processes.get(exe) {
                                    let child_sel =
                                        state.selected_exe.as_deref() == Some(m.exe_path.as_str());
                                    if let Some(sub_act) = draw_sub_exe_row(
                                        ui,
                                        m,
                                        snap.rules.get(&m.exe_path),
                                        p,
                                        &col_weights,
                                        child_sel,
                                    ) {
                                        match sub_act {
                                            SubRowEvent::Select(exe) => next_selected = Some(exe),
                                            SubRowEvent::Action(a) => action = Some(a),
                                        }
                                    }
                                }
                            }
                            VirtualRowKind::SubPid {
                                group_idx,
                                child_idx,
                            } => {
                                if let Some(only) = groups[group_idx]
                                    .member_exes
                                    .first()
                                    .and_then(|k| snap.processes.get(k))
                                    && let Some(child) = only.children.get(child_idx)
                                {
                                    draw_sub_pid_row(ui, child, p, &col_weights);
                                }
                            }
                            VirtualRowKind::PinnedBand => {
                                let (band, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), PINNED_BAND_HEIGHT),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(band, 0.0, p.bg_table_header);
                                ui.painter().line_segment(
                                    [band.left_top(), band.right_top()],
                                    Stroke::new(1.0, p.border_subtle),
                                );
                                ui.painter().line_segment(
                                    [band.left_bottom(), band.right_bottom()],
                                    Stroke::new(1.0, p.border),
                                );
                                let mut cu = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(band.shrink2(Vec2::new(20.0, 0.0)))
                                        .layout(Layout::left_to_right(Align::Center)),
                                );
                                cu.label(
                                    RichText::new(trf!(
                                        PinnedSectionLabel,
                                        count = pinned_visible_count
                                    ))
                                    .size(10.5)
                                    .color(p.text_muted),
                                );
                            }
                            VirtualRowKind::Hairline => {
                                full_hairline(ui, p.border_subtle);
                            }
                        }
                    }

                    let bottom_pad = (total_h - rendered_end_y).max(0.0);
                    if bottom_pad > 0.0 {
                        ui.allocate_space(Vec2::new(content_w, bottom_pad));
                    }
                });

            if let Some(key) = toggle_expand_key {
                if state.expanded_groups.contains(&key) {
                    state.expanded_groups.remove(&key);
                } else {
                    state.expanded_groups.insert(key);
                }
                state.clear_cache();
            }
            if let Some(sel) = next_selected {
                state.selected_exe = Some(sel);
            }
        },
    );

    // 5. Band 4: 齐边底栏与按需展开详情抽屉
    let selected_stats = state
        .selected_exe
        .as_ref()
        .and_then(|k| snap.processes.get(k));

    if let Some(act) = draw_bottom_bar(ui, state, selected_stats, snap, icons, p) {
        action = Some(act);
    }

    action
}

fn ghost_text_action(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    hover_fg: Color32,
    hover_bg: Color32,
) -> bool {
    let font = egui::FontId::proportional(11.5);
    let measure = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(measure.size().x + 10.0, 22.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, 4.0, hover_bg);
    }
    let col = if resp.hovered() { hover_fg } else { fg };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, col);
    let pos = Pos2::new(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, col);
    resp.clicked()
}

fn format_group_route_nic(g: &DisplayGroup, p: &Palette) -> Option<(Color32, String)> {
    let nic = if g.primary_route == Some(TrafficRoute::LocalProxy) {
        (!g.primary_adapter_name.is_empty()).then(|| g.primary_adapter_name.clone())
    } else if !g.primary_adapter_name.is_empty() && g.primary_adapter_kind != AdapterKind::Loopback
    {
        Some(compact_adapter_tag(
            &g.primary_adapter_name,
            g.primary_adapter_kind,
        ))
    } else {
        None
    };
    match (g.primary_route, nic) {
        (Some(route), Some(n)) => Some((
            route_dot_color(route, p),
            format!("{} · {n}", route_label(route)),
        )),
        (Some(route), None) => Some((route_dot_color(route, p), route_label(route).to_string())),
        (None, Some(n)) => Some((p.text_muted, n)),
        (None, None) => None,
    }
}

fn format_proc_route_nic(m: &ProcessStats, p: &Palette) -> Option<(Color32, String)> {
    let (route, name, kind) = groups::pick_dominant_route_adapter(&[m]);
    let nic = if route == Some(TrafficRoute::LocalProxy) {
        (!name.is_empty()).then_some(name)
    } else if !name.is_empty() && kind != AdapterKind::Loopback {
        Some(compact_adapter_tag(&name, kind))
    } else {
        None
    };
    match (route, nic) {
        (Some(r), Some(n)) => Some((route_dot_color(r, p), format!("{} · {n}", route_label(r)))),
        (Some(r), None) => Some((route_dot_color(r, p), route_label(r).to_string())),
        (None, Some(n)) => Some((p.text_muted, n)),
        (None, None) => None,
    }
}

fn route_label(route: TrafficRoute) -> &'static str {
    match route {
        TrafficRoute::Direct => tr!(RouteDirect),
        TrafficRoute::TunProxy => tr!(RouteTun),
        TrafficRoute::LocalProxy => tr!(RouteLocalProxy),
        TrafficRoute::Lan => tr!(RouteLan),
        TrafficRoute::Multicast => tr!(RouteMulticast),
        TrafficRoute::Loopback => tr!(RouteLoopback),
    }
}

fn route_dot_color(route: TrafficRoute, p: &Palette) -> Color32 {
    match route {
        TrafficRoute::Direct => p.down,
        TrafficRoute::TunProxy => p.up,
        TrafficRoute::LocalProxy => p.warn_accent,
        TrafficRoute::Lan => p.text_secondary,
        TrafficRoute::Multicast | TrafficRoute::Loopback => p.text_muted,
    }
}

fn adapter_kind_short(kind: AdapterKind) -> &'static str {
    match kind {
        AdapterKind::Wifi => tr!(AdapterKindWifi),
        AdapterKind::Ethernet => tr!(AdapterKindEth),
        AdapterKind::Cellular => tr!(AdapterKindCell),
        AdapterKind::TunVpn => tr!(AdapterKindTun),
        _ => tr!(AdapterKindVirt),
    }
}

fn compact_adapter_tag(name: &str, kind: AdapterKind) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return adapter_kind_short(kind).to_string();
    }
    trimmed.to_string()
}

fn compact_cmdline_args(full_cmd: &str) -> Option<String> {
    let trimmed = full_cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some(after_open) = trimmed.strip_prefix('"') {
        after_open.split_once('"').map(|(_, r)| r.trim())
    } else {
        trimmed
            .split_once(char::is_whitespace)
            .map(|(_, r)| r.trim())
    }?;
    if rest.is_empty() {
        None
    } else {
        Some(truncate_chars(rest, 48))
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut it = s.chars();
    let taken: String = it.by_ref().take(max_chars).collect();
    if it.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn tiny_dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 2.6, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn col_layout_never_overlaps_across_window_widths() {
        for w in [860.0f32, 920.0, 960.0, 1080.0, 1280.0, 1920.0, 2560.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 46.0));
            let c = ColLayout::compute(rect, &DEFAULT_MONITOR_COL_WEIGHTS);
            for (idx, &(l, r)) in c.spans.iter().enumerate() {
                assert!(r > l + 40.0, "col {idx} collapsed at width {w}: ({l}, {r})");
                if idx > 0 {
                    let prev_r = c.spans[idx - 1].1;
                    assert!(
                        prev_r + 6.0 <= l,
                        "col {idx} overlaps prev at width {w}: prev_r={prev_r}, l={l}"
                    );
                }
            }
        }
    }
}
