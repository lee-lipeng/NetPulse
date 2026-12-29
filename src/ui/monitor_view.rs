//! Geist 瑞士极简实时监控视图：
//! - 通透无套壳四段式单轴结构（Hero 脉搏带 | 极简筛选条 | 无外框全宽 7 列进程表 | 底栏与按需详情面板）
//! - 95% 黑白灰阶 + 5% 高精度信号色，彻底取消满屏彩色边框药丸与冗长空白走势列
//! - 独立「出口与路由」列使用 5.5px 语义指示点 + 清晰文字呈现网卡与代理状态
//! - 静默行操作淡化、悬停行或选中行清晰浮现，保持列表极致干净

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::process::Command as OsCommand;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use egui_extras::{Column, TableBuilder};

use crate::backend::app_meta::poll_file_signature;
use crate::backend::sockets::{UNKNOWN_EXE, is_controllable};
use crate::i18n::{Lang, tr, trf};
use crate::types::{
    AdapterKind, AppRule, ChildPidStats, ConnectionInfo, ProcessStats, QuotaAction,
    SignatureStatus, Snapshot, TcpConnState, TrafficRoute,
};
use crate::ui::charts::{draw_hero_pulse_chart, draw_mini_sparkline};
use crate::ui::columns::{compute_column_spans, draw_column_resizers, span_rect};
use crate::ui::icons::IconCache;
use crate::ui::rule_modal::period_label;
use crate::ui::theme::{
    Palette, geist_filter_tab, geist_primary_button, paint_pin_icon, paint_search_icon,
    status_dot_label, toggle_pill, v_divider,
};
use crate::units::{format_bytes, format_rate, format_rate_parts};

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
    pub expanded_groups: HashSet<String>,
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
    OpenRuleModal { exe_path: String, app_name: String },
    RequestBlockToggle { exe_path: String, app_name: String, blocked: bool },
    QuickDownLimit { exe_path: String, down_limit: Option<u64> },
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
    icons: &mut IconCache,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.0;

    if let AdapterFilter::ByIndex(idx) = state.adapter_filter
        && !snap.adapters.iter().any(|a| a.if_idx == idx)
    {
        state.adapter_filter = AdapterFilter::All;
    }

    // 1. 过滤、分组与排序（按快照代次与筛选条件缓存，交互帧零重算零分配）
    let cache_hit = state.group_cache.as_ref().is_some_and(|c| {
        c.key.snapshot_gen == snapshot_gen
            && c.key.search == state.search
            && c.key.filter == state.filter
            && c.key.adapter_filter == state.adapter_filter
            && c.key.sort_by == state.sort_by
            && c.key.sort_desc == state.sort_desc
            && c.key.group_by_app == state.group_by_app
            && c.key.show_unattributed == show_unattributed
            && c.key.pinned_apps.as_slice() == pinned_apps
            && c.key.lang_id == Lang::current().id()
    });
    if !cache_hit {
        let query = state.search.trim().to_lowercase();
        let all_groups_count = count_unfiltered_groups(snap, state.group_by_app, show_unattributed);
        let mut groups = build_groups(
            snap,
            state.group_by_app,
            show_unattributed,
            &query,
            state.filter,
            state.adapter_filter,
        );
        sort_groups_with_pins(&mut groups, pinned_apps, state.sort_by, state.sort_desc);
        let pinned_set: HashSet<&str> = pinned_apps.iter().map(|s| s.as_str()).collect();
        let mut pinned_visible_count = 0usize;
        for g in &mut groups {
            g.is_pinned = pinned_set.contains(g.pin_key.as_str());
            if g.is_pinned {
                pinned_visible_count += 1;
            }
        }
        state.group_cache = Some(MonitorGroupCache {
            key: MonitorCacheKey {
                snapshot_gen,
                search: state.search.clone(),
                filter: state.filter,
                adapter_filter: state.adapter_filter,
                sort_by: state.sort_by,
                sort_desc: state.sort_desc,
                group_by_app: state.group_by_app,
                show_unattributed,
                pinned_apps: pinned_apps.to_vec(),
                lang_id: Lang::current().id(),
            },
            all_groups_count,
            pinned_visible_count,
            groups,
        });
    }

    let cache = state.group_cache.as_ref().expect("monitor group cache populated");
    let all_groups_count = cache.all_groups_count;
    let pinned_visible_count = cache.pinned_visible_count;
    let groups_len = cache.groups.len();
    let first_exe = cache.groups.first().map(|g| g.primary_exe.clone());

    if state.selected_exe.is_none()
        && let Some(first) = first_exe
    {
        state.selected_exe = Some(first);
    }

    // 2. Band 1: Geist 通透 Hero 脉搏带（左侧大号等宽读数 + 物理出口摘要，右侧全宽流畅脉搏波形）
    draw_hero_pulse_strip(ui, snap, p);
    full_hairline(ui, p.border);

    // 3. Band 2: 一体化极简筛选条（无塑料框，纯文字筛选标签 + 内联搜索 + 网卡切换）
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

    // 4. Band 3: 全宽无套壳 7 列进程表
    let avail_h = ui.available_height();
    let footer_h = if state.connections_open { 286.0 } else { 39.0 };
    let list_h = (avail_h - footer_h).max(160.0);

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), list_h),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let full_w = ui.available_width();

            // 极简表头（32px）
            let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, 32.0), Sense::hover());
            ui.painter().rect_filled(hdr_rect, 0.0, p.bg_canvas);

            let hdr_content = Rect::from_min_max(
                hdr_rect.min,
                Pos2::new(hdr_rect.right() - 8.0, hdr_rect.bottom()),
            );
            let hdr_cols = ColLayout::compute(hdr_content, &state.col_weights);

            let mut clicked_sort: Option<SortField> = None;
            let cur_sort = state.sort_by;
            let cur_desc = state.sort_desc;

            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 0),
                tr!(ColApp),
                false,
                cur_sort == SortField::Name,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::Name);
            }
            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 1),
                tr!(ColRouteNic),
                false,
                cur_sort == SortField::Route,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::Route);
            }
            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 2),
                tr!(ColDownSpeed),
                true,
                cur_sort == SortField::DownRate,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::DownRate);
            }
            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 3),
                tr!(ColUpSpeed),
                true,
                cur_sort == SortField::UpRate,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::UpRate);
            }
            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 4),
                tr!(ColSessionUsage),
                true,
                cur_sort == SortField::SessionTotal,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::SessionTotal);
            }
            if sortable_header(
                ui,
                hdr_cols.rect(hdr_content, 5),
                tr!(ColStatus),
                false,
                cur_sort == SortField::Policy,
                cur_desc,
                p,
            ) {
                clicked_sort = Some(SortField::Policy);
            }
            if let Some(field) = clicked_sort {
                if state.sort_by == field {
                    state.sort_desc = !state.sort_desc;
                } else {
                    state.sort_by = field;
                    state.sort_desc = field.default_desc();
                }
            }
            paint_cell_right(ui, hdr_cols.rect(hdr_content, 6), |ui| {
                ui.label(RichText::new(tr!(ColActions)).size(11.0).color(p.text_muted));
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

            // 构建扁平虚拟行布局（精确累加每一行高度，支持按视口二分裁剪，O(可见行数) 渲染）
            let mut vrows: Vec<VirtualRow> = Vec::with_capacity(groups.len() * 2 + 8);
            let mut y = 0.0f32;
            for (row_idx, g) in groups.iter().enumerate() {
                vrows.push(VirtualRow {
                    y,
                    height: 46.0,
                    kind: VirtualRowKind::Group(row_idx),
                });
                y += 46.0;

                if g.is_expandable() && state.expanded_groups.contains(&g.group_key) {
                    if g.member_exes.len() > 1 {
                        for (member_idx, member_exe) in g.member_exes.iter().enumerate() {
                            if snap.processes.contains_key(member_exe) {
                                vrows.push(VirtualRow {
                                    y,
                                    height: 34.0,
                                    kind: VirtualRowKind::SubExe {
                                        group_idx: row_idx,
                                        member_idx,
                                    },
                                });
                                y += 34.0;
                            }
                        }
                    } else if let Some(only) =
                        g.member_exes.first().and_then(|k| snap.processes.get(k))
                    {
                        for child_idx in 0..only.children.len() {
                            vrows.push(VirtualRow {
                                y,
                                height: 28.0,
                                kind: VirtualRowKind::SubPid {
                                    group_idx: row_idx,
                                    child_idx,
                                },
                            });
                            y += 28.0;
                        }
                    }
                }

                if pinned_visible_count > 0
                    && row_idx + 1 == pinned_visible_count
                    && row_idx + 1 < groups.len()
                {
                    vrows.push(VirtualRow {
                        y,
                        height: 22.0,
                        kind: VirtualRowKind::PinnedBand,
                    });
                    y += 22.0;
                } else {
                    vrows.push(VirtualRow {
                        y,
                        height: 1.0,
                        kind: VirtualRowKind::Hairline,
                    });
                    y += 1.0;
                }
            }
            let total_h = y;

            let popup_open = egui::Popup::is_any_open(ui.ctx());
            let scroll_h = (list_h - 33.0).max(110.0);
            let col_weights = state.col_weights;
            let mut toggle_expand_key: Option<String> = None;
            let mut next_selected: Option<String> = None;

            egui::ScrollArea::vertical()
                .id_salt("geist_process_list")
                .vscroll(!popup_open)
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let content_w = ui.available_width();
                    let min_y = (viewport.min.y - 48.0).max(0.0);
                    let max_y = viewport.max.y + 48.0;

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
                                let is_selected = state.selected_exe.as_deref().is_some_and(
                                    |sel| g.member_exes.iter().any(|exe| exe == sel),
                                );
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
                                    Vec2::new(ui.available_width(), 22.0),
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

/// Band 1: Geist 顶部通透 Hero 脉搏带（左侧分层大读数 + 物理网卡/代理摘要，右侧宽幅平滑波形）。
fn draw_hero_pulse_strip(ui: &mut egui::Ui, snap: &Snapshot, p: &Palette) {
    egui::Frame::NONE
        .fill(p.bg_canvas)
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            let full_w = ui.available_width();
            ui.set_width(full_w);
            let left_w = if full_w < 960.0 { 295.0 } else { 340.0 };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;

                // 左侧：大字号读数 + 安静网卡/代理单行摘要
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 72.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;

                        // 三组主读数：下载（大主数） | 上传（次大数） | 本次累计（同一 LayoutJob 严格排版基线对齐）
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 24.0;

                            let (d_num, d_unit) = format_rate_parts(snap.total_down_rate);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(tr!(HeroDownload)).size(10.5).color(p.text_muted));
                                ui.allocate_ui_with_layout(
                                    Vec2::new(106.0, 25.0),
                                    Layout::left_to_right(Align::BOTTOM),
                                    |ui| {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.append(
                                            &d_num,
                                            0.0,
                                            egui::TextFormat {
                                                font_id: egui::FontId::monospace(21.0),
                                                color: if snap.total_down_rate > 0 {
                                                    p.text_primary
                                                } else {
                                                    p.text_muted
                                                },
                                                valign: Align::BOTTOM,
                                                ..Default::default()
                                            },
                                        );
                                        job.append(
                                            &format!(" {d_unit}"),
                                            0.0,
                                            egui::TextFormat {
                                                font_id: egui::FontId::monospace(11.0),
                                                color: p.down,
                                                valign: Align::BOTTOM,
                                                ..Default::default()
                                            },
                                        );
                                        ui.label(job);
                                    },
                                );
                            });

                            let (u_num, u_unit) = format_rate_parts(snap.total_up_rate);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(tr!(HeroUpload)).size(10.5).color(p.text_muted));
                                ui.allocate_ui_with_layout(
                                    Vec2::new(90.0, 25.0),
                                    Layout::left_to_right(Align::BOTTOM),
                                    |ui| {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.append(
                                            &u_num,
                                            0.0,
                                            egui::TextFormat {
                                                font_id: egui::FontId::monospace(16.5),
                                                color: if snap.total_up_rate > 0 {
                                                    p.text_secondary
                                                } else {
                                                    p.text_muted
                                                },
                                                valign: Align::BOTTOM,
                                                ..Default::default()
                                            },
                                        );
                                        job.append(
                                            &format!(" {u_unit}"),
                                            0.0,
                                            egui::TextFormat {
                                                font_id: egui::FontId::monospace(10.5),
                                                color: p.up,
                                                valign: Align::BOTTOM,
                                                ..Default::default()
                                            },
                                        );
                                        ui.label(job);
                                    },
                                );
                            });

                            let session_sum = snap
                                .session_total_down
                                .saturating_add(snap.session_total_up);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(
                                    RichText::new(tr!(StatusSessionTotal))
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
                                ui.allocate_ui_with_layout(
                                    Vec2::new(84.0, 25.0),
                                    Layout::left_to_right(Align::BOTTOM),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format_bytes(session_sum))
                                                .monospace()
                                                .size(14.0)
                                                .color(p.text_secondary),
                                        );
                                    },
                                );
                            });
                        });

                        // 底部安静单行：物理出口网卡 + 代理 / TUN / 计费态（悬停展开完整网卡明细卡）
                        let summary_resp = ui
                            .horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if let Some(hw) = snap
                                    .adapters
                                    .iter()
                                    .find(|a| a.is_hardware && a.kind.is_physical())
                                    .or_else(|| snap.adapters.first())
                                {
                                    let speed_s = format_link_speed(hw.link_speed_bps);
                                    let lbl = if speed_s.is_empty() {
                                        hw.name.clone()
                                    } else {
                                        format!("{} · {speed_s}", hw.name)
                                    };
                                    tiny_dot(ui, p.down);
                                    ui.label(RichText::new(lbl).size(11.0).color(p.text_secondary));
                                }

                                if let Some(ref proxy) = snap.system_proxy_server {
                                    ui.label(RichText::new("/").size(10.5).color(p.text_muted));
                                    tiny_dot(ui, p.warn_accent);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{} {proxy}", tr!(RouteLocalProxy)))
                                                .monospace()
                                                .size(10.5)
                                                .color(p.text_secondary),
                                        )
                                        .truncate(),
                                    );
                                } else if snap.has_tun_adapter {
                                    ui.label(RichText::new("/").size(10.5).color(p.text_muted));
                                    tiny_dot(ui, p.up);
                                    ui.label(RichText::new(tr!(RouteTun)).size(11.0).color(p.text_secondary));
                                }

                                if snap.is_metered {
                                    ui.label(RichText::new("/").size(10.5).color(p.text_muted));
                                    tiny_dot(ui, p.warn_accent);
                                    ui.label(
                                        RichText::new(tr!(HeaderMeteredBadge))
                                            .size(10.5)
                                            .color(p.warn),
                                    );
                                }
                            })
                            .response;

                        summary_resp.on_hover_ui(|ui| {
                            render_adapters_hover_card(ui, snap, p);
                        });
                    },
                );

                // 右侧：宽幅通透实时脉搏波形
                draw_hero_pulse_chart(
                    ui,
                    &snap.global_down_history,
                    &snap.global_up_history,
                    72.0,
                    p,
                );
            });
        });
}

fn render_adapters_hover_card(ui: &mut egui::Ui, snap: &Snapshot, p: &Palette) {
    ui.set_min_width(275.0);
    ui.label(
        RichText::new(tr!(HeaderAdaptersTitle))
            .strong()
            .size(11.5)
            .color(p.text_primary),
    );
    ui.add_space(5.0);
    for ad in snap.adapters.iter().take(6) {
        ui.horizontal(|ui| {
            let kind_lbl = adapter_kind_short(ad.kind);
            ui.label(
                RichText::new(format!("{} ({kind_lbl})", ad.name))
                    .size(11.0)
                    .color(if ad.is_hardware {
                        p.text_primary
                    } else {
                        p.text_secondary
                    }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "↓ {} · ↑ {}",
                        format_rate(ad.down_rate),
                        format_rate(ad.up_rate)
                    ))
                    .monospace()
                    .size(10.5)
                    .color(p.text_secondary),
                );
            });
        });
        let mut sub = Vec::new();
        if !ad.description.is_empty() && ad.description != ad.name {
            sub.push(ad.description.clone());
        }
        let spd = format_link_speed(ad.link_speed_bps);
        if !spd.is_empty() {
            sub.push(spd);
        }
        if !sub.is_empty() {
            ui.label(RichText::new(sub.join(" · ")).size(9.8).color(p.text_muted));
        }
        if ad.in_errors + ad.out_errors + ad.in_discards + ad.out_discards > 0 {
            ui.label(
                RichText::new(trf!(
                    HeaderNicErrors,
                    err = ad.in_errors + ad.out_errors,
                    disc = ad.in_discards + ad.out_discards
                ))
                .size(10.0)
                .color(p.warn),
            );
        }
        ui.add_space(3.0);
    }
    if let Some(ref proxy) = snap.system_proxy_server {
        ui.label(
            RichText::new(trf!(HeaderSystemProxy, addr = proxy))
                .monospace()
                .size(10.5)
                .color(p.accent),
        );
    }
    if snap.has_tun_adapter {
        ui.label(RichText::new(tr!(HeaderTunActive)).size(10.5).color(p.up));
    }
}

/// Band 2: 一体化极简筛选条（内联无框搜索 + 纯文字筛选标签 + 网卡下拉 + 按应用分组）。
fn draw_filter_strip(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    snap: &Snapshot,
    shown_count: usize,
    all_groups_count: usize,
    has_active_filter: bool,
    p: &Palette,
) {
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .inner_margin(egui::Margin::symmetric(20, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                // 内联无重边框搜索区
                let (icon_r, _) = ui.allocate_exact_size(Vec2::new(14.0, 18.0), Sense::hover());
                paint_search_icon(ui.painter(), icon_r.center(), p.text_muted);

                let search_w = if ui.available_width() < 920.0 { 154.0 } else { 196.0 };
                ui.add(
                    egui::TextEdit::singleline(&mut state.search)
                        .frame(egui::Frame::NONE)
                        .desired_width(search_w)
                        .hint_text(tr!(SearchPlaceholder)),
                );
                if !state.search.is_empty() {
                    let clear = ui.add(
                        egui::Button::new(RichText::new("×").size(13.0).color(p.text_muted))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(Vec2::new(16.0, 16.0)),
                    );
                    if clear.clicked() {
                        state.search.clear();
                    }
                }

                ui.add_space(4.0);
                v_divider(ui, 14.0, p.border);
                ui.add_space(4.0);

                // 纯文字 Geist 筛选标签
                if geist_filter_tab(
                    ui,
                    state.filter == FilterMode::All,
                    tr!(FilterAll),
                    Some(all_groups_count),
                    p,
                ) {
                    state.filter = FilterMode::All;
                }
                if geist_filter_tab(
                    ui,
                    state.filter == FilterMode::ActiveOnly,
                    tr!(FilterActive),
                    None,
                    p,
                ) {
                    state.filter = FilterMode::ActiveOnly;
                }
                if geist_filter_tab(
                    ui,
                    state.filter == FilterMode::ProxyOnly,
                    tr!(FilterProxy),
                    None,
                    p,
                ) {
                    state.filter = FilterMode::ProxyOnly;
                }
                if geist_filter_tab(
                    ui,
                    state.filter == FilterMode::ControlledOnly,
                    tr!(FilterControlled),
                    None,
                    p,
                ) {
                    state.filter = FilterMode::ControlledOnly;
                }

                // 右侧：网卡切换 + 计数 + 按应用分组
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    toggle_pill(ui, &mut state.group_by_app, tr!(GroupAppsToggle), p);

                    v_divider(ui, 14.0, p.border);

                    draw_adapter_picker(ui, state, snap, p);

                    if has_active_filter {
                        ui.label(
                            RichText::new(trf!(
                                ProcessCountSummary,
                                shown = shown_count,
                                total = all_groups_count
                            ))
                            .size(11.0)
                            .color(p.text_muted),
                        );
                    }
                });
            });
        });
}

struct GroupRowResult {
    select: bool,
    toggle_expand: bool,
    action: Option<MonitorAction>,
}

#[allow(clippy::too_many_arguments)]
fn draw_group_row(
    ui: &mut egui::Ui,
    g: &DisplayGroup,
    snap: &Snapshot,
    icons: &mut IconCache,
    p: &Palette,
    col_weights: &[f32; 7],
    expanded: bool,
    is_selected: bool,
    is_pinned: bool,
    popup_open: bool,
) -> GroupRowResult {
    let mut res = GroupRowResult {
        select: false,
        toggle_expand: false,
        action: None,
    };

    let row_w = ui.available_width();
    let row_h = 46.0;
    let (row_rect, row_sense) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
    if !popup_open && row_sense.clicked() {
        res.select = true;
    }

    // 严格遵守层级遮挡与弹窗互斥：下拉菜单打开时不穿透高亮背后列表行
    let hovered = !popup_open && (row_sense.hovered() || ui.rect_contains_pointer(row_rect));

    let bg = if is_selected {
        p.bg_selected
    } else if hovered {
        p.bg_hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(row_rect, 0.0, bg);
    }
    if is_selected {
        let bar = Rect::from_min_max(
            Pos2::new(row_rect.left(), row_rect.top()),
            Pos2::new(row_rect.left() + 2.5, row_rect.bottom()),
        );
        ui.painter().rect_filled(bar, 0.0, p.text_primary);
    }

    let cols = ColLayout::compute(row_rect, col_weights);
    let primary_rule = snap.rules.get(&g.primary_exe);
    let primary_proc = snap.processes.get(&g.primary_exe);

    // Col 0: 展开箭头 + 真实程序图标 + 友好软件名 + 安静单行副标题（零彩色药丸堆砌）
    paint_cell_left(ui, cols.rect(row_rect, 0), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;

        let (chev_rect, chev_resp) = ui.allocate_exact_size(Vec2::new(16.0, 20.0), Sense::click());
        if g.is_expandable() {
            if chev_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(chev_rect, 4.0, p.bg_elevated);
            }
            draw_chevron(
                ui.painter(),
                chev_rect.center(),
                if expanded { ChevronDir::Down } else { ChevronDir::Right },
                p.text_muted,
            );
            if chev_resp.clicked() {
                res.toggle_expand = true;
            }
        }

        let tex = icons.app_texture(ui.ctx(), &g.primary_exe);
        ui.add(egui::Image::new((tex.id(), Vec2::splat(20.0))).corner_radius(5.0));

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.5;
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let lbl = ui.add(
                    egui::Label::new(
                        RichText::new(&g.title)
                            .strong()
                            .size(12.5)
                            .color(p.text_primary),
                    )
                    .truncate()
                    .sense(Sense::click()),
                );
                if lbl.clicked() {
                    res.select = true;
                }
                if g.child_count > 1 {
                    ui.label(
                        RichText::new(g.child_count.to_string())
                            .monospace()
                            .size(10.5)
                            .color(p.text_muted),
                    );
                }
            });
            let hover_hint = if g.primary_exe == UNKNOWN_EXE {
                tr!(UnattributedTooltip)
            } else {
                g.primary_exe.as_str()
            };
            ui.add(
                egui::Label::new(RichText::new(&g.subtitle).size(10.8).color(p.text_muted))
                    .truncate(),
            )
            .on_hover_text(hover_hint);
        });
    });

    // Col 1: 出口与路由（5.5px 语义圆点 + 干净单行文字，按列宽自然省略，悬浮可看全称）
    paint_cell_left(ui, cols.rect(row_rect, 1), |ui| {
        if let Some((dot, text)) = format_group_route_nic(g, p) {
            status_dot_label(ui, dot, &text, p.text_secondary).on_hover_text(&text);
        } else {
            ui.label(RichText::new("—").size(11.5).color(p.text_muted));
        }
    });

    // Col 2: 下载速率（活跃行高对比，静默行退为极淡灰）
    paint_cell_right(ui, cols.rect(row_rect, 2), |ui| {
        let active = g.down_rate > 0;
        let text = RichText::new(format_rate(g.down_rate))
            .monospace()
            .size(12.0)
            .color(if active { p.down } else { p.text_muted });
        ui.label(if active { text.strong() } else { text });
    });

    // Col 3: 上传速率
    paint_cell_right(ui, cols.rect(row_rect, 3), |ui| {
        let active = g.up_rate > 0;
        let text = RichText::new(format_rate(g.up_rate))
            .monospace()
            .size(12.0)
            .color(if active { p.up } else { p.text_muted });
        ui.label(if active { text.strong() } else { text });
    });

    // Col 4: 本次总开销
    paint_cell_right(ui, cols.rect(row_rect, 4), |ui| {
        let total = g.session_total();
        ui.label(
            RichText::new(format_bytes(total))
                .monospace()
                .size(12.0)
                .color(if total > 0 { p.text_secondary } else { p.text_muted }),
        )
        .on_hover_text(format!(
            "↓ {}   ↑ {}",
            format_bytes(g.session_down),
            format_bytes(g.session_up)
        ));
    });

    // Col 5: 管控状态
    paint_cell_left(ui, cols.rect(row_rect, 5), |ui| {
        render_policy_cell(ui, primary_proc, primary_rule, p);
    });

    // Col 6: 极简悬停显现文字操作（消除满屏灰色按钮边框墙）
    let has_rule = primary_rule.is_some_and(|r| r.has_any_control());
    let is_blocked = primary_rule.is_some_and(|r| r.enabled && r.blocked);
    let emphasize = hovered || is_selected || is_blocked || has_rule || is_pinned;

    paint_cell_right(ui, cols.rect(row_rect, 6), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if is_controllable(&g.primary_exe) {
            if is_blocked {
                let unblock_btn = egui::Button::new(
                    RichText::new(tr!(BtnUnblock)).size(11.0).color(Color32::WHITE).strong(),
                )
                .fill(p.danger)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(5))
                .min_size(Vec2::new(40.0, 22.0));
                if ui.add(unblock_btn).clicked() {
                    res.action = Some(MonitorAction::RequestBlockToggle {
                        exe_path: g.primary_exe.clone(),
                        app_name: g.title.clone(),
                        blocked: false,
                    });
                }
            } else {
                let blk_col = if hovered || is_selected {
                    p.text_secondary
                } else {
                    p.text_muted
                };
                if ghost_text_action(ui, tr!(BtnBlock), blk_col, p.danger, p.danger_bg) {
                    res.action = Some(MonitorAction::RequestBlockToggle {
                        exe_path: g.primary_exe.clone(),
                        app_name: g.title.clone(),
                        blocked: true,
                    });
                }
            }

            let lim_col = if has_rule {
                p.accent
            } else if emphasize {
                p.text_primary
            } else {
                p.text_muted
            };
            if ghost_text_action(ui, tr!(BtnLimit), lim_col, p.text_primary, p.bg_elevated) {
                res.action = Some(MonitorAction::OpenRuleModal {
                    exe_path: g.primary_exe.clone(),
                    app_name: g.title.clone(),
                });
            }
        } else {
            ui.label(RichText::new("—").color(p.text_muted))
                .on_hover_text(tr!(UnattributedTooltip));
        }

        // 图钉置顶（悬停或已置顶时显现）
        let (pin_r, pin_resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
        if pin_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(pin_r, 5.0, p.bg_elevated);
        }
        if is_pinned || hovered || is_selected {
            paint_pin_icon(
                ui.painter(),
                pin_r.center(),
                is_pinned,
                if is_pinned || pin_resp.hovered() {
                    p.text_primary
                } else {
                    p.text_muted
                },
            );
        }
        if pin_resp.clicked() {
            res.action = Some(MonitorAction::TogglePin(g.pin_key.clone()));
        }
        pin_resp.on_hover_text(if is_pinned { tr!(TooltipUnpin) } else { tr!(TooltipPin) });
    });

    res
}

fn ghost_text_action(
    ui: &mut egui::Ui,
    label: &str,
    fg: Color32,
    hover_fg: Color32,
    hover_bg: Color32,
) -> bool {
    let font = egui::FontId::proportional(11.5);
    let measure = ui.painter().layout_no_wrap(label.to_string(), font.clone(), fg);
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

enum SubRowEvent {
    Select(String),
    Action(MonitorAction),
}

fn draw_sub_exe_row(
    ui: &mut egui::Ui,
    m: &ProcessStats,
    rule: Option<&AppRule>,
    p: &Palette,
    col_weights: &[f32; 7],
    is_selected: bool,
) -> Option<SubRowEvent> {
    let mut evt = None;
    let popup_open = egui::Popup::is_any_open(ui.ctx());
    let (row_rect, sense) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
    if !popup_open && sense.clicked() {
        evt = Some(SubRowEvent::Select(m.exe_path.clone()));
    }
    ui.painter().rect_filled(
        row_rect,
        0.0,
        if is_selected { p.bg_selected } else { p.bg_row_alt },
    );

    let cols = ColLayout::compute(row_rect, col_weights);

    paint_cell_left(ui, cols.rect(row_rect, 0), |ui| {
        ui.add_space(44.0);
        ui.add(
            egui::Label::new(
                RichText::new(format!("{}  (PID {})", compact_path(&m.exe_path), m.pid))
                    .size(11.0)
                    .color(p.text_secondary),
            )
            .truncate(),
        )
        .on_hover_text(&m.exe_path);
    });
    paint_cell_left(ui, cols.rect(row_rect, 1), |ui| {
        if let Some((dot, text)) = format_proc_route_nic(m, p) {
            status_dot_label(ui, dot, &text, p.text_muted).on_hover_text(&text);
        }
    });
    paint_cell_right(ui, cols.rect(row_rect, 2), |ui| {
        ui.label(
            RichText::new(format_rate(m.down_rate))
                .monospace()
                .size(11.0)
                .color(if m.down_rate > 0 { p.down } else { p.text_muted }),
        );
    });
    paint_cell_right(ui, cols.rect(row_rect, 3), |ui| {
        ui.label(
            RichText::new(format_rate(m.up_rate))
                .monospace()
                .size(11.0)
                .color(if m.up_rate > 0 { p.up } else { p.text_muted }),
        );
    });
    paint_cell_right(ui, cols.rect(row_rect, 4), |ui| {
        ui.label(
            RichText::new(format_bytes(m.session_total()))
                .monospace()
                .size(11.0)
                .color(p.text_muted),
        );
    });
    paint_cell_left(ui, cols.rect(row_rect, 5), |ui| {
        render_policy_cell(ui, Some(m), rule, p);
    });
    paint_cell_right(ui, cols.rect(row_rect, 6), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if is_controllable(&m.exe_path) {
            let is_blocked = rule.is_some_and(|r| r.enabled && r.blocked);
            if ghost_text_action(
                ui,
                if is_blocked { tr!(BtnUnblock) } else { tr!(BtnBlock) },
                p.text_muted,
                p.danger,
                p.danger_bg,
            ) {
                evt = Some(SubRowEvent::Action(MonitorAction::RequestBlockToggle {
                    exe_path: m.exe_path.clone(),
                    app_name: m.display_title.clone(),
                    blocked: !is_blocked,
                }));
            }
            if ghost_text_action(ui, tr!(BtnLimit), p.text_muted, p.text_primary, p.bg_elevated) {
                evt = Some(SubRowEvent::Action(MonitorAction::OpenRuleModal {
                    exe_path: m.exe_path.clone(),
                    app_name: m.display_title.clone(),
                }));
            }
        }
    });

    evt
}

fn draw_sub_pid_row(ui: &mut egui::Ui, c: &ChildPidStats, p: &Palette, col_weights: &[f32; 7]) {
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
    ui.painter().rect_filled(row_rect, 0.0, p.bg_row_alt);
    let cols = ColLayout::compute(row_rect, col_weights);

    paint_cell_left(ui, cols.rect(row_rect, 0), |ui| {
        ui.add_space(46.0);
        let dot = if c.down_rate + c.up_rate > 0 { p.down } else { p.text_muted };
        tiny_dot(ui, dot);
        let base_lbl = trf!(ChildPidLabel, pid = c.pid, conns = c.connection_count);
        let display_lbl = if let Some(ref svc) = c.service_name {
            format!("{base_lbl} · {svc}")
        } else if let Some(args) = c.command_line.as_deref().and_then(compact_cmdline_args) {
            format!("{base_lbl} · {args}")
        } else {
            base_lbl
        };
        let lbl_resp = ui.add(
            egui::Label::new(RichText::new(display_lbl).size(11.0).color(p.text_secondary))
                .truncate(),
        );
        if let Some(ref cmd) = c.command_line {
            lbl_resp.on_hover_text(cmd);
        }
    });
    paint_cell_right(ui, cols.rect(row_rect, 2), |ui| {
        ui.label(
            RichText::new(format_rate(c.down_rate))
                .monospace()
                .size(11.0)
                .color(if c.down_rate > 0 { p.down } else { p.text_muted }),
        );
    });
    paint_cell_right(ui, cols.rect(row_rect, 3), |ui| {
        ui.label(
            RichText::new(format_rate(c.up_rate))
                .monospace()
                .size(11.0)
                .color(if c.up_rate > 0 { p.up } else { p.text_muted }),
        );
    });
    paint_cell_right(ui, cols.rect(row_rect, 4), |ui| {
        ui.label(
            RichText::new(format_bytes(c.session_total()))
                .monospace()
                .size(11.0)
                .color(p.text_muted),
        );
    });
}

fn sortable_header(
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
            Pos2::new((rect.left() + hit_w).min(rect.right()), rect.bottom() - pad_y),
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

    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_col);
    let text_y = hit_rect.center().y - galley.size().y * 0.5;

    if right_aligned {
        let text_x = (hit_rect.right() - pad_x - arrow_w - galley.size().x).max(hit_rect.left() + 2.0);
        ui.painter().galley(Pos2::new(text_x, text_y), galley, text_col);
        if active {
            let ax = hit_rect.right() - pad_x - 4.0;
            draw_chevron(
                ui.painter(),
                Pos2::new(ax, hit_rect.center().y),
                if desc { ChevronDir::Down } else { ChevronDir::Up },
                p.text_primary,
            );
        }
    } else {
        let text_x = hit_rect.left() + pad_x;
        ui.painter().galley(Pos2::new(text_x, text_y), galley, text_col);
        if active {
            let ax = text_x + text_w + 7.0;
            if ax + 5.0 <= hit_rect.right() {
                draw_chevron(
                    ui.painter(),
                    Pos2::new(ax, hit_rect.center().y),
                    if desc { ChevronDir::Down } else { ChevronDir::Up },
                    p.text_primary,
                );
            }
        }
    }

    resp.clicked()
}

fn render_policy_cell(
    ui: &mut egui::Ui,
    proc_s: Option<&ProcessStats>,
    rule: Option<&AppRule>,
    p: &Palette,
) {
    if let Some(q) = proc_s.and_then(|ps| ps.quota_status.as_ref())
        && q.exceeded
    {
        let (label, col) = match q.action {
            QuotaAction::Block => (tr!(StatusQuotaBlocked), p.danger),
            QuotaAction::Throttle { .. } => (tr!(StatusQuotaThrottled), p.warn),
            QuotaAction::AlertOnly => (tr!(StatusQuotaAlert), p.warn),
        };
        status_dot_label(ui, col, label, col);
        return;
    }

    let Some(r) = rule else {
        ui.label(RichText::new(tr!(StatusUnlimited)).size(11.5).color(p.text_muted));
        return;
    };
    if !r.has_any_control() {
        ui.label(RichText::new(tr!(StatusUnlimited)).size(11.5).color(p.text_muted));
        return;
    }

    let summary = if r.blocked {
        tr!(StatusBlocked).to_string()
    } else {
        let mut parts = Vec::new();
        if let Some(d) = r.down_limit {
            parts.push(format!("↓{}", format_rate_compact(d)));
        }
        if let Some(u) = r.up_limit {
            parts.push(format!("↑{}", format_rate_compact(u)));
        }
        if let Some(q) = proc_s.and_then(|ps| ps.quota_status.as_ref()) {
            parts.push(format!("{:.0}%", (q.ratio() * 100.0).min(999.0)));
        }
        if parts.is_empty() {
            tr!(StatusUnlimited).to_string()
        } else {
            parts.join(" ")
        }
    };

    let full_tip = if r.blocked {
        tr!(StatusBlocked).to_string()
    } else {
        let mut tip_parts = Vec::new();
        if let Some(d) = r.down_limit {
            tip_parts.push(format!("↓ {}", format_rate(d)));
        }
        if let Some(u) = r.up_limit {
            tip_parts.push(format!("↑ {}", format_rate(u)));
        }
        if let Some(q) = proc_s.and_then(|ps| ps.quota_status.as_ref()) {
            tip_parts.push(format!(
                "{} / {} ({:.0}%)",
                format_bytes(q.used_bytes),
                format_bytes(q.limit_bytes),
                (q.ratio() * 100.0).min(999.0)
            ));
        }
        tip_parts.join(" · ")
    };

    if !r.enabled {
        let resp = ui.label(
            RichText::new(trf!(StatusRulePaused, summary = summary))
                .size(11.0)
                .color(p.text_muted),
        );
        if !full_tip.is_empty() {
            resp.on_hover_text(full_tip);
        }
    } else if r.blocked {
        status_dot_label(ui, p.danger, &summary, p.danger);
    } else {
        let resp = status_dot_label(ui, p.accent, &summary, p.accent);
        if !full_tip.is_empty() {
            resp.on_hover_text(full_tip);
        }
    }
}

/// 表格窄列专用紧凑速率格式（如 `10M`、`500K`、`1.5M`），防止双向限速+配额在管控状态列截断。
fn format_rate_compact(bps: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let v = bps as f64;
    let fmt_num = |n: f64| -> String {
        if (n - n.round()).abs() < 0.05 {
            format!("{:.0}", n.round())
        } else {
            format!("{n:.1}")
        }
    };
    if v >= GB {
        format!("{}G", fmt_num(v / GB))
    } else if v >= MB {
        format!("{}M", fmt_num(v / MB))
    } else if v >= KB {
        format!("{}K", fmt_num(v / KB))
    } else {
        format!("{bps}B")
    }
}

/// Band 4: 齐边底栏与按需展开 Geist 详情抽屉（无外框套壳，1px 极细线分隔）。
fn draw_bottom_bar(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    selected: Option<&ProcessStats>,
    snap: &Snapshot,
    icons: &mut IconCache,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;

    full_hairline(ui, p.border);

    let Some(proc_s) = selected else {
        egui::Frame::NONE
            .fill(p.bg_table_header)
            .inner_margin(egui::Margin::symmetric(20, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(tr!(DetailNoSelection)).size(11.5).color(p.text_muted));
            });
        return None;
    };

    let filtered_conns: Vec<&ConnectionInfo> = proc_s
        .connections
        .iter()
        .filter(|c| {
            if state.hide_loopback && c.route == TrafficRoute::Loopback {
                return false;
            }
            if state.hide_multicast && c.route == TrafficRoute::Multicast {
                return false;
            }
            true
        })
        .collect();

    let rule = snap.rules.get(&proc_s.exe_path);

    if state.connections_open {
        egui::Frame::NONE
            .fill(p.bg_table_header)
            .inner_margin(egui::Margin::symmetric(20, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(216.0);
                ui.set_max_height(216.0);

                let left_w = (ui.available_width() * 0.27).clamp(240.0, 295.0);
                ui.horizontal_top(|ui| {
                    // 左侧进程检验卡
                    ui.allocate_ui(Vec2::new(left_w, 212.0), |ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.horizontal(|ui| {
                                let tex = icons.app_texture(ui.ctx(), &proc_s.exe_path);
                                ui.add(egui::Image::new((tex.id(), Vec2::splat(20.0))).corner_radius(5.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&proc_s.display_title).strong().size(13.0),
                                    )
                                    .truncate(),
                                );
                                if proc_s.pid != 0 {
                                    ui.label(
                                        RichText::new(format!("PID {}", proc_s.pid))
                                            .monospace()
                                            .size(10.5)
                                            .color(p.text_muted),
                                    );
                                }
                            });

                            // 克制签名信息行（异步后台校验，点击大文件不阻塞渲染主线程）
                            match poll_file_signature(ui.ctx(), &proc_s.exe_path) {
                                Some(SignatureStatus::Signed(signer)) => {
                                    let label = trf!(SigSigned, signer = signer);
                                    ui.horizontal(|ui| {
                                        tiny_dot(ui, p.ok);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&label)
                                                    .size(10.5)
                                                    .color(p.text_secondary),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&label);
                                    });
                                }
                                Some(SignatureStatus::Unsigned) => {
                                    ui.horizontal(|ui| {
                                        tiny_dot(ui, p.warn_accent);
                                        ui.label(
                                            RichText::new(tr!(SigUnsigned))
                                                .size(10.5)
                                                .color(p.warn),
                                        );
                                    });
                                }
                                Some(SignatureStatus::Unknown) | None => {}
                            }

                            if proc_s.exe_path == UNKNOWN_EXE {
                                ui.label(
                                    RichText::new(tr!(UnattributedTooltip))
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&proc_s.exe_path)
                                            .monospace()
                                            .size(10.0)
                                            .color(p.text_muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&proc_s.exe_path);
                            }

                            if !proc_s.services.is_empty() {
                                let list = proc_s.services.join(", ");
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(trf!(DetailServicesLabel, list = list))
                                            .size(10.5)
                                            .color(p.accent),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&list);
                            } else if let Some(ref cmd) = proc_s.command_line
                                && let Some(args) = compact_cmdline_args(cmd)
                            {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(trf!(DetailCmdlineLabel, cmd = args))
                                            .monospace()
                                            .size(10.0)
                                            .color(p.text_secondary),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(cmd);
                            }

                            let spark_h = if proc_s.quota_status.is_some() { 26.0 } else { 36.0 };
                            draw_mini_sparkline(ui, &proc_s.down_history, &proc_s.up_history, spark_h, p);

                            // 按路由拆分实时速率（仅存在活跃流量时安静展示一行）
                            let mut split_parts = Vec::new();
                            if proc_s.direct_rate > 0 {
                                split_parts.push(format!(
                                    "{} {}",
                                    tr!(RouteDirect),
                                    format_rate(proc_s.direct_rate)
                                ));
                            }
                            if proc_s.proxy_rate > 0 {
                                split_parts.push(format!(
                                    "{} {}",
                                    tr!(RouteLocalProxy),
                                    format_rate(proc_s.proxy_rate)
                                ));
                            }
                            if proc_s.lan_rate > 0 {
                                split_parts.push(format!(
                                    "{} {}",
                                    tr!(RouteLan),
                                    format_rate(proc_s.lan_rate)
                                ));
                            }
                            if !split_parts.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(split_parts.join("  ·  "))
                                            .monospace()
                                            .size(10.2)
                                            .color(p.text_secondary),
                                    )
                                    .truncate(),
                                );
                            }

                            if let Some(q) = &proc_s.quota_status {
                                let pct = (q.ratio() * 100.0).clamp(0.0, 100.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{} ({}): {} / {}",
                                        tr!(RuleQuotaSection),
                                        period_label(q.period),
                                        format_bytes(q.used_bytes),
                                        format_bytes(q.limit_bytes),
                                    ))
                                    .size(10.5)
                                    .color(if q.exceeded { p.danger } else { p.text_secondary }),
                                );
                                ui.add(
                                    egui::ProgressBar::new(pct / 100.0)
                                        .desired_height(4.0)
                                        .fill(if q.exceeded { p.danger } else { p.text_primary }),
                                );
                            }

                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                if is_controllable(&proc_s.exe_path) {
                                    if geist_primary_button(
                                        ui,
                                        tr!(DetailConfigureRule),
                                        Vec2::new(0.0, 26.0),
                                        p,
                                    )
                                    .clicked()
                                    {
                                        action = Some(MonitorAction::OpenRuleModal {
                                            exe_path: proc_s.exe_path.clone(),
                                            app_name: proc_s.display_title.clone(),
                                        });
                                    }
                                    if rule.is_some_and(|r| r.has_any_control())
                                        && ghost_text_action(
                                            ui,
                                            tr!(DetailClearRule),
                                            p.text_secondary,
                                            p.danger,
                                            p.danger_bg,
                                        )
                                    {
                                        action = Some(MonitorAction::ClearRule(proc_s.exe_path.clone()));
                                    }
                                }
                                if std::path::Path::new(&proc_s.exe_path).exists()
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr!(DetailOpenFolder))
                                                    .size(11.5)
                                                    .color(p.text_secondary),
                                            )
                                            .fill(p.bg_canvas)
                                            .stroke(Stroke::new(1.0, p.border))
                                            .corner_radius(CornerRadius::same(6))
                                            .min_size(Vec2::new(0.0, 26.0)),
                                        )
                                        .clicked()
                                {
                                    let _ = OsCommand::new("explorer.exe")
                                        .args(["/select,", &proc_s.exe_path])
                                        .spawn();
                                }
                            });
                        });
                    });

                    ui.add_space(10.0);
                    v_divider(ui, 208.0, p.border);
                    ui.add_space(10.0);

                    // 右侧 8 列纯净连接明细表
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(trf!(DetailActiveConns, count = filtered_conns.len()))
                                    .strong()
                                    .size(12.0)
                                    .color(p.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                toggle_pill(ui, &mut state.hide_loopback, tr!(HideLoopbackToggle), p);
                                toggle_pill(ui, &mut state.hide_multicast, tr!(HideMulticastToggle), p);
                            });
                        });
                        ui.add_space(6.0);

                        if filtered_conns.is_empty() {
                            ui.add_space(16.0);
                            ui.label(RichText::new(tr!(ConnEmpty)).size(12.0).color(p.text_muted));
                            return;
                        }

                        let table_w = (ui.available_width() - 4.0).max(480.0);
                        let popup_open = egui::Popup::is_any_open(ui.ctx());
                        ui.allocate_ui(Vec2::new(table_w, 184.0), |ui| {
                            TableBuilder::new(ui)
                                .id_salt("geist_conns_table")
                                .vscroll(!popup_open)
                                .striped(false)
                                .cell_layout(Layout::left_to_right(Align::Center))
                                .column(Column::exact(68.0))
                                .column(Column::exact(126.0))
                                .column(Column::remainder().at_least(140.0))
                                .column(Column::exact(52.0))
                                .column(Column::exact(68.0))
                                .column(Column::exact(68.0))
                                .column(Column::exact(64.0))
                                .column(Column::exact(48.0))
                                .header(20.0, |mut h| {
                                    h.col(|ui| {
                                        ui.label(RichText::new(tr!(ConnColProto)).size(10.5).color(p.text_muted));
                                    });
                                    h.col(|ui| {
                                        ui.label(RichText::new(tr!(ConnColRoute)).size(10.5).color(p.text_muted));
                                    });
                                    h.col(|ui| {
                                        ui.label(RichText::new(tr!(ConnColRemote)).size(10.5).color(p.text_muted));
                                    });
                                    h.col(|ui| {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(tr!(ConnColLatency)).size(10.5).color(p.text_muted));
                                        });
                                    });
                                    h.col(|ui| {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(tr!(ConnColDownRate)).size(10.5).color(p.text_muted));
                                        });
                                    });
                                    h.col(|ui| {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(tr!(ConnColUpRate)).size(10.5).color(p.text_muted));
                                        });
                                    });
                                    h.col(|ui| {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new(tr!(ConnColTotal)).size(10.5).color(p.text_muted));
                                        });
                                    });
                                    h.col(|ui| {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            // 右侧预留 12px 避让垂直滚动条
                                            ui.add_space(12.0);
                                            ui.label(RichText::new(tr!(ConnColAction)).size(10.5).color(p.text_muted));
                                        });
                                    });
                                })
                                .body(|body| {
                                    body.rows(22.0, filtered_conns.len(), |mut row| {
                                        let c = filtered_conns[row.index()];
                                        let can_kill = c.protocol == 6
                                            && c.remote.is_some()
                                            && !matches!(
                                                c.tcp_state,
                                                TcpConnState::Listen
                                                    | TcpConnState::TimeWait
                                                    | TcpConnState::Closed
                                            )
                                            && c.route != TrafficRoute::Loopback;

                                        // Col 0: 简洁等宽协议与状态
                                        row.col(|ui| {
                                            let state_s = c.tcp_state.short_label();
                                            let tag = if c.protocol == 6 && !state_s.is_empty() {
                                                format!("TCP·{state_s}")
                                            } else {
                                                c.protocol_label().to_string()
                                            };
                                            ui.label(
                                                RichText::new(tag)
                                                    .monospace()
                                                    .size(10.5)
                                                    .color(p.text_muted),
                                            );
                                        });

                                        // Col 1: 5.5px 语义圆点 + 路由·网卡（按列宽自然省略，悬浮看完整值）
                                        row.col(|ui| {
                                            let dot = route_dot_color(c.route, p);
                                            let r_lbl = route_label(c.route);
                                            let peer = if c.route == TrafficRoute::LocalProxy {
                                                c.proxy_peer.as_deref().map(|s| {
                                                    s.strip_suffix(".exe").unwrap_or(s).to_string()
                                                })
                                            } else if !c.adapter_name.is_empty()
                                                && c.adapter_kind != AdapterKind::Loopback
                                            {
                                                Some(compact_adapter_tag(&c.adapter_name, c.adapter_kind))
                                            } else {
                                                None
                                            };
                                            let combined = match peer {
                                                Some(tail) => format!("{r_lbl} · {tail}"),
                                                None => r_lbl.to_string(),
                                            };
                                            status_dot_label(ui, dot, &combined, p.text_secondary)
                                                .on_hover_text(&combined);
                                        });

                                        // Col 2: 域名优先 + 悬浮详情 + 右键菜单
                                        row.col(|ui| {
                                            let display_remote = format_conn_remote(c);
                                            let has_domain = c.domain.is_some();
                                            let resp = ui.add(
                                                egui::Label::new(
                                                    RichText::new(&display_remote)
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(if has_domain {
                                                            p.text_primary
                                                        } else {
                                                            p.text_secondary
                                                        }),
                                                )
                                                .truncate()
                                                .sense(Sense::click()),
                                            );
                                            resp.on_hover_text(build_conn_tooltip(c)).context_menu(|ui| {
                                                if ui.button(tr!(MenuCopyRemote)).clicked() {
                                                    ui.ctx().copy_text(display_remote.clone());
                                                    ui.close();
                                                }
                                                if can_kill
                                                    && let Some(rem) = c.remote
                                                    && ui
                                                        .button(
                                                            RichText::new(tr!(MenuKillConn))
                                                                .color(p.danger),
                                                        )
                                                        .clicked()
                                                {
                                                    action = Some(MonitorAction::KillConnection {
                                                        protocol: c.protocol,
                                                        local: c.local,
                                                        remote: rem,
                                                    });
                                                    ui.close();
                                                }
                                            });
                                        });

                                        // Col 3: 实时延迟
                                        row.col(|ui| {
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                let has_retrans = c.retrans_pkts > 0;
                                                let text = match c.rtt_ms {
                                                    Some(ms) if has_retrans => format!("{ms}ms!"),
                                                    Some(ms) => format!("{ms}ms"),
                                                    None => "—".to_string(),
                                                };
                                                let color = if c.retrans_pct.is_some_and(|pct| pct >= 2.0) {
                                                    p.danger
                                                } else if has_retrans || c.rtt_ms.is_some_and(|m| m >= 160) {
                                                    p.warn
                                                } else if c.rtt_ms.is_some() {
                                                    p.down
                                                } else {
                                                    p.text_muted
                                                };
                                                let r = ui.label(
                                                    RichText::new(text).monospace().size(10.5).color(color),
                                                );
                                                if c.rtt_ms.is_some() || has_retrans {
                                                    let mut tips = Vec::new();
                                                    if let Some(ms) = c.rtt_ms {
                                                        tips.push(trf!(
                                                            ConnTooltipRtt,
                                                            rtt = ms,
                                                            min = c.min_rtt_ms.unwrap_or(ms)
                                                        ));
                                                    }
                                                    if has_retrans {
                                                        tips.push(trf!(
                                                            ConnTooltipRetrans,
                                                            pkts = c.retrans_pkts,
                                                            pct = format!("{:.1}", c.retrans_pct.unwrap_or(0.0))
                                                        ));
                                                    }
                                                    r.on_hover_text(tips.join("\n"));
                                                }
                                            });
                                        });

                                        // Col 4/5/6: 下载 / 上传 / 累计
                                        row.col(|ui| {
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(
                                                    RichText::new(format_rate(c.down_rate))
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(if c.down_rate > 0 { p.down } else { p.text_muted }),
                                                );
                                            });
                                        });
                                        row.col(|ui| {
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(
                                                    RichText::new(format_rate(c.up_rate))
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(if c.up_rate > 0 { p.up } else { p.text_muted }),
                                                );
                                            });
                                        });
                                        row.col(|ui| {
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(
                                                    RichText::new(format_bytes(c.down_total + c.up_total))
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(p.text_muted),
                                                );
                                            });
                                        });

                                        // Col 7: 强制断开（预留 12px 避让滚动条，悬停红底警示）
                                        row.col(|ui| {
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.add_space(12.0);
                                                if can_kill
                                                    && let Some(rem) = c.remote
                                                {
                                                    let (kr, kresp) = ui.allocate_exact_size(
                                                        Vec2::new(20.0, 18.0),
                                                        Sense::click(),
                                                    );
                                                    if kresp.hovered() {
                                                        ui.ctx().set_cursor_icon(
                                                            egui::CursorIcon::PointingHand,
                                                        );
                                                        ui.painter().rect_filled(
                                                            kr,
                                                            4.0,
                                                            p.danger_bg,
                                                        );
                                                    }
                                                    let fg = if kresp.hovered() {
                                                        p.danger
                                                    } else {
                                                        p.text_muted
                                                    };
                                                    let g = ui.painter().layout_no_wrap(
                                                        "×".to_string(),
                                                        egui::FontId::proportional(13.0),
                                                        fg,
                                                    );
                                                    ui.painter().galley(
                                                        Pos2::new(
                                                            kr.center().x - g.size().x * 0.5,
                                                            kr.center().y - g.size().y * 0.5,
                                                        ),
                                                        g,
                                                        fg,
                                                    );
                                                    if kresp
                                                        .on_hover_text(tr!(TooltipKillConn))
                                                        .clicked()
                                                    {
                                                        action = Some(MonitorAction::KillConnection {
                                                            protocol: c.protocol,
                                                            local: c.local,
                                                            remote: rem,
                                                        });
                                                    }
                                                }
                                            });
                                        });
                                    });
                                });
                        });
                    });
                });
            });
        full_hairline(ui, p.border_subtle);
    }

    // 底部极简齐边速览条（38px）
    egui::Frame::NONE
        .fill(p.bg_table_header)
        .inner_margin(egui::Margin::symmetric(20, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                let tex = icons.app_texture(ui.ctx(), &proc_s.exe_path);
                ui.add(egui::Image::new((tex.id(), Vec2::splat(16.0))).corner_radius(4.0));
                ui.label(RichText::new(&proc_s.display_title).strong().size(12.0));

                let mut preview: Vec<String> = Vec::with_capacity(2);
                for c in filtered_conns.iter().filter(|c| c.remote.is_some()) {
                    let ep = format_conn_remote(c);
                    if !preview.contains(&ep) {
                        preview.push(ep);
                        if preview.len() >= 2 {
                            break;
                        }
                    }
                }
                let preview_text = if preview.is_empty() {
                    tr!(FooterNoRemote).to_string()
                } else {
                    format!("{} {}", tr!(FooterRemotePrefix), preview.join("  ·  "))
                };
                let right_reserve = if is_controllable(&proc_s.exe_path) { 290.0 } else { 125.0 };
                let max_preview_w = (ui.available_width() - right_reserve).max(80.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(max_preview_w, 18.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(preview_text)
                                    .monospace()
                                    .size(11.0)
                                    .color(p.text_muted),
                            )
                            .truncate(),
                        );
                    },
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (chev_r, chev_resp) = ui.allocate_exact_size(Vec2::new(14.0, 20.0), Sense::click());
                    draw_chevron(
                        ui.painter(),
                        chev_r.center(),
                        if state.connections_open { ChevronDir::Down } else { ChevronDir::Up },
                        p.accent,
                    );
                    let toggle_lbl = if state.connections_open {
                        tr!(BtnHideConnections).to_string()
                    } else {
                        trf!(BtnShowConnections, count = filtered_conns.len())
                    };
                    let lbl_resp = ui.add(
                        egui::Button::new(RichText::new(toggle_lbl).size(11.5).color(p.accent).strong())
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    );
                    if chev_resp.hovered() || lbl_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if chev_resp.clicked() || lbl_resp.clicked() {
                        state.connections_open = !state.connections_open;
                    }

                    if is_controllable(&proc_s.exe_path) {
                        v_divider(ui, 14.0, p.border);
                        let cur_down = rule.filter(|r| r.enabled && !r.blocked).and_then(|r| r.down_limit);
                        for (label, lim) in [
                            (tr!(QuickLimitUnlimited), None),
                            ("5M", Some(5 * 1024 * 1024)),
                            ("1M", Some(1024 * 1024)),
                            ("500K", Some(500 * 1024)),
                        ] {
                            let active = cur_down == lim && lim.is_some();
                            let fg = if active { p.accent } else { p.text_secondary };
                            let bg = if active { p.accent_soft } else { Color32::TRANSPARENT };
                            let btn = egui::Button::new(RichText::new(label).monospace().size(10.5).color(fg))
                                .fill(bg)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(4));
                            if ui.add(btn).clicked() {
                                action = Some(MonitorAction::QuickDownLimit {
                                    exe_path: proc_s.exe_path.clone(),
                                    down_limit: lim,
                                });
                            }
                        }
                    }
                });
            });
        });

    action
}

fn build_groups(
    snap: &Snapshot,
    group_by_app: bool,
    show_unattributed: bool,
    query: &str,
    filter: FilterMode,
    adapter_filter: AdapterFilter,
) -> Vec<DisplayGroup> {
    let hw_indices: HashSet<u32> = snap
        .adapters
        .iter()
        .filter(|a| a.is_hardware && a.kind.is_physical())
        .map(|a| a.if_idx)
        .collect();

    let filtered: Vec<&ProcessStats> = snap
        .processes
        .values()
        .filter(|ps| {
            if !show_unattributed && ps.exe_path == UNKNOWN_EXE {
                return false;
            }
            if !query.is_empty() {
                let matches_name = ps.display_title.to_lowercase().contains(query)
                    || ps.name.to_lowercase().contains(query)
                    || ps.exe_path.contains(query)
                    || ps
                        .services
                        .iter()
                        .any(|s| s.to_lowercase().contains(query))
                    || ps
                        .connections
                        .iter()
                        .any(|c| c.domain.as_deref().is_some_and(|d| d.contains(query)));
                if !matches_name {
                    return false;
                }
            }
            let pass_mode = match filter {
                FilterMode::All => true,
                FilterMode::ActiveOnly => ps.total_rate() > 0 || ps.connection_count > 0,
                FilterMode::ProxyOnly => ps.routes_used.iter().any(|r| r.is_proxy()),
                FilterMode::ControlledOnly => snap
                    .rules
                    .get(&ps.exe_path)
                    .is_some_and(|r| r.has_any_control()),
            };
            if !pass_mode {
                return false;
            }
            match adapter_filter {
                AdapterFilter::All => true,
                AdapterFilter::PhysicalOnly => {
                    ps.adapters_used.iter().any(|id| hw_indices.contains(id))
                        || hw_indices.contains(&ps.primary_adapter_idx)
                }
                AdapterFilter::ByIndex(idx) => {
                    ps.primary_adapter_idx == idx || ps.adapters_used.contains(&idx)
                }
            }
        })
        .collect();

    let format_single_sub = |ps: &ProcessStats| -> String {
        let base = if ps.name.eq_ignore_ascii_case(&ps.display_title) {
            format!("{} {}", ps.connection_count, tr!(ColConnections))
        } else {
            format!("{} · {} {}", ps.name, ps.connection_count, tr!(ColConnections))
        };
        if !ps.services.is_empty() {
            let svcs = ps
                .services
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            format!("{base} · {svcs}")
        } else {
            base
        }
    };

    if !group_by_app {
        return filtered
            .into_iter()
            .map(|ps| {
                let policy_rank = compute_policy_rank(ps, snap.rules.get(&ps.exe_path));
                let (primary_route, primary_adapter_name, primary_adapter_kind) =
                    pick_dominant_route_adapter(&[ps]);
                let title_lower = ps.display_title.to_lowercase();
                DisplayGroup {
                    group_key: ps.exe_path.clone(),
                    pin_key: ps.display_title.trim().to_lowercase(),
                    title: ps.display_title.clone(),
                    title_lower,
                    subtitle: format_single_sub(ps),
                    primary_exe: ps.exe_path.clone(),
                    primary_adapter_name,
                    primary_adapter_kind,
                    primary_route,
                    down_rate: ps.down_rate,
                    up_rate: ps.up_rate,
                    session_down: ps.session_down,
                    session_up: ps.session_up,
                    child_count: ps.children.len().max(1),
                    policy_rank,
                    expandable: ps.children.len() > 1,
                    is_pinned: false,
                    member_exes: vec![ps.exe_path.clone()],
                }
            })
            .collect();
    }

    let mut grouped: HashMap<String, Vec<&ProcessStats>> = HashMap::new();
    for ps in filtered {
        let key = ps.display_title.trim().to_lowercase();
        grouped.entry(key).or_default().push(ps);
    }

    grouped
        .into_iter()
        .map(|(group_key, mut members)| {
            members.sort_by(|a, b| {
                b.total_rate()
                    .cmp(&a.total_rate())
                    .then_with(|| b.session_total().cmp(&a.session_total()))
            });
            let primary = members[0];
            let down_rate: u64 = members.iter().map(|m| m.down_rate).sum();
            let up_rate: u64 = members.iter().map(|m| m.up_rate).sum();
            let session_down: u64 = members.iter().map(|m| m.session_down).sum();
            let session_up: u64 = members.iter().map(|m| m.session_up).sum();
            let connection_count: usize = members.iter().map(|m| m.connection_count).sum();

            let child_count = if members.len() > 1 {
                members.len()
            } else {
                primary.children.len().max(1)
            };
            let expandable = members.len() > 1 || primary.children.len() > 1;
            let subtitle = if members.len() > 1 {
                format!(
                    "{} · {} {}",
                    trf!(SubAppsSummary, count = members.len()),
                    connection_count,
                    tr!(ColConnections)
                )
            } else {
                format_single_sub(primary)
            };

            let policy_rank = members
                .iter()
                .map(|m| compute_policy_rank(m, snap.rules.get(&m.exe_path)))
                .max()
                .unwrap_or(0);
            let (primary_route, primary_adapter_name, primary_adapter_kind) =
                pick_dominant_route_adapter(&members);
            let title_lower = primary.display_title.to_lowercase();
            let member_exes = members.iter().map(|m| m.exe_path.clone()).collect();

            DisplayGroup {
                pin_key: group_key.clone(),
                group_key,
                title: primary.display_title.clone(),
                title_lower,
                subtitle,
                primary_exe: primary.exe_path.clone(),
                primary_adapter_name,
                primary_adapter_kind,
                primary_route,
                member_exes,
                down_rate,
                up_rate,
                session_down,
                session_up,
                child_count,
                policy_rank,
                expandable,
                is_pinned: false,
            }
        })
        .collect()
}

fn sort_groups_with_pins(
    groups: &mut [DisplayGroup],
    pinned_apps: &[String],
    sort_by: SortField,
    sort_desc: bool,
) {
    let pin_order: HashMap<&str, usize> = pinned_apps
        .iter()
        .enumerate()
        .map(|(idx, k)| (k.as_str(), idx))
        .collect();
    groups.sort_by(|a, b| {
        let pa = pin_order.get(a.pin_key.as_str()).copied();
        let pb = pin_order.get(b.pin_key.as_str()).copied();
        match (pa, pb) {
            (Some(ia), Some(ib)) => ia
                .cmp(&ib)
                .then_with(|| a.primary_exe.cmp(&b.primary_exe)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => {
                let ord = match sort_by {
                    SortField::Route => route_sort_rank(a.primary_route)
                        .cmp(&route_sort_rank(b.primary_route))
                        .then_with(|| a.primary_adapter_name.cmp(&b.primary_adapter_name))
                        .then_with(|| b.total_rate().cmp(&a.total_rate())),
                    SortField::DownRate => a
                        .down_rate
                        .cmp(&b.down_rate)
                        .then_with(|| a.up_rate.cmp(&b.up_rate))
                        .then_with(|| a.session_total().cmp(&b.session_total())),
                    SortField::UpRate => a
                        .up_rate
                        .cmp(&b.up_rate)
                        .then_with(|| a.down_rate.cmp(&b.down_rate))
                        .then_with(|| a.session_up.cmp(&b.session_up)),
                    SortField::SessionTotal => a.session_total().cmp(&b.session_total()),
                    SortField::Policy => a
                        .policy_rank
                        .cmp(&b.policy_rank)
                        .then_with(|| a.total_rate().cmp(&b.total_rate())),
                    SortField::Name => a.title_lower.cmp(&b.title_lower),
                };
                let directed = if sort_desc { ord.reverse() } else { ord };
                directed.then_with(|| a.title_lower.cmp(&b.title_lower))
            }
        }
    });
}

fn compute_policy_rank(ps: &ProcessStats, rule: Option<&AppRule>) -> u8 {
    if let Some(q) = &ps.quota_status && q.exceeded {
        return match q.action {
            QuotaAction::Block => 4,
            _ => 3,
        };
    }
    match rule {
        Some(r) if r.enabled && r.blocked => 4,
        Some(r) if r.enabled && r.has_any_control() => 2,
        Some(r) if r.has_any_control() => 1,
        _ => 0,
    }
}

fn count_unfiltered_groups(snap: &Snapshot, group_by_app: bool, show_unattributed: bool) -> usize {
    let iter = snap
        .processes
        .values()
        .filter(|ps| show_unattributed || ps.exe_path != UNKNOWN_EXE);
    if !group_by_app {
        return iter.count();
    }
    let unique: HashSet<String> = iter
        .map(|ps| ps.display_title.trim().to_lowercase())
        .collect();
    unique.len()
}

fn route_sort_rank(route: Option<TrafficRoute>) -> u8 {
    match route {
        Some(TrafficRoute::LocalProxy) => 0,
        Some(TrafficRoute::TunProxy) => 1,
        Some(TrafficRoute::Direct) => 2,
        Some(TrafficRoute::Lan) => 3,
        Some(TrafficRoute::Multicast) => 4,
        Some(TrafficRoute::Loopback) => 5,
        None => 6,
    }
}

/// 从同组进程中选出流量权重最高的**同一条主连接**的 `(route, adapter_name, adapter_kind)`，
/// 杜绝把连接 A 的 `TUN` 路由与连接 B 的 `WLAN` 网卡错配成 `TUN · WLAN` 的矛盾展示。
fn pick_dominant_route_adapter(members: &[&ProcessStats]) -> (Option<TrafficRoute>, String, AdapterKind) {
    let best_conn = members
        .iter()
        .flat_map(|m| m.connections.iter())
        .filter(|c| c.route != TrafficRoute::Loopback)
        .max_by_key(|c| {
            let rate = c.down_rate.saturating_add(c.up_rate);
            let total = c.down_total.saturating_add(c.up_total);
            // 活跃速率优先，其次累计流量，最后略偏爱非多播连接
            let non_mcast = if c.route == TrafficRoute::Multicast { 0u64 } else { 1 };
            (rate, total, non_mcast)
        });

    if let Some(cn) = best_conn {
        let nic = if cn.route == TrafficRoute::LocalProxy {
            // 本地代理连接优先显示对端代理内核名（如 verge-mihomo），无则留空，不误标物理网卡
            cn.proxy_peer
                .as_deref()
                .map(|s| s.strip_suffix(".exe").unwrap_or(s).to_string())
                .unwrap_or_default()
        } else {
            cn.adapter_name.clone()
        };
        return (Some(cn.route), nic, cn.adapter_kind);
    }

    let fallback = members.first().copied();
    match fallback {
        Some(m) => (
            m.routes_used.first().copied(),
            m.primary_adapter_name.clone(),
            m.primary_adapter_kind,
        ),
        None => (None, String::new(), AdapterKind::Other),
    }
}

fn format_group_route_nic(g: &DisplayGroup, p: &Palette) -> Option<(Color32, String)> {
    let nic = if g.primary_route == Some(TrafficRoute::LocalProxy) {
        (!g.primary_adapter_name.is_empty()).then(|| g.primary_adapter_name.clone())
    } else if !g.primary_adapter_name.is_empty() && g.primary_adapter_kind != AdapterKind::Loopback {
        Some(compact_adapter_tag(&g.primary_adapter_name, g.primary_adapter_kind))
    } else {
        None
    };
    match (g.primary_route, nic) {
        (Some(route), Some(n)) => Some((route_dot_color(route, p), format!("{} · {n}", route_label(route)))),
        (Some(route), None) => Some((route_dot_color(route, p), route_label(route).to_string())),
        (None, Some(n)) => Some((p.text_muted, n)),
        (None, None) => None,
    }
}

fn format_proc_route_nic(m: &ProcessStats, p: &Palette) -> Option<(Color32, String)> {
    let (route, name, kind) = pick_dominant_route_adapter(&[m]);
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

/// 固定宽高、右对齐锚定、稳定排序的 Geist 网卡选择器（彻底消除 egui ComboBox 宽随速率抖动与滚动跳动）。
fn draw_adapter_picker(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    snap: &Snapshot,
    p: &Palette,
) {
    let trigger_id = ui.make_persistent_id("geist_adapter_picker_btn");
    let popup_id = trigger_id.with("popup");
    let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let is_filtered = state.adapter_filter != AdapterFilter::All;

    let (adapter_label, active_dot) = match state.adapter_filter {
        AdapterFilter::All => (tr!(AdapterFilterAll).to_string(), None),
        AdapterFilter::PhysicalOnly => (tr!(AdapterFilterPhysical).to_string(), Some(p.down)),
        AdapterFilter::ByIndex(idx) => snap
            .adapters
            .iter()
            .find(|a| a.if_idx == idx)
            .map(|a| (a.name.clone(), Some(adapter_dot_color(a, p))))
            .unwrap_or_else(|| (tr!(AdapterFilterAll).to_string(), None)),
    };

    let btn_w = 124.0;
    let btn_h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(btn_w, btn_h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let bg = if is_open || resp.hovered() {
        p.bg_hover
    } else {
        p.bg_canvas
    };
    let stroke_col = if is_open || is_filtered {
        p.text_primary
    } else {
        p.border
    };
    ui.painter().rect_filled(rect, 6.0, bg);
    ui.painter().rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, stroke_col),
        egui::StrokeKind::Inside,
    );

    let mut text_left = rect.left() + 9.0;
    if let Some(dot) = active_dot {
        ui.painter()
            .circle_filled(Pos2::new(text_left + 2.5, rect.center().y), 2.6, dot);
        text_left += 10.0;
    }
    let text_right = rect.right() - 22.0;
    let text_rect = Rect::from_min_max(
        Pos2::new(text_left, rect.top()),
        Pos2::new(text_right.max(text_left + 12.0), rect.bottom()),
    );
    paint_cell_left(ui, text_rect, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(&adapter_label)
                    .size(11.5)
                    .color(if is_filtered || is_open {
                        p.text_primary
                    } else {
                        p.text_secondary
                    }),
            )
            .truncate(),
        );
    });

    draw_chevron(
        ui.painter(),
        Pos2::new(rect.right() - 11.0, rect.center().y),
        if is_open { ChevronDir::Up } else { ChevronDir::Down },
        if is_open { p.text_primary } else { p.text_muted },
    );

    const POPUP_W: f32 = 316.0;
    const ROW_W: f32 = 304.0;
    const ROW_H: f32 = 28.0;

    let popup_frame = egui::Frame::NONE
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 34),
        })
        .inner_margin(egui::Margin::same(6));

    egui::Popup::menu(&resp)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .align_alternatives(&[egui::RectAlign::BOTTOM_END, egui::RectAlign::BOTTOM_START])
        .gap(4.0)
        .width(POPUP_W)
        .frame(popup_frame)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(ROW_W);
            ui.set_max_width(ROW_W);
            ui.spacing_mut().item_spacing.y = 2.0;

            if draw_adapter_simple_row(
                ui,
                ROW_W,
                ROW_H,
                state.adapter_filter == AdapterFilter::All,
                None,
                tr!(AdapterFilterAll),
                p,
            ) {
                state.adapter_filter = AdapterFilter::All;
                ui.close();
            }
            if draw_adapter_simple_row(
                ui,
                ROW_W,
                ROW_H,
                state.adapter_filter == AdapterFilter::PhysicalOnly,
                Some(p.down),
                tr!(AdapterFilterPhysical),
                p,
            ) {
                state.adapter_filter = AdapterFilter::PhysicalOnly;
                ui.close();
            }

            if !snap.adapters.is_empty() {
                ui.add_space(3.0);
                let (sep, _) = ui.allocate_exact_size(Vec2::new(ROW_W, 1.0), Sense::hover());
                ui.painter().rect_filled(sep, 0.0, p.border_subtle);
                ui.add_space(3.0);

                let list_h = (snap.adapters.len() as f32 * (ROW_H + 2.0) - 2.0)
                    .clamp(ROW_H, 280.0);
                egui::ScrollArea::vertical()
                    .id_salt("geist_adapter_picker_scroll")
                    .min_scrolled_height(list_h)
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ROW_W);
                        ui.set_max_width(ROW_W);
                        ui.spacing_mut().item_spacing.y = 2.0;

                        for ad in &snap.adapters {
                            let selected = state.adapter_filter == AdapterFilter::ByIndex(ad.if_idx);
                            if draw_adapter_detail_row(ui, ROW_W, ROW_H, selected, ad, p) {
                                state.adapter_filter = AdapterFilter::ByIndex(ad.if_idx);
                                ui.close();
                            }
                        }
                    });
            }
        });
}

fn draw_adapter_simple_row(
    ui: &mut egui::Ui,
    w: f32,
    h: f32,
    selected: bool,
    dot: Option<Color32>,
    label: &str,
    p: &Palette,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if selected {
        ui.painter().rect_filled(rect, 5.0, p.bg_elevated);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bg_hover);
    }

    let mut x = rect.left() + 10.0;
    if let Some(c) = dot {
        ui.painter().circle_filled(Pos2::new(x + 3.0, rect.center().y), 2.7, c);
        x += 12.0;
    }
    let text_rect = Rect::from_min_max(
        Pos2::new(x, rect.top()),
        Pos2::new(rect.right() - 24.0, rect.bottom()),
    );
    paint_cell_left(ui, text_rect, |ui| {
        let mut rt = RichText::new(label)
            .size(12.0)
            .color(if selected { p.text_primary } else { p.text_secondary });
        if selected {
            rt = rt.strong();
        }
        ui.add(egui::Label::new(rt).truncate());
    });
    if selected {
        paint_check_mark(ui.painter(), Pos2::new(rect.right() - 14.0, rect.center().y), p.text_primary);
    }
    resp.clicked()
}

fn draw_adapter_detail_row(
    ui: &mut egui::Ui,
    w: f32,
    h: f32,
    selected: bool,
    ad: &crate::types::AdapterInfo,
    p: &Palette,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if selected {
        ui.painter().rect_filled(rect, 5.0, p.bg_elevated);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.bg_hover);
    }

    // 固定 3 列几何槽位：左侧圆点+网卡名 | 中右类型标签 | 最右等宽速率（速率变化永不影响弹窗宽度）
    if selected {
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 2.0, rect.top() + 5.0),
            Pos2::new(rect.left() + 4.2, rect.bottom() - 5.0),
        );
        ui.painter().rect_filled(bar, 1.0, p.text_primary);
    }

    let dot_col = adapter_dot_color(ad, p);
    ui.painter()
        .circle_filled(Pos2::new(rect.left() + 13.0, rect.center().y), 2.7, dot_col);

    let rate = ad.down_rate.saturating_add(ad.up_rate);
    let rate_right = rect.right() - 10.0;
    let rate_left = rate_right - 66.0;
    let kind_right = rate_left - 6.0;
    let kind_left = kind_right - 54.0;
    let name_left = rect.left() + 22.0;
    let name_right = kind_left - 6.0;

    paint_cell_left(
        ui,
        Rect::from_min_max(Pos2::new(name_left, rect.top()), Pos2::new(name_right, rect.bottom())),
        |ui| {
            let mut rt = RichText::new(&ad.name)
                .size(11.8)
                .color(if selected { p.text_primary } else { p.text_secondary });
            if selected {
                rt = rt.strong();
            }
            ui.add(egui::Label::new(rt).truncate());
        },
    );

    paint_cell_right(
        ui,
        Rect::from_min_max(Pos2::new(kind_left, rect.top()), Pos2::new(kind_right, rect.bottom())),
        |ui| {
            ui.label(
                RichText::new(adapter_kind_short(ad.kind))
                    .size(10.2)
                    .color(p.text_muted),
            );
        },
    );

    paint_cell_right(
        ui,
        Rect::from_min_max(Pos2::new(rate_left, rect.top()), Pos2::new(rate_right, rect.bottom())),
        |ui| {
            if rate > 0 {
                ui.label(
                    RichText::new(format_rate(rate))
                        .monospace()
                        .size(10.5)
                        .color(if ad.is_hardware { p.down } else { p.text_secondary }),
                );
            } else {
                ui.label(RichText::new("—").monospace().size(10.5).color(p.text_muted));
            }
        },
    );

    let mut tip = ad.name.clone();
    if !ad.description.is_empty() && ad.description != ad.name {
        tip.push('\n');
        tip.push_str(&ad.description);
    }
    let spd = format_link_speed(ad.link_speed_bps);
    if !spd.is_empty() {
        tip.push_str("  ·  ");
        tip.push_str(&spd);
    }
    resp.on_hover_text(tip).clicked()
}

fn adapter_dot_color(ad: &crate::types::AdapterInfo, p: &Palette) -> Color32 {
    if ad.is_hardware && ad.kind.is_physical() {
        p.down
    } else if ad.kind == AdapterKind::TunVpn {
        p.up
    } else {
        p.text_muted
    }
}

fn paint_check_mark(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.line_segment(
        [center + Vec2::new(-3.6, 0.2), center + Vec2::new(-1.0, 2.8)],
        stroke,
    );
    painter.line_segment(
        [center + Vec2::new(-1.0, 2.8), center + Vec2::new(3.8, -2.8)],
        stroke,
    );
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

fn format_link_speed(bps: u64) -> String {
    if bps < 1_000_000 {
        return String::new();
    }
    let mbps = bps / 1_000_000;
    if mbps >= 1000 && mbps.is_multiple_of(1000) {
        format!("{} Gbps", mbps / 1000)
    } else if mbps >= 1000 {
        format!("{:.1} Gbps", mbps as f64 / 1000.0)
    } else {
        format!("{mbps} Mbps")
    }
}

fn format_conn_remote(c: &ConnectionInfo) -> String {
    match (&c.domain, c.remote) {
        (Some(dom), Some(rem)) => format!("{dom}:{}", rem.port()),
        (Some(dom), None) => dom.clone(),
        (None, Some(rem)) => rem.to_string(),
        (None, None) => "*".to_string(),
    }
}

fn build_conn_tooltip(c: &ConnectionInfo) -> String {
    let mut lines = Vec::new();
    if let Some(ref dom) = c.domain {
        lines.push(trf!(ConnTooltipDomain, domain = dom));
    }
    if let Some(rem) = c.remote {
        lines.push(trf!(ConnTooltipRemoteIp, addr = rem));
    }
    lines.push(trf!(ConnTooltipLocal, addr = c.local));
    if !c.adapter_name.is_empty() {
        lines.push(trf!(ConnTooltipAdapter, name = c.adapter_name));
    }
    if let Some(ref peer) = c.proxy_peer {
        lines.push(trf!(ConnTooltipProxyPeer, peer = peer));
    }
    if let Some(ref svc) = c.service_name {
        lines.push(trf!(ConnTooltipService, svc = svc));
    }
    lines.push(format!("PID: {}", c.pid));
    lines.join("\n")
}

fn compact_cmdline_args(full_cmd: &str) -> Option<String> {
    let trimmed = full_cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some(after_open) = trimmed.strip_prefix('"') {
        after_open.split_once('"').map(|(_, r)| r.trim())
    } else {
        trimmed.split_once(char::is_whitespace).map(|(_, r)| r.trim())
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

fn compact_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('\\').collect();
    if parts.len() >= 2 {
        format!("{}\\{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        path.to_string()
    }
}

fn full_hairline(ui: &mut egui::Ui, color: Color32) {
    let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(sep, 0.0, color);
}

fn tiny_dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 2.6, color);
}

fn paint_cell_left(ui: &mut egui::Ui, rect: Rect, add_contents: impl FnOnce(&mut egui::Ui)) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

fn paint_cell_right(ui: &mut egui::Ui, rect: Rect, add_contents: impl FnOnce(&mut egui::Ui)) {
    let mut cu = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    cu.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut cu);
}

#[derive(Clone, Copy)]
enum ChevronDir {
    Right,
    Down,
    Up,
}

fn draw_chevron(painter: &egui::Painter, center: Pos2, dir: ChevronDir, color: Color32) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_items_stay_locked_in_pin_order_above_live_sorted_rows() {
        let p_high = ProcessStats {
            exe_path: "c:\\high.exe".into(),
            display_title: "HighSpeed".into(),
            down_rate: 9_000_000,
            ..Default::default()
        };
        let p_pin1 = ProcessStats {
            exe_path: "c:\\a.exe".into(),
            display_title: "AppA".into(),
            down_rate: 0,
            ..Default::default()
        };
        let p_pin2 = ProcessStats {
            exe_path: "c:\\b.exe".into(),
            display_title: "AppB".into(),
            down_rate: 500_000,
            ..Default::default()
        };
        let mut snap = Snapshot::default();
        snap.processes.insert(p_high.exe_path.clone(), p_high);
        snap.processes.insert(p_pin1.exe_path.clone(), p_pin1);
        snap.processes.insert(p_pin2.exe_path.clone(), p_pin2);

        let mut groups = build_groups(
            &snap,
            true,
            true,
            "",
            FilterMode::All,
            AdapterFilter::All,
        );
        let pins = vec!["appa".to_string(), "appb".to_string()];
        sort_groups_with_pins(&mut groups, &pins, SortField::DownRate, true);

        let titles: Vec<&str> = groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["AppA", "AppB", "HighSpeed"]);
    }

    #[test]
    fn pick_dominant_route_adapter_never_mixes_route_and_adapter_across_connections() {
        let mut ps = ProcessStats {
            exe_path: "c:\\app.exe".into(),
            display_title: "App".into(),
            primary_adapter_name: "WLAN".into(),
            primary_adapter_kind: AdapterKind::Wifi,
            routes_used: vec![TrafficRoute::TunProxy, TrafficRoute::Direct],
            ..Default::default()
        };
        ps.connections.push(ConnectionInfo {
            protocol: 6,
            local: "198.18.0.1:50000".parse().unwrap(),
            remote: Some("1.1.1.1:443".parse().unwrap()),
            pid: 100,
            if_idx: 22,
            adapter_name: "Meta".into(),
            adapter_kind: AdapterKind::TunVpn,
            route: TrafficRoute::TunProxy,
            domain: None,
            proxy_peer: None,
            tcp_state: TcpConnState::Established,
            service_name: None,
            rtt_ms: None,
            min_rtt_ms: None,
            retrans_pkts: 0,
            retrans_pct: None,
            down_rate: 1200,
            up_rate: 0,
            down_total: 4096,
            up_total: 0,
            last_active_ts: 1,
        });
        ps.connections.push(ConnectionInfo {
            protocol: 17,
            local: "192.168.1.5:5353".parse().unwrap(),
            remote: Some("224.0.0.251:5353".parse().unwrap()),
            pid: 100,
            if_idx: 5,
            adapter_name: "WLAN".into(),
            adapter_kind: AdapterKind::Wifi,
            route: TrafficRoute::Multicast,
            domain: None,
            proxy_peer: None,
            tcp_state: TcpConnState::Unknown,
            service_name: None,
            rtt_ms: None,
            min_rtt_ms: None,
            retrans_pkts: 0,
            retrans_pct: None,
            down_rate: 100,
            up_rate: 0,
            down_total: 512,
            up_total: 0,
            last_active_ts: 1,
        });

        let (route, nic, kind) = pick_dominant_route_adapter(&[&ps]);
        assert_eq!(route, Some(TrafficRoute::TunProxy));
        assert_eq!(nic, "Meta");
        assert_eq!(kind, AdapterKind::TunVpn);
    }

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
