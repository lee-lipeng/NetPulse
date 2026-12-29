//! Windows 系统托盘图标、实时速率 Tooltip 与右键快捷菜单。

use crossbeam_channel::Sender;
use eframe::egui;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::backend::sockets::display_name;
use crate::i18n::{tr, trf};
use crate::icon;
use crate::types::Snapshot;
use crate::units::format_rate;

const ID_SHOW: &str = "show";
const ID_TOGGLE_PAUSE: &str = "toggle_pause";
const ID_EXIT: &str = "exit";
const RULE_PREFIX: &str = "rule:";
const MAX_TRAY_RULES: usize = 12;

/// 托盘触发的动作事件。
#[derive(Debug, Clone)]
pub enum TrayAction {
    Show,
    TogglePause,
    ToggleRule(String),
    Exit,
}

/// 托盘菜单中的单条规则状态指纹（用于判断是否需要重建菜单）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuState {
    pub paused: bool,
    pub lang_id: &'static str,
    pub rules: Vec<(String, String, bool)>,
}

impl TrayMenuState {
    pub fn from_snapshot(snap: &Snapshot, lang_id: &'static str) -> Self {
        let mut rules: Vec<(String, String, bool)> = snap
            .rules
            .values()
            .filter(|r| r.has_any_control())
            .map(|r| {
                let name = snap
                    .processes
                    .get(&r.exe_path)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| display_name(&r.exe_path));
                let tag = if r.blocked {
                    tr!(StatusBlocked).to_string()
                } else {
                    let mut parts = Vec::new();
                    if let Some(d) = r.down_limit {
                        parts.push(format!("↓{}", format_rate(d)));
                    }
                    if let Some(u) = r.up_limit {
                        parts.push(format!("↑{}", format_rate(u)));
                    }
                    if parts.is_empty() {
                        tr!(RuleQuotaSection).to_string()
                    } else {
                        parts.join(" ")
                    }
                };
                (r.exe_path.clone(), format!("{name}  [{tag}]"), r.enabled)
            })
            .collect();
        rules.sort_by_key(|a| a.1.to_lowercase());
        rules.truncate(MAX_TRAY_RULES);
        Self {
            paused: snap.paused,
            lang_id,
            rules,
        }
    }
}

pub fn create_tray(ctx: &egui::Context, tx: Sender<TrayAction>) -> Option<TrayIcon> {
    let initial_menu = build_menu(&TrayMenuState {
        paused: false,
        lang_id: crate::i18n::Lang::current().id(),
        rules: Vec::new(),
    });

    let (click_tx, click_ctx) = (tx.clone(), ctx.clone());
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }
        ) {
            let _ = click_tx.send(TrayAction::Show);
            click_ctx.request_repaint();
        }
    }));

    let menu_ctx = ctx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let id = event.id.0.as_str();
        let action = if id == ID_SHOW {
            TrayAction::Show
        } else if id == ID_TOGGLE_PAUSE {
            TrayAction::TogglePause
        } else if id == ID_EXIT {
            TrayAction::Exit
        } else if let Some(key) = id.strip_prefix(RULE_PREFIX) {
            TrayAction::ToggleRule(key.to_string())
        } else {
            return;
        };
        let _ = tx.send(action);
        menu_ctx.request_repaint();
    }));

    let built = Icon::from_rgba(icon::tray_rgba(), icon::TRAY_SIZE, icon::TRAY_SIZE)
        .map_err(|e| e.to_string())
        .and_then(|icon| {
            TrayIconBuilder::new()
                .with_icon(icon)
                .with_tooltip("NetPulse")
                .with_menu(Box::new(initial_menu))
                .with_menu_on_left_click(false)
                .build()
                .map_err(|e| e.to_string())
        });

    match built {
        Ok(tray) => Some(tray),
        Err(e) => {
            tracing::warn!("system tray unavailable: {e}");
            None
        }
    }
}

pub fn build_menu(state: &TrayMenuState) -> Menu {
    let menu = Menu::new();
    let show = MenuItem::with_id(ID_SHOW, tr!(TrayShow), true, None);
    let pause_label = if state.paused {
        tr!(TrayResume)
    } else {
        tr!(TrayPause)
    };
    let pause = MenuItem::with_id(ID_TOGGLE_PAUSE, pause_label, true, None);
    let _ = menu.append_items(&[&show, &pause, &PredefinedMenuItem::separator()]);

    if !state.rules.is_empty() {
        for (key, label, active) in &state.rules {
            let item = CheckMenuItem::with_id(
                format!("{RULE_PREFIX}{key}"),
                label,
                true,
                *active,
                None,
            );
            let _ = menu.append(&item);
        }
        let _ = menu.append(&PredefinedMenuItem::separator());
    }

    let exit = MenuItem::with_id(ID_EXIT, tr!(TrayExit), true, None);
    let _ = menu.append(&exit);
    menu
}

pub fn format_tooltip(snap: &Snapshot) -> String {
    trf!(
        TrayTooltip,
        down = format_rate(snap.total_down_rate),
        up = format_rate(snap.total_up_rate)
    )
}
