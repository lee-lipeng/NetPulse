//! 速率概览、进程筛选和网卡选择。

use crate::i18n::{tr, trf};
use crate::types::{AdapterKind, Snapshot};
use crate::ui::charts::draw_hero_pulse_chart;
use crate::ui::theme::{Palette, geist_filter_tab, paint_search_icon, toggle_pill, v_divider};
use crate::units::{format_bytes, format_rate, format_rate_parts};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};

use super::{
    AdapterFilter, ChevronDir, FilterMode, MonitorViewState, adapter_kind_short, draw_chevron,
    paint_cell_left, paint_cell_right, tiny_dot,
};

pub(super) fn draw_hero_pulse_strip(ui: &mut egui::Ui, snap: &Snapshot, p: &Palette) {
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
                                ui.label(
                                    RichText::new(tr!(HeroDownload))
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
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
                                ui.label(
                                    RichText::new(tr!(HeroUpload))
                                        .size(10.5)
                                        .color(p.text_muted),
                                );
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
                                            RichText::new(format!(
                                                "{} {proxy}",
                                                tr!(RouteLocalProxy)
                                            ))
                                            .monospace()
                                            .size(10.5)
                                            .color(p.text_secondary),
                                        )
                                        .truncate(),
                                    );
                                } else if snap.has_tun_adapter {
                                    ui.label(RichText::new("/").size(10.5).color(p.text_muted));
                                    tiny_dot(ui, p.up);
                                    ui.label(
                                        RichText::new(tr!(RouteTun))
                                            .size(11.0)
                                            .color(p.text_secondary),
                                    );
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
pub(super) fn draw_filter_strip(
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

                let search_w = if ui.available_width() < 920.0 {
                    154.0
                } else {
                    196.0
                };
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

/// 固定选择器尺寸，避免读数变化时弹窗宽度和滚动位置抖动。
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
            egui::Label::new(RichText::new(&adapter_label).size(11.5).color(
                if is_filtered || is_open {
                    p.text_primary
                } else {
                    p.text_secondary
                },
            ))
            .truncate(),
        );
    });

    draw_chevron(
        ui.painter(),
        Pos2::new(rect.right() - 11.0, rect.center().y),
        if is_open {
            ChevronDir::Up
        } else {
            ChevronDir::Down
        },
        if is_open {
            p.text_primary
        } else {
            p.text_muted
        },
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

                let list_h = (snap.adapters.len() as f32 * (ROW_H + 2.0) - 2.0).clamp(ROW_H, 280.0);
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
                            let selected =
                                state.adapter_filter == AdapterFilter::ByIndex(ad.if_idx);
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
        ui.painter()
            .circle_filled(Pos2::new(x + 3.0, rect.center().y), 2.7, c);
        x += 12.0;
    }
    let text_rect = Rect::from_min_max(
        Pos2::new(x, rect.top()),
        Pos2::new(rect.right() - 24.0, rect.bottom()),
    );
    paint_cell_left(ui, text_rect, |ui| {
        let mut rt = RichText::new(label).size(12.0).color(if selected {
            p.text_primary
        } else {
            p.text_secondary
        });
        if selected {
            rt = rt.strong();
        }
        ui.add(egui::Label::new(rt).truncate());
    });
    if selected {
        paint_check_mark(
            ui.painter(),
            Pos2::new(rect.right() - 14.0, rect.center().y),
            p.text_primary,
        );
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
        Rect::from_min_max(
            Pos2::new(name_left, rect.top()),
            Pos2::new(name_right, rect.bottom()),
        ),
        |ui| {
            let mut rt = RichText::new(&ad.name).size(11.8).color(if selected {
                p.text_primary
            } else {
                p.text_secondary
            });
            if selected {
                rt = rt.strong();
            }
            ui.add(egui::Label::new(rt).truncate());
        },
    );

    paint_cell_right(
        ui,
        Rect::from_min_max(
            Pos2::new(kind_left, rect.top()),
            Pos2::new(kind_right, rect.bottom()),
        ),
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
        Rect::from_min_max(
            Pos2::new(rate_left, rect.top()),
            Pos2::new(rate_right, rect.bottom()),
        ),
        |ui| {
            if rate > 0 {
                ui.label(
                    RichText::new(format_rate(rate))
                        .monospace()
                        .size(10.5)
                        .color(if ad.is_hardware {
                            p.down
                        } else {
                            p.text_secondary
                        }),
                );
            } else {
                ui.label(
                    RichText::new("—")
                        .monospace()
                        .size(10.5)
                        .color(p.text_muted),
                );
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
