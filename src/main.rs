//! NetPulse — Windows 进程级实时网络监控、历史流量分析与单程序限速工具。

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod autostart;
mod backend;
mod elevation;
mod i18n;
mod icon;
mod single_instance;
mod storage;
mod tray;
mod types;
mod ui;
mod units;
mod updater;

use crossbeam_channel::unbounded;

use crate::storage::db::TrafficDb;
use crate::types::Command;

fn main() -> eframe::Result {
    let wait_prev = std::env::args().any(|a| a == "--elevated-relaunch");
    let start_hidden = std::env::args().any(|a| a == autostart::START_MINIMIZED_FLAG);
    let _instance_lock = match single_instance::acquire(wait_prev) {
        Some(lock) => lock,
        None => return Ok(()),
    };

    setup_logging();

    let db_path = storage::default_db_path();
    let settings = TrafficDb::open(&db_path)
        .map(|db| db.load_settings())
        .unwrap_or_default();

    // 按系统语言或用户已保存偏好初始化多语言环境
    i18n::apply_language_setting(&settings.language);

    let (cmd_tx, cmd_rx) = unbounded::<Command>();
    let backend = backend::start(db_path.clone(), cmd_rx).expect("failed to initialize backend");

    let initial_mode = backend.mode.clone();
    let snapshot_rx = backend.snapshot_rx.clone();
    let history_rx = backend.history_rx.clone();

    let app_icon = eframe::egui::IconData {
        rgba: icon::rgba(),
        width: icon::SIZE,
        height: icon::SIZE,
    };

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([960.0, 580.0])
            .with_visible(!start_hidden)
            .with_icon(app_icon)
            .with_title("NetPulse"),
        wgpu_options: wgpu_options(),
        ..Default::default()
    };

    let result = eframe::run_native(
        "NetPulse",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(ui::NetPulseApp::new(
                cc,
                db_path,
                settings,
                initial_mode,
                snapshot_rx,
                history_rx,
                cmd_tx,
                start_hidden,
            )))
        }),
    );

    // 等待聚合线程完成 SQLite 刷盘再退出进程
    backend.join();
    result
}

/// 规避旧版 Intel 显卡驱动在 Vulkan 初始化阶段的崩溃，优先使用 DX12 与 GL。
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::{egui_wgpu, wgpu};

    let mut options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        setup.instance_descriptor.backends =
            wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::GL);
    }
    options
}

fn setup_logging() {
    if cfg!(debug_assertions) {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .try_init();
    } else {
        let log_path = storage::app_data_dir().join("netpulse.log");
        if let Ok(file) = std::fs::File::create(log_path) {
            let _ = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
        }
    }
}
