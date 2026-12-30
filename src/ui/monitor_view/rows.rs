//! 进程表的行绘制与行内操作。行高与虚拟布局共用，避免展开后的滚动偏移。

use crate::backend::sockets::{UNKNOWN_EXE, is_controllable};
use crate::i18n::{tr, trf};
use crate::types::{AppRule, ChildPidStats, ProcessStats, QuotaAction, Snapshot};
use crate::ui::assets::AppAssets;
use crate::ui::theme::{Palette, paint_pin_icon, status_dot_label};
use crate::units::{format_bytes, format_rate, format_rate_compact};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use super::{
    ChevronDir, ColLayout, DisplayGroup, EXE_HEIGHT, GROUP_HEIGHT, MonitorAction, PID_HEIGHT,
    compact_cmdline_args, draw_chevron, format_group_route_nic, format_proc_route_nic,
    ghost_text_action, paint_cell_left, paint_cell_right, tiny_dot,
};

pub(super) struct GroupRowResult {
    pub(super) select: bool,
    pub(super) toggle_expand: bool,
    pub(super) action: Option<MonitorAction>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_group_row(
    ui: &mut egui::Ui,
    g: &DisplayGroup,
    snap: &Snapshot,
    icons: &mut AppAssets,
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
    let row_h = GROUP_HEIGHT;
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
                if expanded {
                    ChevronDir::Down
                } else {
                    ChevronDir::Right
                },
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
                .color(if total > 0 {
                    p.text_secondary
                } else {
                    p.text_muted
                }),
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
                    RichText::new(tr!(BtnUnblock))
                        .size(11.0)
                        .color(Color32::WHITE)
                        .strong(),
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
        pin_resp.on_hover_text(if is_pinned {
            tr!(TooltipUnpin)
        } else {
            tr!(TooltipPin)
        });
    });

    res
}

pub(super) enum SubRowEvent {
    Select(String),
    Action(MonitorAction),
}

pub(super) fn draw_sub_exe_row(
    ui: &mut egui::Ui,
    m: &ProcessStats,
    rule: Option<&AppRule>,
    p: &Palette,
    col_weights: &[f32; 7],
    is_selected: bool,
) -> Option<SubRowEvent> {
    let mut evt = None;
    let popup_open = egui::Popup::is_any_open(ui.ctx());
    let (row_rect, sense) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), EXE_HEIGHT), Sense::click());
    if !popup_open && sense.clicked() {
        evt = Some(SubRowEvent::Select(m.exe_path.clone()));
    }
    ui.painter().rect_filled(
        row_rect,
        0.0,
        if is_selected {
            p.bg_selected
        } else {
            p.bg_row_alt
        },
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
                .color(if m.down_rate > 0 {
                    p.down
                } else {
                    p.text_muted
                }),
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
                if is_blocked {
                    tr!(BtnUnblock)
                } else {
                    tr!(BtnBlock)
                },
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
            if ghost_text_action(
                ui,
                tr!(BtnLimit),
                p.text_muted,
                p.text_primary,
                p.bg_elevated,
            ) {
                evt = Some(SubRowEvent::Action(MonitorAction::OpenRuleModal {
                    exe_path: m.exe_path.clone(),
                    app_name: m.display_title.clone(),
                }));
            }
        }
    });

    evt
}

pub(super) fn draw_sub_pid_row(
    ui: &mut egui::Ui,
    c: &ChildPidStats,
    p: &Palette,
    col_weights: &[f32; 7],
) {
    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), PID_HEIGHT), Sense::hover());
    ui.painter().rect_filled(row_rect, 0.0, p.bg_row_alt);
    let cols = ColLayout::compute(row_rect, col_weights);

    paint_cell_left(ui, cols.rect(row_rect, 0), |ui| {
        ui.add_space(46.0);
        let dot = if c.down_rate + c.up_rate > 0 {
            p.down
        } else {
            p.text_muted
        };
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
            egui::Label::new(
                RichText::new(display_lbl)
                    .size(11.0)
                    .color(p.text_secondary),
            )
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
                .color(if c.down_rate > 0 {
                    p.down
                } else {
                    p.text_muted
                }),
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
        ui.label(
            RichText::new(tr!(StatusUnlimited))
                .size(11.5)
                .color(p.text_muted),
        );
        return;
    };
    if !r.has_any_control() {
        ui.label(
            RichText::new(tr!(StatusUnlimited))
                .size(11.5)
                .color(p.text_muted),
        );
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

fn compact_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('\\').collect();
    if parts.len() >= 2 {
        format!("{}\\{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        path.to_string()
    }
}
