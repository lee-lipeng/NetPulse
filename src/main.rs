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

fn main() {
    if let Err(err) = run() {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::{HSTRING, w};

        tracing::error!("{err:#}");
        let message = HSTRING::from(format!("{err:#}"));
        // Release 没有控制台，启动或退出失败时必须给出可见诊断。
        unsafe { MessageBoxW(None, &message, w!("NetPulse"), MB_OK | MB_ICONERROR) };
    }
}

fn run() -> anyhow::Result<()> {
    let wait_prev = std::env::args_os().any(|a| a == elevation::RELAUNCH_FLAG);
    let start_hidden = std::env::args_os().any(|a| a == autostart::START_MINIMIZED_FLAG);
    let _instance_lock = match single_instance::acquire(wait_prev) {
        Some(lock) => lock,
        None => return Ok(()),
    };

    setup_logging();

    let db = TrafficDb::open(&storage::default_db_path())?;
    let settings = db.load_settings();

    // 按系统语言或用户已保存偏好初始化多语言环境
    i18n::apply_language_setting(&settings.language);

    let (cmd_tx, cmd_rx) = unbounded::<Command>();
    let backend = backend::start(db, cmd_rx, !start_hidden)?;

    let initial_mode = backend.mode.clone();
    let events = backend.events.clone();
    let ui_ctx_slot = backend.ui_ctx_slot.clone();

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
                settings,
                initial_mode,
                events,
                cmd_tx,
                ui_ctx_slot,
                start_hidden,
            )))
        }),
    );

    // 等待聚合线程完成 SQLite 刷盘再退出进程
    backend.join()?;
    result.map_err(|err| anyhow::anyhow!("{err}"))
}

/// 规避旧版 Intel 显卡驱动在 Vulkan 初始化阶段的崩溃，优先使用 DX12 与 GL；
/// 同时按轻量 2D 桌面工具特征收敛 GPU 选卡、子分配块与描述符堆，避免默认游戏级预分配吃掉数百 MB 内存。
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use std::sync::Arc;

    use eframe::{egui_wgpu, wgpu};

    const MIB: u64 = 1024 * 1024;

    let mut options = egui_wgpu::WgpuConfiguration::default();
    // 单帧低延迟缓冲：减少交换链多余后备缓冲显存并降低输入延迟
    options.surface.desired_maximum_frame_latency = Some(1);

    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        setup.instance_descriptor.backends =
            wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::GL);
        // 沿用 HighPerformance 优先选用主显示/独立显卡，避免双显卡主机误选多年未更新的副核显旧驱动导致 DX12 崩溃
        setup.power_preference =
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance);
        setup.device_descriptor = Arc::new(|adapter| {
            let info = adapter.get_info();
            tracing::info!(
                "selected wgpu adapter: {} ({:?}, {:?})",
                info.name,
                info.backend,
                info.device_type
            );
            let adapter_limits = adapter.limits();
            let base_limits = wgpu::Limits::downlevel_webgl2_defaults();
            wgpu::DeviceDescriptor {
                label: Some("netpulse wgpu device"),
                required_limits: wgpu::Limits {
                    // 支持 4K/多屏与字形图集，同时将 DX12 CBV/SRV/UAV 描述符堆从默认 1_000_000 收敛到 4096
                    max_texture_dimension_2d: adapter_limits.max_texture_dimension_2d.min(8192),
                    max_non_sampler_bindings: adapter_limits.max_non_sampler_bindings.min(4096),
                    ..base_limits
                },
                // 将 DX12 子分配器最小块从默认的 128 MiB / 64 MiB 降至 4 MiB / 4 MiB
                memory_hints: wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: (4 * MIB)..(16 * MIB),
                },
                ..Default::default()
            }
        });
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
