//! 后端运行时编排：
//! - 完整模式：WinDivert FLOW 事件 + WinDivert NETWORK 抓包限速 + 只读 Loopback 代理旁路
//!   + DNS ETW 实时域名订阅 + Drainer + Aggregator
//! - 降级模式：当未提权或驱动受阻时，自动回退为只读 Socket/网卡扫描 + 历史分析查询模式，不闪退
//! - 聚合、账本、事件通道各自维护独立状态，界面线程不直接访问 SQLite。

mod accounting;
pub mod adapters;
mod aggregator;
mod events;
pub use events::UiEvents;
pub mod app_meta;
pub mod diagnose;
pub mod dns_etw;
pub mod engine;
pub mod estats;
pub mod flows;
pub mod inspect;
mod packet;
pub mod quota;
mod shaping;
pub mod sockets;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use crossbeam_channel::Receiver;
use eframe::egui;
use windivert::prelude::*;

use crate::storage::db::TrafficDb;
use crate::types::{CaptureMode, Command};
use aggregator::Aggregator;

/// 采样节拍同时限定握手归属的等待时间，避免未确认的计数长期滞留。
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// 跨后端线程共享状态（严守单锁纪律，避免死锁）。
pub(crate) struct Shared {
    pub flows: Mutex<flows::FlowTable>,
    pub domains: Arc<Mutex<inspect::DomainCache>>,
    dns_session: Arc<dns_etw::DnsSession>,
    shaper: Mutex<shaping::Shaper>,
    pub has_active_controls: AtomicBool,
    pub killed_flows: Mutex<HashMap<flows::FlowKey, Instant>>,
    pub has_killed_flows: AtomicBool,
    pub drainer_wake: (Mutex<bool>, Condvar),
    pub ui_ctx: Arc<Mutex<Option<egui::Context>>>,
    pub running: Arc<AtomicBool>,
    pub paused: AtomicBool,
}

impl Shared {
    fn new() -> Self {
        Self {
            flows: Mutex::new(flows::FlowTable::new()),
            domains: Arc::default(),
            dns_session: Arc::default(),
            shaper: Mutex::default(),
            has_active_controls: AtomicBool::new(false),
            killed_flows: Mutex::default(),
            has_killed_flows: AtomicBool::new(false),
            drainer_wake: (Mutex::new(false), Condvar::new()),
            ui_ctx: Arc::default(),
            running: Arc::new(AtomicBool::new(true)),
            paused: AtomicBool::new(false),
        }
    }

    fn stop(&self) {
        self.running.store(false, Ordering::Release);
        self.notify_drainer();
    }

    fn replace_controls(&self, controls: HashMap<String, quota::EffectiveControl>) {
        let mut shaper = self.shaper.lock().unwrap();
        let changed = shaper.replace_controls(controls);
        self.has_active_controls
            .store(shaper.active(), Ordering::Release);
        drop(shaper);
        if changed {
            self.notify_drainer();
        }
    }

    pub fn notify_drainer(&self) {
        let (lock, cv) = &self.drainer_wake;
        let mut pending = lock.lock().unwrap();
        *pending = true;
        cv.notify_one();
    }

    pub fn wait_drainer(&self, timeout: Option<Duration>) {
        let (lock, cv) = &self.drainer_wake;
        let pending = lock.lock().unwrap();
        let idle = |pending: &mut bool| !*pending && self.running.load(Ordering::Acquire);
        let mut pending = match timeout {
            Some(wait) => cv.wait_timeout_while(pending, wait, idle).unwrap().0,
            None => cv.wait_while(pending, idle).unwrap(),
        };
        *pending = false;
    }

    pub fn wake_ui(&self) {
        let ctx = self.ui_ctx.lock().unwrap().clone();
        if let Some(ctx) = ctx {
            // 数据已在通道中，只需绘制一次。egui 对零延迟请求会额外安排一帧。
            ctx.request_repaint_after(Duration::from_millis(1));
        }
    }
}

/// 生命周期由主线程持有，窗口消失后仍等待最后一次事务提交。
pub struct Backend {
    pub mode: CaptureMode,
    pub events: UiEvents,
    pub ui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    shared: Arc<Shared>,
    aggregator: JoinHandle<anyhow::Result<()>>,
    workers: Vec<JoinHandle<()>>,
}

impl Backend {
    pub fn join(self) -> anyhow::Result<()> {
        let result = self.aggregator.join();
        self.shared.stop();
        self.shared.dns_session.stop();

        // WinDivert 只读线程可能阻塞在 recv。等待正在收尾的线程，空闲接收由进程退出释放。
        let deadline = Instant::now() + Duration::from_millis(250);
        while self.workers.iter().any(|worker| !worker.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        for worker in self.workers {
            if worker.is_finished() && worker.join().is_err() {
                tracing::error!("后台线程异常退出");
            }
        }
        result.map_err(|_| anyhow::anyhow!("聚合线程异常退出"))?
    }
}

pub fn start(
    db: TrafficDb,
    cmd_rx: Receiver<Command>,
    initial_ui_visible: bool,
) -> anyhow::Result<Backend> {
    let shared = Arc::new(Shared::new());
    // 先扫描网卡和进程，避免初始化期间已开始拦截而无人接收数据包。
    shared.flows.lock().unwrap().bootstrap();
    let (publishers, events) = events::channels();
    let (runtime, engine_handle) =
        Aggregator::new(shared.clone(), db, publishers, initial_ui_visible, || {
            engine::open_network_handle().map_err(|err| diagnose::explain_open_error(&err))
        })?;
    let mode = runtime.mode.clone();
    if let CaptureMode::Degraded { reason } = &mode {
        tracing::warn!("WinDivert unavailable, starting in degraded mode: {reason}");
    }
    let mut workers = Vec::new();
    if let Some(ref handle) = engine_handle {
        workers.push(spawn_named("netpulse-flow-events", {
            let shared = shared.clone();
            move || run_flow_events(shared)
        })?);
        workers.push(spawn_named("netpulse-engine", {
            let shared = shared.clone();
            let handle = handle.clone();
            move || engine::run_engine(shared, handle)
        })?);
        workers.push(spawn_named("netpulse-loopback-sniff", {
            let shared = shared.clone();
            move || engine::run_loopback_sniffer(shared)
        })?);
        workers.push(spawn_named("netpulse-drainer", {
            let shared = shared.clone();
            let receiver = Arc::downgrade(handle);
            move || engine::run_drainer(shared, receiver)
        })?);
    }

    // 实时订阅 Windows DNS Client ETW（即使开启系统 DoH 也能拿到 PID+IP -> 域名，权限不足时自动静默退出）
    workers.push(spawn_named("netpulse-dns-etw", {
        let domains = shared.domains.clone();
        let running = shared.running.clone();
        let session = shared.dns_session.clone();
        move || dns_etw::run_dns_etw(domains, running, session)
    })?);

    let aggregator = spawn_named("netpulse-aggregator", move || runtime.run(cmd_rx))?;
    Ok(Backend {
        mode,
        events,
        ui_ctx_slot: shared.ui_ctx.clone(),
        shared,
        aggregator,
        workers,
    })
}

fn spawn_named<F, T>(name: &str, f: F) -> anyhow::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    thread::Builder::new()
        .name(name.to_string())
        .spawn(f)
        .with_context(|| format!("failed to spawn {name}"))
}

fn run_flow_events(shared: Arc<Shared>) {
    let mut divert = match WinDivert::flow("true", 0, WinDivertFlags::new()) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("flow-events handle failed: {e}");
            return;
        }
    };
    tracing::info!("flow-events thread started");

    let mut retries = engine::ReceiveRetries::default();
    while shared.running.load(Ordering::Acquire) {
        let packet = match divert.recv(None) {
            Ok(p) => {
                retries.reset();
                p
            }
            Err(err) if retries.retry(&err) => continue,
            Err(_) => break,
        };
        let addr = &packet.address;
        let proto = addr.protocol();
        let local = SocketAddr::new(addr.local_address(), addr.local_port());
        let remote = SocketAddr::new(addr.remote_address(), addr.remote_port());
        let pid = addr.process_id();

        match addr.event() {
            WinDivertEvent::FlowStablished => {
                // OpenProcess 和路径查询可能等待系统，不在持有数据包热路径锁时调用。
                let mut flows = shared.flows.lock().unwrap();
                if !flows.has_pid(pid) {
                    drop(flows);
                    let path = sockets::resolve_pid_path(pid);
                    flows = shared.flows.lock().unwrap();
                    flows.remember_pid(pid, path);
                }
                flows.insert_flow(proto, local, remote, pid);
            }
            WinDivertEvent::FlowDeleted => {
                shared
                    .flows
                    .lock()
                    .unwrap()
                    .remove_owned_flow(proto, local, remote, pid);
            }
            _ => {}
        }
    }
    let _ = divert.close(CloseAction::Nothing);
    tracing::info!("flow-events thread exiting");
}
