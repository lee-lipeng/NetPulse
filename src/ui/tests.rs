//! 不启动抓包、托盘或安装程序，直接用 egui 执行多帧布局和事件处理。

use super::monitor_view::AdapterFilter;
use super::*;
use crate::backend::sockets::{IPPROTO_TCP, SYSTEM_EXE};
use crate::types::{
    AdapterKind, ConnectionInfo, HistoryAppRow, HistoryBucket, HistoryRange, ProcessStats,
    TcpConnState, TrafficRoute,
};
use eframe::egui::Vec2;

fn render(
    ctx: &egui::Context,
    size: Vec2,
    events: Vec<egui::Event>,
    ui: impl FnMut(&mut egui::Ui),
) {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        ui,
    );
    // 无 GPU 的布局测试不上传纹理，显式消费这一帧的纹理增量。
    output.textures_delta.clear();
    assert!(!output.shapes.is_empty());
    let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
    assert!(!meshes.is_empty());
    for mesh in meshes {
        if let egui::epaint::Primitive::Mesh(mesh) = mesh.primitive {
            assert!(mesh.is_valid());
            assert!(mesh.vertices.iter().all(|v| v.pos.is_finite()));
        }
    }
}

fn synthetic_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    for index in 1..=1024 {
        let exe_path = format!("pid:{index}");
        snap.processes.insert(
            exe_path.clone(),
            ProcessStats {
                exe_path,
                pid: index,
                display_title: format!("多实例 {index}"),
                name: format!("sample{index}.exe"),
                down_rate: index.into(),
                session_down: index.into(),
                ..Default::default()
            },
        );
    }
    let connections = (1..=128)
        .map(|port| ConnectionInfo {
            protocol: IPPROTO_TCP,
            local: ([127, 0, 0, 1], port).into(),
            remote: Some(([192, 0, 2, 1], 443).into()),
            pid: 4,
            if_idx: 1,
            adapter_name: "很长的适配器名".repeat(6),
            adapter_kind: AdapterKind::Ethernet,
            route: TrafficRoute::Direct,
            domain: Some("demo.example.org".to_owned()),
            proxy_peer: None,
            tcp_state: TcpConnState::Established,
            service_name: None,
            rtt_ms: Some(15),
            min_rtt_ms: Some(10),
            retrans_pkts: 0,
            retrans_pct: None,
            down_rate: 100,
            up_rate: 50,
            down_total: 1234,
            up_total: 5678,
            last_active_ts: 1,
        })
        .collect::<Vec<_>>();
    snap.processes.insert(
        SYSTEM_EXE.to_string(),
        ProcessStats {
            pid: 4,
            exe_path: SYSTEM_EXE.into(),
            display_title: "系统".into(),
            name: "System".into(),
            connection_count: connections.len(),
            connections,
            ..Default::default()
        },
    );
    snap
}

#[test]
fn monitor_scales_to_large_lists_and_keeps_selection_in_visible_results() {
    let mut snap = synthetic_snapshot();
    let ctx = egui::Context::default();
    let mut assets = AppAssets::default();
    let mut monitor = MonitorViewState::default();
    monitor.adapter_filter = AdapterFilter::ByIndex(99);
    monitor.connections_open = true;
    let pins = ["系统".to_string()];
    for (dark, width, height) in [
        (false, 960.0, 536.0),
        (true, 960.0, 440.0),
        (true, 1440.0, 716.0),
    ] {
        let palette = apply_theme(&ctx, dark);
        let size = Vec2::new(width, height);
        for (query, expected) in [
            ("", Some(SYSTEM_EXE)),
            ("SAMPLE47.EXE", Some("pid:47")),
            ("无匹配结果", None),
        ] {
            monitor.search = query.into();
            for _ in 0..2 {
                render(&ctx, size, vec![], |ui| {
                    assert!(
                        show_monitor_view(
                            ui,
                            &mut monitor,
                            &snap,
                            1,
                            &pins,
                            true,
                            &mut assets,
                            &palette
                        )
                        .is_none()
                    );
                    let used = ui.min_rect();
                    assert!(
                        used.right() <= width + 1.0 && used.bottom() <= height + 1.0,
                        "viewport={size:?}, used={used:?}"
                    );
                });
            }
            assert_eq!(monitor.adapter_filter, AdapterFilter::All);
            assert_eq!(monitor.selected_exe.as_deref(), expected);
        }
        snap.mode = CaptureMode::Degraded {
            reason: "测试".to_owned(),
        };
    }
}

#[test]
fn history_ranges_and_modal_escape_work_without_a_native_window() {
    let ctx = egui::Context::default();
    let mut assets = AppAssets::default();
    let palette = apply_theme(&ctx, true);
    let size = Vec2::new(960.0, 536.0);
    let mut history = HistoryViewState::default();
    for (generation, range) in HistoryRange::ALL.into_iter().enumerate() {
        history.range = range;
        history.report = HistoryReport {
            range: Some(range),
            total_down: 260,
            total_up: 130,
            apps: vec![HistoryAppRow {
                exe_path: SYSTEM_EXE.into(),
                app_name: "系统".into(),
                down_bytes: 260,
                up_bytes: 130,
            }],
            buckets: (0..130)
                .map(|n| HistoryBucket {
                    label: n.to_string(),
                    full_label: n.to_string(),
                    down_bytes: 2,
                    up_bytes: 1,
                })
                .collect(),
        };
        render(&ctx, size, vec![], |ui| {
            assert!(
                show_history_view(ui, &mut history, generation as u64, &mut assets, &palette)
                    .is_none()
            );
            let used = ui.min_rect();
            assert!(
                used.right() <= size.x + 1.0 && used.bottom() <= size.y + 1.0,
                "viewport={size:?}, used={used:?}"
            );
        });
    }
    let mut rule = RuleModalState::new(SYSTEM_EXE.into(), "测试应用".into(), None);
    let mut cancelled = false;
    for events in [
        vec![],
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    ] {
        render(&ctx, size, events, |ui| {
            ui.label("监控");
            match rule.show(&ctx, &mut assets, &palette) {
                RuleModalOutcome::Open => {}
                RuleModalOutcome::Cancel => cancelled = true,
                _ => panic!("关闭弹窗不应改动已有规则"),
            }
        });
    }
    assert!(cancelled);
}

fn assert_modal_fits(ctx: &egui::Context, id: &str, size: Vec2) {
    let bounds = ctx.memory(|mem| mem.area_rect(egui::Id::new(id))).unwrap();
    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size).expand(1.0);
    assert!(
        viewport.contains_rect(bounds),
        "{id} viewport={size:?} actual={bounds:?}"
    );
}

#[test]
fn settings_quota_and_confirmation_fit_supported_window_heights() {
    use crate::types::{AppRule, QuotaAction, QuotaConfig};
    use crate::updater::UpdateState;
    let mut assets = AppAssets::default();
    let mut rule = AppRule::new(SYSTEM_EXE);
    rule.quota = Some(QuotaConfig {
        enabled: true,
        action: QuotaAction::Throttle {
            down_limit: Some(2048),
            up_limit: Some(1024),
        },
        ..Default::default()
    });
    for height in [580.0, 680.0, 700.0, 740.0] {
        let size = Vec2::new(960.0, height);
        let ctx = egui::Context::default();
        let palette = apply_theme(&ctx, false);
        let mut model = AppSettings::default();
        let mut settings = SettingsModal::default();
        settings.visible = true;
        let failed = UpdateState::Error("网络不可用".repeat(20));
        let mut quota = RuleModalState::new(SYSTEM_EXE.into(), "应用".into(), Some(&rule));
        let mut confirm = BlockConfirmModal::new(SYSTEM_EXE.into(), "应用".into());
        for _ in 0..3 {
            render(&ctx, size, vec![], |ui| {
                ui.label("设置");
                let result = settings.show(&ctx, &mut model, &failed, &palette);
                assert!(!result.settings_changed && result.update_action.is_none());
            });
        }
        assert_modal_fits(&ctx, "settings_modal_area", size);
        for _ in 0..3 {
            render(&ctx, size, vec![], |ui| {
                ui.label("配额");
                assert!(matches!(
                    quota.show(&ctx, &mut assets, &palette),
                    RuleModalOutcome::Open
                ));
            });
        }
        assert_modal_fits(&ctx, "rule_modal_window", size);
        for _ in 0..3 {
            render(&ctx, size, vec![], |ui| {
                ui.label("确认");
                assert!(matches!(
                    confirm.show(&ctx, &mut assets, &palette),
                    BlockConfirmOutcome::Open
                ));
            });
        }
        assert_modal_fits(&ctx, "block_confirm_modal_area", size);
    }
}
