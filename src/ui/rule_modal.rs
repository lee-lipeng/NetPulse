//! Geist 瑞士极简版单程序流量管控弹窗：
//! - 使用原生 `egui::Modal` 居中展示，点击遮罩或按 Esc 自动关闭
//! - 自定义无灰条弹窗头（展示程序真实图标 + 名称 + 路径 + 矢量关闭按钮）
//! - 三张结构清晰的内嵌柔和区块卡片：开关管控 / 独立速率限制 / 流量阈值配额
//! - 全面使用现代胶囊开关与分段选择器，零原始粗糙控件

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Vec2};

use crate::i18n::tr;
use crate::types::{AppRule, QuotaAction, QuotaConfig, QuotaPeriod};
use crate::ui::icons::IconCache;
use crate::ui::theme::{
    Palette, geist_primary_button, segmented_frame, segmented_item, toggle_switch,
};
use crate::units::{
    RateUnit, SizeUnit, format_input_number, parse_rate_input, parse_size_input,
    sanitize_numeric_input,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotaActionKind {
    AlertOnly,
    Throttle,
    Block,
}

pub struct RuleModalState {
    pub exe_path: String,
    pub app_name: String,
    pub had_existing_rule: bool,
    pub enabled: bool,
    pub blocked: bool,
    pub down_text: String,
    pub down_unit: RateUnit,
    pub up_text: String,
    pub up_unit: RateUnit,

    pub quota_enabled: bool,
    pub quota_period: QuotaPeriod,
    pub quota_size_text: String,
    pub quota_size_unit: SizeUnit,
    quota_action_kind: QuotaActionKind,
    pub quota_down_text: String,
    pub quota_down_unit: RateUnit,
    pub quota_up_text: String,
    pub quota_up_unit: RateUnit,

    pub error: Option<String>,
}

pub enum RuleModalOutcome {
    Open,
    Cancel,
    Save(AppRule),
    Remove(String),
}

impl RuleModalState {
    pub fn new(exe_path: String, app_name: String, existing: Option<&AppRule>) -> Self {
        let mut s = Self {
            exe_path: exe_path.to_lowercase(),
            app_name,
            had_existing_rule: existing.is_some_and(|r| r.has_any_control()),
            enabled: true,
            blocked: false,
            down_text: String::new(),
            down_unit: RateUnit::MBps,
            up_text: String::new(),
            up_unit: RateUnit::KBps,
            quota_enabled: false,
            quota_period: QuotaPeriod::Daily,
            quota_size_text: "1".to_string(),
            quota_size_unit: SizeUnit::GB,
            quota_action_kind: QuotaActionKind::AlertOnly,
            quota_down_text: "256".to_string(),
            quota_down_unit: RateUnit::KBps,
            quota_up_text: "128".to_string(),
            quota_up_unit: RateUnit::KBps,
            error: None,
        };

        if let Some(rule) = existing {
            s.enabled = rule.enabled;
            s.blocked = rule.blocked;
            if let Some(d) = rule.down_limit {
                let (v, u) = RateUnit::decompose(d);
                s.down_text = format_input_number(v);
                s.down_unit = u;
            }
            if let Some(u_lim) = rule.up_limit {
                let (v, u) = RateUnit::decompose(u_lim);
                s.up_text = format_input_number(v);
                s.up_unit = u;
            }
            if let Some(q) = &rule.quota {
                s.quota_enabled = q.enabled;
                s.quota_period = q.period;
                let (sv, su) = SizeUnit::decompose(q.limit_bytes);
                s.quota_size_text = format_input_number(sv);
                s.quota_size_unit = su;
                match q.action {
                    QuotaAction::AlertOnly => s.quota_action_kind = QuotaActionKind::AlertOnly,
                    QuotaAction::Block => s.quota_action_kind = QuotaActionKind::Block,
                    QuotaAction::Throttle {
                        down_limit,
                        up_limit,
                    } => {
                        s.quota_action_kind = QuotaActionKind::Throttle;
                        if let Some(d) = down_limit {
                            let (v, u) = RateUnit::decompose(d);
                            s.quota_down_text = format_input_number(v);
                            s.quota_down_unit = u;
                        } else {
                            s.quota_down_text.clear();
                        }
                        if let Some(ul) = up_limit {
                            let (v, u) = RateUnit::decompose(ul);
                            s.quota_up_text = format_input_number(v);
                            s.quota_up_unit = u;
                        } else {
                            s.quota_up_text.clear();
                        }
                    }
                }
            }
        }
        s
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        icons: &mut IconCache,
        p: &Palette,
    ) -> RuleModalOutcome {
        let mut outcome = RuleModalOutcome::Open;
        let screen = ctx.content_rect();

        let modal_frame = egui::Frame::NONE
            .fill(p.bg_card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .shadow(egui::Shadow {
                offset: [0, 12],
                blur: 32,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 56),
            })
            .inner_margin(egui::Margin::same(18));

        let modal_id = egui::Id::new("rule_modal_window");
        let modal_resp = egui::Modal::new(modal_id)
            .area(
                egui::Modal::default_area(modal_id)
                    .fade_in(false)
                    .default_size(Vec2::new(470.0, 520.0)),
            )
            .backdrop_color(Color32::from_rgba_unmultiplied(10, 12, 16, 118))
            .frame(modal_frame)
            .show(ctx, |ui| {
                ui.set_min_width(434.0);
                ui.set_max_width(434.0);
                // 顶部程序头（真实图标 + 软件友好名 + 关闭按钮）
                ui.horizontal(|ui| {
                    let tex = icons.app_texture(ui.ctx(), &self.exe_path);
                    ui.add(egui::Image::new((tex.id(), Vec2::splat(30.0))).corner_radius(7.0));
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(&self.app_name)
                                .strong()
                                .size(15.0)
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new(tr!(RuleModalSubtitle))
                                .size(11.5)
                                .color(p.text_muted),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            ui.painter().rect_filled(r, 6.0, p.bg_hover);
                        }
                        let c = r.center();
                        let stroke = Stroke::new(1.4, p.text_secondary);
                        ui.painter().line_segment(
                            [c + Vec2::new(-4.2, -4.2), c + Vec2::new(4.2, 4.2)],
                            stroke,
                        );
                        ui.painter().line_segment(
                            [c + Vec2::new(4.2, -4.2), c + Vec2::new(-4.2, 4.2)],
                            stroke,
                        );
                        if resp.clicked() {
                            outcome = RuleModalOutcome::Cancel;
                        }
                    });
                });

                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.exe_path)
                            .monospace()
                            .size(10.5)
                            .color(p.text_muted),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.exe_path);

                ui.add_space(12.0);

                // 常规高度窗口直接渲染主体避免 ScrollArea 首帧跳动，仅极矮窗口启用定高滚动
                let need_scroll = screen.height() < 680.0;
                let fixed_scroll_h = (screen.height() - 185.0).max(220.0);
                let mut render_body = |ui: &mut egui::Ui| {
                // 区块 1：基础开关卡片（启用规则 + 一键断网）
                section_card(p, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    setting_switch_row(
                        ui,
                        tr!(RuleEnableSwitch),
                        tr!(RuleEnableDesc),
                        &mut self.enabled,
                        p.accent,
                        p,
                    );
                    ui.add_space(6.0);
                    thin_divider(ui, p);
                    ui.add_space(6.0);
                    setting_switch_row(
                        ui,
                        tr!(RuleBlockAll),
                        tr!(RuleBlockDesc),
                        &mut self.blocked,
                        p.danger,
                        p,
                    );
                });

                ui.add_space(10.0);

                // 区块 2：独立速率限制卡片（下载 / 上传双列并排 + 快捷预设）
                section_card(p, self.blocked).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr!(RuleSpeedSection))
                                .strong()
                                .size(12.5)
                                .color(p.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(tr!(RuleUnlimitedHint))
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                        });
                    });

                    ui.add_space(8.0);

                    ui.add_enabled_ui(!self.blocked, |ui| {
                        ui.columns(2, |cols| {
                            rate_input_box(
                                &mut cols[0],
                                tr!(RuleDownLimit),
                                p.down,
                                &mut self.down_text,
                                &mut self.down_unit,
                                "modal_down_unit",
                                p,
                            );
                            rate_input_box(
                                &mut cols[1],
                                tr!(RuleUpLimit),
                                p.up,
                                &mut self.up_text,
                                &mut self.up_unit,
                                "modal_up_unit",
                                p,
                            );
                        });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (label, text, unit) in [
                                ("200 KB/s", "200", RateUnit::KBps),
                                ("500 KB/s", "500", RateUnit::KBps),
                                ("1 MB/s", "1", RateUnit::MBps),
                                ("5 MB/s", "5", RateUnit::MBps),
                                (tr!(QuickLimitUnlimited), "", RateUnit::MBps),
                            ] {
                                let is_cur = self.down_text == text
                                    && (text.is_empty() || self.down_unit == unit);
                                let btn = egui::Button::new(
                                    RichText::new(label).size(11.0).color(if is_cur {
                                        p.accent
                                    } else {
                                        p.text_secondary
                                    }),
                                )
                                .fill(if is_cur { p.accent_soft } else { p.bg_card })
                                .stroke(Stroke::new(
                                    0.9,
                                    if is_cur { p.accent } else { p.border },
                                ))
                                .corner_radius(CornerRadius::same(6));
                                if ui.add(btn).clicked() {
                                    self.down_text = text.to_string();
                                    self.down_unit = unit;
                                }
                            }
                        });
                    });
                });

                ui.add_space(10.0);

                // 区块 3：流量阈值配额卡片
                section_card(p, false).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr!(RuleQuotaSection))
                                .strong()
                                .size(12.5)
                                .color(p.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            toggle_switch(ui, &mut self.quota_enabled, p.accent, p);
                            ui.label(
                                RichText::new(tr!(RuleQuotaEnable))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            );
                        });
                    });

                    if self.quota_enabled {
                        ui.add_space(10.0);
                        thin_divider(ui, p);
                        ui.add_space(8.0);

                        // 周期分段选择
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr!(RuleQuotaPeriod))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                segmented_frame(p).show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for per in QuotaPeriod::ALL {
                                            if segmented_item(
                                                ui,
                                                self.quota_period == per,
                                                period_label(per),
                                                p,
                                            ) {
                                                self.quota_period = per;
                                            }
                                        }
                                    });
                                });
                            });
                        });

                        ui.add_space(8.0);

                        // 阈值上限输入 + MB/GB 分段切换
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr!(RuleQuotaLimit))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                segmented_frame(p).show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for u in SizeUnit::ALL {
                                            if segmented_item(
                                                ui,
                                                self.quota_size_unit == u,
                                                u.label(),
                                                p,
                                            ) {
                                                self.quota_size_unit = u;
                                            }
                                        }
                                    });
                                });
                                egui::Frame::NONE
                                    .fill(p.bg_canvas)
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        let resp = ui.add(
                                            egui::TextEdit::singleline(&mut self.quota_size_text)
                                                .frame(egui::Frame::NONE)
                                                .desired_width(88.0),
                                        );
                                        if resp.changed() {
                                            self.quota_size_text =
                                                sanitize_numeric_input(&self.quota_size_text);
                                        }
                                    });
                            });
                        });

                        ui.add_space(8.0);

                        // 超额后动作分段选择
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr!(RuleQuotaAction))
                                    .size(11.5)
                                    .color(p.text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                segmented_frame(p).show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for (kind, label) in [
                                            (QuotaActionKind::AlertOnly, tr!(RuleQuotaActionAlert)),
                                            (QuotaActionKind::Throttle, tr!(RuleQuotaActionThrottle)),
                                            (QuotaActionKind::Block, tr!(RuleQuotaActionBlock)),
                                        ] {
                                            if segmented_item(
                                                ui,
                                                self.quota_action_kind == kind,
                                                label,
                                                p,
                                            ) {
                                                self.quota_action_kind = kind;
                                            }
                                        }
                                    });
                                });
                            });
                        });

                        if self.quota_action_kind == QuotaActionKind::Throttle {
                            ui.add_space(8.0);
                            ui.columns(2, |cols| {
                                rate_input_box(
                                    &mut cols[0],
                                    tr!(RuleQuotaThrottleDown),
                                    p.down,
                                    &mut self.quota_down_text,
                                    &mut self.quota_down_unit,
                                    "modal_q_down_u",
                                    p,
                                );
                                rate_input_box(
                                    &mut cols[1],
                                    tr!(RuleQuotaThrottleUp),
                                    p.up,
                                    &mut self.quota_up_text,
                                    &mut self.quota_up_unit,
                                    "modal_q_up_u",
                                    p,
                                );
                            });
                        }
                    }
                });
                };

                if need_scroll {
                    egui::ScrollArea::vertical()
                        .id_salt("rule_modal_body_scroll")
                        .min_scrolled_height(fixed_scroll_h)
                        .max_height(fixed_scroll_h)
                        .auto_shrink([false, false])
                        .show(ui, render_body);
                } else {
                    render_body(ui);
                }

                if let Some(err) = &self.error {
                    ui.add_space(8.0);
                    ui.label(RichText::new(err).color(p.danger).size(12.0));
                }

                ui.add_space(14.0);

                // 底部操作栏
                ui.horizontal(|ui| {
                    if self.had_existing_rule
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr!(BtnRemoveRule)).size(12.0).color(p.danger),
                                )
                                .fill(p.danger_bg)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(7))
                                .min_size(Vec2::new(74.0, 30.0)),
                            )
                            .clicked()
                    {
                        outcome = RuleModalOutcome::Remove(self.exe_path.clone());
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if geist_primary_button(
                            ui,
                            tr!(BtnSave),
                            Vec2::new(88.0, 30.0),
                            p,
                        )
                        .clicked()
                        {
                            match self.build_rule() {
                                Ok(rule) => outcome = RuleModalOutcome::Save(rule),
                                Err(_) => {
                                    self.error = Some(tr!(RuleInvalidNumber).to_string());
                                }
                            }
                        }

                        let cancel_btn = egui::Button::new(
                            RichText::new(tr!(BtnCancel))
                                .size(12.5)
                                .color(p.text_secondary),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(7))
                        .min_size(Vec2::new(68.0, 30.0));
                        if ui.add(cancel_btn).clicked() {
                            outcome = RuleModalOutcome::Cancel;
                        }
                    });
                });
            });

        if matches!(outcome, RuleModalOutcome::Open) && modal_resp.should_close() {
            outcome = RuleModalOutcome::Cancel;
        }

        outcome
    }

    fn build_rule(&self) -> Result<AppRule, ()> {
        let down_limit = parse_rate_input(&self.down_text, self.down_unit)?;
        let up_limit = parse_rate_input(&self.up_text, self.up_unit)?;

        let quota = if self.quota_enabled {
            let limit_bytes = parse_size_input(&self.quota_size_text, self.quota_size_unit)?;
            let action = match self.quota_action_kind {
                QuotaActionKind::AlertOnly => QuotaAction::AlertOnly,
                QuotaActionKind::Block => QuotaAction::Block,
                QuotaActionKind::Throttle => {
                    let qd = parse_rate_input(&self.quota_down_text, self.quota_down_unit)?;
                    let qu = parse_rate_input(&self.quota_up_text, self.quota_up_unit)?;
                    QuotaAction::Throttle {
                        down_limit: qd,
                        up_limit: qu,
                    }
                }
            };
            Some(QuotaConfig {
                enabled: true,
                period: self.quota_period,
                limit_bytes,
                action,
            })
        } else {
            None
        };

        Ok(AppRule {
            exe_path: self.exe_path.clone(),
            down_limit,
            up_limit,
            blocked: self.blocked,
            enabled: self.enabled,
            quota,
        })
    }
}

fn section_card(p: &Palette, dimmed: bool) -> egui::Frame {
    egui::Frame::NONE
        .fill(if dimmed { p.bg_row_alt } else { p.bg_table_header })
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 10))
}

fn thin_divider(ui: &mut egui::Ui, p: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, p.border_subtle);
}

fn setting_switch_row(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    value: &mut bool,
    active_color: Color32,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).strong().size(12.5).color(p.text_primary));
            ui.label(RichText::new(desc).size(11.0).color(p.text_muted));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            toggle_switch(ui, value, active_color, p);
        });
    });
}

fn rate_input_box(
    ui: &mut egui::Ui,
    label: &str,
    accent: Color32,
    text: &mut String,
    unit: &mut RateUnit,
    id: &str,
    p: &Palette,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(label).size(11.5).color(accent).strong());
        egui::Frame::NONE
            .fill(p.bg_canvas)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(text)
                            .frame(egui::Frame::NONE)
                            .desired_width(92.0)
                            .hint_text("∞"),
                    );
                    if resp.changed() {
                        *text = sanitize_numeric_input(text);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt(id)
                            .selected_text(RichText::new(unit.label()).size(11.5).color(p.text_secondary))
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                for u in RateUnit::ALL {
                                    ui.selectable_value(unit, u, u.label());
                                }
                            });
                    });
                });
            });
    });
}

pub fn period_label(period: QuotaPeriod) -> &'static str {
    match period {
        QuotaPeriod::Session => tr!(PeriodSession),
        QuotaPeriod::Daily => tr!(PeriodDaily),
        QuotaPeriod::Weekly => tr!(PeriodWeekly),
        QuotaPeriod::Monthly => tr!(PeriodMonthly),
    }
}
