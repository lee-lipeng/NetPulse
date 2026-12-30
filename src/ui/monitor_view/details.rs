//! 选中进程的摘要、文件属性与连接明细。

use crate::backend::sockets::{UNKNOWN_EXE, is_controllable};
use crate::i18n::{tr, trf};
use crate::types::{
    AdapterKind, AppRule, ConnectionInfo, ProcessStats, SignatureStatus, Snapshot, TcpConnState,
    TrafficRoute,
};
use crate::ui::assets::AppAssets;
use crate::ui::charts::draw_mini_sparkline;
use crate::ui::rule_modal::period_label;
use crate::ui::theme::{Palette, geist_primary_button, status_dot_label, toggle_pill, v_divider};
use crate::units::{RATE_PRESETS, format_bytes, format_rate, format_rate_compact};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, RichText, Sense, Stroke, Vec2,
};
use egui_extras::{Column, TableBuilder};
use std::process::Command as OsCommand;

use super::{
    ChevronDir, MonitorAction, MonitorViewState, compact_adapter_tag, compact_cmdline_args,
    draw_chevron, full_hairline, ghost_text_action, route_dot_color, route_label, tiny_dot,
};
use crate::backend::sockets::IPPROTO_TCP;
use crate::types::CaptureMode;

const SUMMARY_HEIGHT: f32 = 39.0;
const DETAILS_HEIGHT: f32 = 216.0;
const DETAILS_PADDING: i8 = 12;
const DETAILS_FRAME: f32 = 2.0 * DETAILS_PADDING as f32 + super::HAIRLINE_HEIGHT;

pub(super) fn preferred_height(open: bool) -> f32 {
    if open {
        SUMMARY_HEIGHT + DETAILS_FRAME + DETAILS_HEIGHT
    } else {
        SUMMARY_HEIGHT
    }
}

pub(super) fn draw_bottom_bar(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    selected: Option<&ProcessStats>,
    snap: &Snapshot,
    icons: &mut AppAssets,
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
                ui.label(
                    RichText::new(tr!(DetailNoSelection))
                        .size(11.5)
                        .color(p.text_muted),
                );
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
        // 矮窗口和状态横幅会压缩详情区域，各自滚动以保留底栏操作和进程选择。
        let height =
            (ui.available_height() - SUMMARY_HEIGHT - DETAILS_FRAME).clamp(0.0, DETAILS_HEIGHT);
        egui::Frame::NONE
            .fill(p.bg_table_header)
            .inner_margin(egui::Margin::symmetric(20, DETAILS_PADDING))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(height);

                let left_w = (ui.available_width() * 0.27).clamp(240.0, 295.0);
                ui.horizontal_top(|ui| {
                    let spacing = ui.spacing().item_spacing.x;
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, height),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            egui::ScrollArea::vertical()
                                .id_salt("process_details")
                                .min_scrolled_height(0.0)
                                .max_height(height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    if let Some(next) =
                                        draw_process_info(ui, proc_s, rule, icons, p)
                                    {
                                        action = Some(next);
                                    }
                                });
                        },
                    );

                    ui.add_space(10.0);
                    v_divider(ui, height, p.border);
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.x = spacing;

                    if let Some(next) = draw_connection_list(
                        ui,
                        state,
                        &filtered_conns,
                        matches!(snap.mode, CaptureMode::FullDriver),
                        p,
                    ) {
                        action = Some(next);
                    }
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
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width() * 0.25, 20.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&proc_s.display_title).strong().size(12.0),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&proc_s.display_title);
                    },
                );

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
                let right_reserve = if is_controllable(&proc_s.exe_path) {
                    290.0
                } else {
                    125.0
                };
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
                    let (chev_r, chev_resp) =
                        ui.allocate_exact_size(Vec2::new(14.0, 20.0), Sense::click());
                    draw_chevron(
                        ui.painter(),
                        chev_r.center(),
                        if state.connections_open {
                            ChevronDir::Down
                        } else {
                            ChevronDir::Up
                        },
                        p.accent,
                    );
                    let toggle_lbl = if state.connections_open {
                        tr!(BtnHideConnections).to_string()
                    } else {
                        trf!(BtnShowConnections, count = filtered_conns.len())
                    };
                    let lbl_resp = ui.add(
                        egui::Button::new(
                            RichText::new(toggle_lbl)
                                .size(11.5)
                                .color(p.accent)
                                .strong(),
                        )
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
                        let cur_down = rule
                            .filter(|r| r.enabled && !r.blocked)
                            .and_then(|r| r.down_limit);
                        let presets = RATE_PRESETS
                            .iter()
                            .rev()
                            .filter(|preset| preset.quick)
                            .map(|preset| Some(preset.bytes_per_second()));
                        for lim in std::iter::once(None).chain(presets) {
                            let label = lim
                                .map(format_rate_compact)
                                .unwrap_or_else(|| tr!(QuickLimitUnlimited).to_owned());
                            let active = cur_down == lim && lim.is_some();
                            let fg = if active { p.accent } else { p.text_secondary };
                            let bg = if active {
                                p.accent_soft
                            } else {
                                Color32::TRANSPARENT
                            };
                            let btn = egui::Button::new(
                                RichText::new(label).monospace().size(10.5).color(fg),
                            )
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

fn draw_process_info(
    ui: &mut egui::Ui,
    proc_s: &ProcessStats,
    rule: Option<&AppRule>,
    icons: &mut AppAssets,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.horizontal(|ui| {
            let tex = icons.app_texture(ui.ctx(), &proc_s.exe_path);
            ui.add(egui::Image::new((tex.id(), Vec2::splat(20.0))).corner_radius(5.0));
            ui.add(
                egui::Label::new(RichText::new(&proc_s.display_title).strong().size(13.0))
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
        match icons.file_signature(ui.ctx(), &proc_s.exe_path) {
            Some(SignatureStatus::Signed(signer)) => {
                let label = trf!(SigSigned, signer = signer);
                ui.horizontal(|ui| {
                    tiny_dot(ui, p.ok);
                    ui.add(
                        egui::Label::new(RichText::new(&label).size(10.5).color(p.text_secondary))
                            .truncate(),
                    )
                    .on_hover_text(&label);
                });
            }
            Some(SignatureStatus::Unsigned) => {
                ui.horizontal(|ui| {
                    tiny_dot(ui, p.warn_accent);
                    ui.label(RichText::new(tr!(SigUnsigned)).size(10.5).color(p.warn));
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

        let spark_h = if proc_s.quota_status.is_some() {
            26.0
        } else {
            36.0
        };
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
                .color(if q.exceeded {
                    p.danger
                } else {
                    p.text_secondary
                }),
            );
            ui.add(
                egui::ProgressBar::new(pct / 100.0)
                    .desired_height(4.0)
                    .fill(if q.exceeded { p.danger } else { p.text_primary }),
            );
        }

        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if is_controllable(&proc_s.exe_path) {
                if geist_primary_button(ui, tr!(DetailConfigureRule), Vec2::new(0.0, 26.0), p)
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
            if std::path::Path::new(&proc_s.exe_path).is_absolute()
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
    action
}

fn draw_connection_list(
    ui: &mut egui::Ui,
    state: &mut MonitorViewState,
    filtered_conns: &[&ConnectionInfo],
    driver_available: bool,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;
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

        let table_w = ui.available_width();
        let table_h = ui.available_height().max(0.0);
        ui.allocate_ui(Vec2::new(table_w, table_h), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            TableBuilder::new(ui)
                .id_salt("geist_conns_table")
                .min_scrolled_height(0.0)
                .max_scroll_height((table_h - 20.0).max(0.0))
                .striped(false)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(68.0))
                .column(Column::exact(126.0))
                .column(Column::remainder().at_least(80.0).clip(true))
                .column(Column::exact(52.0))
                .column(Column::exact(68.0))
                .column(Column::exact(68.0))
                .column(Column::exact(64.0))
                .column(Column::exact(48.0))
                .header(20.0, |mut h| {
                    h.col(|ui| {
                        ui.label(
                            RichText::new(tr!(ConnColProto))
                                .size(10.5)
                                .color(p.text_muted),
                        );
                    });
                    h.col(|ui| {
                        ui.label(
                            RichText::new(tr!(ConnColRoute))
                                .size(10.5)
                                .color(p.text_muted),
                        );
                    });
                    h.col(|ui| {
                        ui.label(
                            RichText::new(tr!(ConnColRemote))
                                .size(10.5)
                                .color(p.text_muted),
                        );
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr!(ConnColLatency))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr!(ConnColDownRate))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr!(ConnColUpRate))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr!(ConnColTotal))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            // 右侧预留 12px 避让垂直滚动条
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(tr!(ConnColAction))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });
                })
                .body(|body| {
                    body.rows(22.0, filtered_conns.len(), |row| {
                        let c = filtered_conns[row.index()];
                        if let Some(next) = draw_connection_row(row, c, driver_available, p) {
                            action = Some(next);
                        }
                    });
                });
        });
    });
    action
}

fn draw_connection_row(
    mut row: egui_extras::TableRow<'_, '_>,
    c: &ConnectionInfo,
    driver_available: bool,
    p: &Palette,
) -> Option<MonitorAction> {
    let mut action = None;
    let can_kill = driver_available
        && c.protocol == IPPROTO_TCP
        && c.remote.is_some()
        && !matches!(
            c.tcp_state,
            TcpConnState::Listen | TcpConnState::TimeWait | TcpConnState::Closed
        )
        && c.route != TrafficRoute::Loopback;

    // Col 0: 简洁等宽协议与状态
    row.col(|ui| {
        let state_s = c.tcp_state.short_label();
        let tag = if c.protocol == IPPROTO_TCP && !state_s.is_empty() {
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
            c.proxy_peer
                .as_deref()
                .map(|s| s.strip_suffix(".exe").unwrap_or(s).to_string())
        } else if !c.adapter_name.is_empty() && c.adapter_kind != AdapterKind::Loopback {
            Some(compact_adapter_tag(&c.adapter_name, c.adapter_kind))
        } else {
            None
        };
        let combined = match peer {
            Some(tail) => format!("{r_lbl} · {tail}"),
            None => r_lbl.to_string(),
        };
        status_dot_label(ui, dot, &combined, p.text_secondary).on_hover_text(&combined);
    });

    // Col 2: 域名优先 + 悬浮详情 + 右键菜单
    row.col(|ui| {
        let display_remote = format_conn_remote(c);
        let has_domain = c.domain.is_some();
        let resp = ui.add(
            egui::Label::new(RichText::new(&display_remote).monospace().size(11.0).color(
                if has_domain {
                    p.text_primary
                } else {
                    p.text_secondary
                },
            ))
            .truncate()
            .sense(Sense::click()),
        );
        resp.on_hover_ui(|ui| {
            ui.label(build_conn_tooltip(c));
        })
        .context_menu(|ui| {
            if ui.button(tr!(MenuCopyRemote)).clicked() {
                ui.ctx().copy_text(display_remote.clone());
                ui.close();
            }
            if can_kill
                && let Some(rem) = c.remote
                && ui
                    .button(RichText::new(tr!(MenuKillConn)).color(p.danger))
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
            let r = ui.label(RichText::new(text).monospace().size(10.5).color(color));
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
                    .color(if c.down_rate > 0 {
                        p.down
                    } else {
                        p.text_muted
                    }),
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
                RichText::new(format_bytes(c.down_total.saturating_add(c.up_total)))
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
            if can_kill && let Some(rem) = c.remote {
                let (kr, kresp) = ui.allocate_exact_size(Vec2::new(20.0, 18.0), Sense::click());
                if kresp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    ui.painter().rect_filled(kr, 4.0, p.danger_bg);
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
                if kresp.on_hover_text(tr!(TooltipKillConn)).clicked() {
                    action = Some(MonitorAction::KillConnection {
                        protocol: c.protocol,
                        local: c.local,
                        remote: rem,
                    });
                }
            }
        });
    });
    action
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
