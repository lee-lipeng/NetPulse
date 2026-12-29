//! 后端运行时编排：
//! - 完整模式：WinDivert FLOW 事件 + WinDivert NETWORK 抓包限速 + 只读 Loopback 代理旁路
//!   + DNS ETW 实时域名订阅 + Drainer + Aggregator
//! - 降级模式：当未提权或驱动受阻时，自动回退为只读 Socket/网卡扫描 + 历史分析查询模式，不闪退
//! - Aggregator：每秒汇聚快照、按需采集选中程序 TCP EStats、评估配额、定时刷新网卡与 Socket 表、
//!   每 5 秒事务刷盘 SQLite，并处理所有 GUI 控制指令

pub mod adapters;
pub mod app_meta;
pub mod diagnose;
pub mod dns_etw;
pub mod engine;
pub mod estats;
pub mod flows;
pub mod inspect;
pub mod quota;
pub mod sockets;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{Local, NaiveDate};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use eframe::egui;
use windivert::prelude::*;

use crate::storage::db::TrafficDb;
use crate::types::{AppRule, CaptureMode, Command, HistoryReport, QuotaPeriod, Snapshot};

/// 跨后端线程共享状态（严守单锁纪律，避免死锁）。
pub(crate) struct Shared {
    pub flows: Mutex<flows::FlowTable>,
    pub domains: Arc<Mutex<inspect::DomainCache>>,
    pub effective_controls: Mutex<HashMap<String, quota::EffectiveControl>>,
    pub has_active_controls: AtomicBool,
    pub buckets: Mutex<HashMap<engine::BucketKey, engine::ShapedBucket>>,
    pub killed_flows: Mutex<HashMap<flows::FlowKey, Instant>>,
    pub has_killed_flows: AtomicBool,
    pub drainer_wake: (Mutex<bool>, Condvar),
    pub ui_ctx: Arc<Mutex<Option<egui::Context>>>,
    pub running: Arc<AtomicBool>,
    pub paused: AtomicBool,
}

impl Shared {
    pub fn notify_drainer(&self) {
        let (lock, cv) = &self.drainer_wake;
        let mut pending = lock.lock().unwrap();
        *pending = true;
        cv.notify_one();
    }

    pub fn wait_drainer(&self) {
        let (lock, cv) = &self.drainer_wake;
        let mut pending = lock.lock().unwrap();
        while !*pending && self.running.load(Ordering::Relaxed) {
            pending = cv.wait(pending).unwrap();
        }
        *pending = false;
    }

    pub fn wake_ui(&self) {
        if let Some(ctx) = self.ui_ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    }
}

/// 后端运行句柄。
pub struct Backend {
    pub mode: CaptureMode,
    pub snapshot_rx: Receiver<Snapshot>,
    pub history_rx: Receiver<HistoryReport>,
    pub ui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    aggregator: JoinHandle<()>,
    #[allow(dead_code)]
    workers: Vec<JoinHandle<()>>,
}

impl Backend {
    /// 等待聚合器线程将未落盘的流量增量安全写入 SQLite 后退出。
    pub fn join(self) {
        let _ = self.aggregator.join();
    }
}

/// 启动后端服务（若驱动打开失败自动进入降级只读模式，而不是让应用崩溃）。
pub fn start(
    db_path: PathBuf,
    cmd_rx: Receiver<Command>,
    initial_ui_visible: bool,
) -> anyhow::Result<Backend> {
    let mut db = TrafficDb::open(&db_path)?;
    let initial_rules = db.load_rules().unwrap_or_default();

    let (mode, engine_handle) = match engine::open_network_handle() {
        Ok(h) => (CaptureMode::FullDriver, Some(Arc::new(h))),
        Err(err) => {
            let reason = diagnose::explain_open_error(&err);
            tracing::warn!("WinDivert unavailable, starting in degraded mode: {reason}");
            (CaptureMode::Degraded { reason }, None)
        }
    };

    let running = Arc::new(AtomicBool::new(true));
    let domains = Arc::new(Mutex::new(inspect::DomainCache::default()));
    let ui_ctx_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

    let shared = Arc::new(Shared {
        flows: Mutex::new(flows::FlowTable::new()),
        domains: domains.clone(),
        effective_controls: Mutex::new(HashMap::new()),
        has_active_controls: AtomicBool::new(false),
        buckets: Mutex::new(HashMap::new()),
        killed_flows: Mutex::new(HashMap::new()),
        has_killed_flows: AtomicBool::new(false),
        drainer_wake: (Mutex::new(false), Condvar::new()),
        ui_ctx: ui_ctx_slot.clone(),
        running: running.clone(),
        paused: AtomicBool::new(false),
    });

    // 先加载网卡画像与已存连接
    shared.flows.lock().unwrap().bootstrap();

    // 有界最新值槽：防止隐藏/效率模式挂起时旧快照无限堆积
    let (snapshot_tx, snapshot_rx) = bounded::<Snapshot>(1);
    let snapshot_drain_rx = snapshot_rx.clone();
    let (history_tx, history_rx) = unbounded::<HistoryReport>();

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
            let handle = handle.clone();
            move || engine::run_drainer(shared, handle)
        })?);
    }

    // 实时订阅 Windows DNS Client ETW（即使开启系统 DoH 也能拿到 PID+IP -> 域名，权限不足时自动静默退出）
    workers.push(spawn_named("netpulse-dns-etw", {
        let domains = domains.clone();
        let running = running.clone();
        move || dns_etw::run_dns_etw(domains, running)
    })?);

    let mode_for_agg = mode.clone();
    let handle_for_agg = engine_handle.clone();
    let aggregator = spawn_named("netpulse-aggregator", {
        let shared = shared.clone();
        move || {
            run_aggregator(
                shared,
                &mut db,
                initial_rules,
                mode_for_agg,
                handle_for_agg,
                cmd_rx,
                snapshot_tx,
                snapshot_drain_rx,
                history_tx,
                initial_ui_visible,
            )
        }
    })?;

    Ok(Backend {
        mode,
        snapshot_rx,
        history_rx,
        ui_ctx_slot,
        aggregator,
        workers,
    })
}

fn spawn_named<F>(name: &str, f: F) -> anyhow::Result<JoinHandle<()>>
where
    F: FnOnce() + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_string())
        .spawn(f)
        .with_context(|| format!("failed to spawn {name}"))
}

fn run_flow_events(shared: Arc<Shared>) {
    let divert = match WinDivert::flow("true", 0, WinDivertFlags::new()) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("flow-events handle failed: {e}");
            return;
        }
    };
    tracing::info!("flow-events thread started");

    while shared.running.load(Ordering::Relaxed) {
        let packet = match divert.recv(None) {
            Ok(p) => p,
            Err(WinDivertError::Recv(WinDivertRecvError::NoData)) => break,
            Err(e) => {
                tracing::debug!("flow-events recv error: {e}");
                continue;
            }
        };
        let addr = &packet.address;
        let proto = addr.protocol();
        let local = SocketAddr::new(addr.local_address(), addr.local_port());
        let remote = SocketAddr::new(addr.remote_address(), addr.remote_port());
        let pid = addr.process_id();

        match addr.event() {
            WinDivertEvent::FlowStablished => {
                shared
                    .flows
                    .lock()
                    .unwrap()
                    .insert_flow(proto, local, remote, pid);
            }
            WinDivertEvent::FlowDeleted => {
                shared
                    .flows
                    .lock()
                    .unwrap()
                    .remove_flow(proto, local, remote);
            }
            _ => {}
        }
    }
    tracing::info!("flow-events thread exiting");
}

struct QuotaCache {
    day: NaiveDate,
    daily: HashMap<String, u64>,
    weekly: HashMap<String, u64>,
    monthly: HashMap<String, u64>,
}

impl QuotaCache {
    fn load(db: &TrafficDb) -> Self {
        let now = Local::now();
        Self {
            day: now.date_naive(),
            daily: db
                .query_quota_baselines(QuotaPeriod::Daily, now)
                .unwrap_or_default(),
            weekly: db
                .query_quota_baselines(QuotaPeriod::Weekly, now)
                .unwrap_or_default(),
            monthly: db
                .query_quota_baselines(QuotaPeriod::Monthly, now)
                .unwrap_or_default(),
        }
    }

    fn reload_if_day_changed(&mut self, db: &TrafficDb) {
        let today = Local::now().date_naive();
        if today != self.day {
            *self = Self::load(db);
        }
    }

    fn add_delta(&mut self, exe: &str, bytes: u64) {
        if bytes == 0 {
            return;
        }
        *self.daily.entry(exe.to_string()).or_default() += bytes;
        *self.weekly.entry(exe.to_string()).or_default() += bytes;
        *self.monthly.entry(exe.to_string()).or_default() += bytes;
    }
}

fn flush_pending(db: &mut TrafficDb, pending: &mut HashMap<String, (String, u64, u64)>) {
    if pending.is_empty() {
        return;
    }
    let batch: Vec<(String, String, u64, u64)> = pending
        .drain()
        .map(|(exe, (name, d, u))| (exe, name, d, u))
        .collect();
    if let Err(e) = db.record_deltas(Local::now(), &batch) {
        tracing::warn!("failed to flush traffic deltas to sqlite: {e}");
    }
}

fn clear_buckets_for(shared: &Shared, exe_key: &str) {
    shared
        .buckets
        .lock()
        .unwrap()
        .retain(|(exe, _), _| exe != exe_key);
}

fn update_effective_controls(
    shared: &Shared,
    rules: &HashMap<String, AppRule>,
    session_totals: &HashMap<String, u64>,
    quota_cache: &QuotaCache,
) -> HashMap<String, crate::types::QuotaStatus> {
    let (statuses, eff) = quota::evaluate_controls(
        rules,
        session_totals,
        &quota_cache.daily,
        &quota_cache.weekly,
        &quota_cache.monthly,
    );
    let mut guard = shared.effective_controls.lock().unwrap();
    let active = !eff.is_empty();
    *guard = eff;
    shared.has_active_controls.store(active, Ordering::Release);
    statuses
}

/// 覆盖式发布最新快照：若前端尚未消费旧快照（如隐藏在托盘或系统挂起），丢旧保新且永不阻塞。
fn publish_snapshot(
    tx: &Sender<Snapshot>,
    drain_rx: &Receiver<Snapshot>,
    snap: Snapshot,
) -> bool {
    match tx.try_send(snap) {
        Ok(()) => true,
        Err(TrySendError::Full(latest)) => {
            let _ = drain_rx.try_recv();
            !matches!(tx.try_send(latest), Err(TrySendError::Disconnected(_)))
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_aggregator(
    shared: Arc<Shared>,
    db: &mut TrafficDb,
    mut rules: HashMap<String, AppRule>,
    mode: CaptureMode,
    engine_handle: Option<Arc<engine::EngineHandle>>,
    cmd_rx: Receiver<Command>,
    snapshot_tx: Sender<Snapshot>,
    snapshot_drain_rx: Receiver<Snapshot>,
    history_tx: Sender<HistoryReport>,
    initial_ui_visible: bool,
) {
    tracing::info!("aggregator thread started");
    let tick_1s = crossbeam_channel::tick(Duration::from_secs(1));
    let tick_table = crossbeam_channel::tick(Duration::from_secs(2));
    let tick_adapters = crossbeam_channel::tick(Duration::from_secs(5));
    // 将常驻 SQLite 事务刷盘周期调整为 15s（查历史和退出前仍会立即刷盘），显著降低后台磁盘写 I/O
    let tick_flush = crossbeam_channel::tick(Duration::from_secs(15));
    let tick_prune = crossbeam_channel::tick(Duration::from_secs(3600));

    let mut pending_deltas: HashMap<String, (String, u64, u64)> = HashMap::new();
    let mut quota_cache = QuotaCache::load(db);
    let mut session_totals: HashMap<String, u64> = HashMap::new();
    let mut inspected_exe: Option<String> = None;
    let mut estats_tracker = estats::EstatsTracker::default();
    let mut tick_count: u64 = 0;
    let mut ui_visible = initial_ui_visible;
    let mut rules_version: u64 = 0;
    let mut last_hidden_tray_key: Option<(u64, u64, bool, u64)> = None;
    let mut last_hidden_wake = Instant::now() - Duration::from_secs(10);

    let _ = update_effective_controls(&shared, &rules, &session_totals, &quota_cache);

    loop {
        crossbeam_channel::select! {
            recv(cmd_rx) -> msg => {
                match msg {
                    Ok(Command::SetRule(mut rule)) => {
                        rule.exe_path = rule.exe_path.to_lowercase();
                        let key = rule.exe_path.clone();
                        if rule.has_any_control() {
                            if let Err(e) = db.save_rule(&rule) {
                                tracing::warn!("save_rule failed: {e}");
                            }
                            rules.insert(key.clone(), rule);
                        } else {
                            let _ = db.delete_rule(&key);
                            rules.remove(&key);
                        }
                        rules_version = rules_version.wrapping_add(1);
                        clear_buckets_for(&shared, &key);
                        let _ = update_effective_controls(&shared, &rules, &session_totals, &quota_cache);
                    }
                    Ok(Command::RemoveRule(path)) => {
                        let key = path.to_lowercase();
                        rules.remove(&key);
                        rules_version = rules_version.wrapping_add(1);
                        let _ = db.delete_rule(&key);
                        clear_buckets_for(&shared, &key);
                        let _ = update_effective_controls(&shared, &rules, &session_totals, &quota_cache);
                    }
                    Ok(Command::ToggleBlock { exe_path, blocked }) => {
                        let key = exe_path.to_lowercase();
                        let entry = rules
                            .entry(key.clone())
                            .or_insert_with(|| AppRule::new(&key));
                        entry.blocked = blocked;
                        if blocked {
                            entry.enabled = true;
                        }
                        if entry.has_any_control() {
                            let _ = db.save_rule(entry);
                        } else {
                            rules.remove(&key);
                            let _ = db.delete_rule(&key);
                        }
                        rules_version = rules_version.wrapping_add(1);
                        clear_buckets_for(&shared, &key);
                        let _ = update_effective_controls(&shared, &rules, &session_totals, &quota_cache);
                    }
                    Ok(Command::ToggleRuleEnabled { exe_path, enabled }) => {
                        let key = exe_path.to_lowercase();
                        if let Some(rule) = rules.get_mut(&key) {
                            rule.enabled = enabled;
                            rules_version = rules_version.wrapping_add(1);
                            let _ = db.save_rule(rule);
                            if !enabled {
                                clear_buckets_for(&shared, &key);
                            }
                            let _ = update_effective_controls(&shared, &rules, &session_totals, &quota_cache);
                        }
                    }
                    Ok(Command::ResetSessionStats) => {
                        shared.flows.lock().unwrap().reset_session();
                        session_totals.clear();
                    }
                    Ok(Command::SetPaused(p)) => {
                        shared.paused.store(p, Ordering::Relaxed);
                        if p {
                            shared.notify_drainer();
                        }
                    }
                    Ok(Command::QueryHistory(range)) => {
                        flush_pending(db, &mut pending_deltas);
                        match db.query_history(range, Local::now()) {
                            Ok(report) => {
                                let _ = history_tx.send(report);
                                shared.wake_ui();
                            }
                            Err(e) => tracing::warn!("query_history({range:?}) failed: {e}"),
                        }
                    }
                    Ok(Command::ClearHistory) => {
                        pending_deltas.clear();
                        if let Err(e) = db.clear_history() {
                            tracing::warn!("clear_history failed: {e}");
                        }
                        quota_cache = QuotaCache::load(db);
                    }
                    Ok(Command::InspectProcess(opt)) => {
                        inspected_exe = opt.map(|s| s.to_lowercase());
                    }
                    Ok(Command::KillConnection { protocol, local, remote }) => {
                        // 1. 短时丢弃该 5 元组残留包
                        {
                            let mut killed = shared.killed_flows.lock().unwrap();
                            killed.insert(
                                flows::FlowKey::new(protocol, local, remote),
                                Instant::now() + Duration::from_secs(3),
                            );
                            shared.has_killed_flows.store(true, Ordering::Release);
                        }
                        // 2. TCP 连接：尝试 SetTcpEntry + WinDivert 双向 RST
                        if protocol == sockets::IPPROTO_TCP {
                            let rst_ctx = shared
                                .flows
                                .lock()
                                .unwrap()
                                .tcp_reset_context(local, remote);
                            let _ = estats::delete_tcp_v4_connection(local, remote);
                            if let (Some(handle), Some(ctx)) = (engine_handle.as_ref(), rst_ctx) {
                                engine::inject_tcp_rst(handle, local, remote, ctx);
                            }
                        }
                        // 3. 立即从流表移除以便 UI 迅速反馈
                        shared.flows.lock().unwrap().remove_flow(protocol, local, remote);
                    }
                    Ok(Command::SaveSettings(settings)) => {
                        if let Err(e) = db.save_settings(&settings) {
                            tracing::warn!("save_settings failed: {e}");
                        }
                    }
                    Ok(Command::SetUiVisible(visible)) => {
                        let was_hidden = !ui_visible;
                        ui_visible = visible;
                        if visible && was_hidden {
                            // 窗口从托盘恢复显示时立即补发完整 UI 快照，无需等待下一次 1 Hz tick
                            let estats_map = if let Some(ref exe) = inspected_exe {
                                let conns = shared
                                    .flows
                                    .lock()
                                    .unwrap()
                                    .established_tcp_conns_for_exe(exe);
                                estats_tracker.sample_connections(&conns)
                            } else {
                                HashMap::new()
                            };
                            let mut out = shared.flows.lock().unwrap().build_ui_view(&estats_map);
                            fill_connection_domains(&shared, &mut out.processes, false);
                            let quota_statuses = update_effective_controls(
                                &shared,
                                &rules,
                                &out.session_totals,
                                &quota_cache,
                            );
                            for (exe, status) in quota_statuses {
                                if let Some(p) = out.processes.get_mut(&exe) {
                                    p.quota_status = Some(status);
                                }
                            }
                            let snap = build_snapshot(
                                &mode,
                                &rules,
                                out,
                                shared.paused.load(Ordering::Relaxed),
                            );
                            if publish_snapshot(&snapshot_tx, &snapshot_drain_rx, snap) {
                                shared.wake_ui();
                            }
                        }
                    }
                    Ok(Command::Shutdown) | Err(_) => {
                        tracing::info!("aggregator shutting down, flushing sqlite deltas");
                        shared.running.store(false, Ordering::Relaxed);
                        shared.notify_drainer();
                        dns_etw::stop_dns_etw_session();
                        flush_pending(db, &mut pending_deltas);
                        break;
                    }
                }
            }
            recv(tick_table) -> _ => {
                let known = shared.flows.lock().unwrap().known_pid_paths();
                let snap = sockets::query_socket_tables(&known);
                shared.flows.lock().unwrap().apply_socket_snapshot(snap);
            }
            recv(tick_adapters) -> _ => {
                let catalog = adapters::AdapterCatalog::refresh();
                shared.flows.lock().unwrap().update_adapters(catalog);
            }
            recv(tick_flush) -> _ => {
                flush_pending(db, &mut pending_deltas);
            }
            recv(tick_prune) -> _ => {
                let _ = db.prune_old_buckets(Local::now());
            }
            recv(tick_1s) -> _ => {
                tick_count = tick_count.wrapping_add(1);
                quota_cache.reload_if_day_changed(db);

                // 按需对当前展开检查的单个程序采样 TCP EStats（仅在窗口可见时执行）
                let estats_map = if ui_visible
                    && let Some(ref exe) = inspected_exe
                {
                    let conns = shared
                        .flows
                        .lock()
                        .unwrap()
                        .established_tcp_conns_for_exe(exe);
                    estats_tracker.sample_connections(&conns)
                } else {
                    HashMap::new()
                };

                let mut out = shared
                    .flows
                    .lock()
                    .unwrap()
                    .snapshot_with_detail(&estats_map, ui_visible);

                let should_prune_domains = tick_count.is_multiple_of(60);
                if ui_visible || should_prune_domains {
                    fill_connection_domains(&shared, &mut out.processes, should_prune_domains);
                }

                for (exe, name, down, up) in std::mem::take(&mut out.deltas) {
                    let e = pending_deltas
                        .entry(exe.clone())
                        .or_insert_with(|| (name.clone(), 0, 0));
                    e.0 = name;
                    e.1 = e.1.saturating_add(down);
                    e.2 = e.2.saturating_add(up);
                    quota_cache.add_delta(&exe, down.saturating_add(up));
                }

                session_totals = std::mem::take(&mut out.session_totals);
                let quota_statuses =
                    update_effective_controls(&shared, &rules, &session_totals, &quota_cache);

                if ui_visible {
                    for (exe, status) in quota_statuses {
                        if let Some(p) = out.processes.get_mut(&exe) {
                            p.quota_status = Some(status);
                        }
                    }
                    let snap = build_snapshot(
                        &mode,
                        &rules,
                        out,
                        shared.paused.load(Ordering::Relaxed),
                    );
                    if !publish_snapshot(&snapshot_tx, &snapshot_drain_rx, snap) {
                        shared.running.store(false, Ordering::Relaxed);
                        shared.notify_drainer();
                        dns_etw::stop_dns_etw_session();
                        flush_pending(db, &mut pending_deltas);
                        break;
                    }
                    shared.wake_ui();
                } else {
                    // 隐藏在系统托盘时：仅在规则/暂停变更，或网速变动且满足 2 秒节流时才唤醒主线程刷新托盘
                    let paused = shared.paused.load(Ordering::Relaxed);
                    let tray_key = (out.total_down_rate, out.total_up_rate, paused, rules_version);
                    let urgent = last_hidden_tray_key
                        .is_none_or(|(_, _, prev_p, prev_r)| prev_p != paused || prev_r != rules_version);
                    let changed = last_hidden_tray_key != Some(tray_key);
                    let due = last_hidden_wake.elapsed() >= Duration::from_secs(2);
                    if urgent || (changed && due) {
                        last_hidden_tray_key = Some(tray_key);
                        last_hidden_wake = Instant::now();
                        let snap = build_snapshot(&mode, &rules, out, paused);
                        if !publish_snapshot(&snapshot_tx, &snapshot_drain_rx, snap) {
                            shared.running.store(false, Ordering::Relaxed);
                            shared.notify_drainer();
                            dns_etw::stop_dns_etw_session();
                            flush_pending(db, &mut pending_deltas);
                            break;
                        }
                        shared.wake_ui();
                    }
                }
            }
        }
    }

    tracing::info!("aggregator thread exiting");
}

fn fill_connection_domains(
    shared: &Shared,
    processes: &mut HashMap<String, crate::types::ProcessStats>,
    prune: bool,
) {
    let mut doms = shared.domains.lock().unwrap();
    if prune {
        doms.prune(Local::now().timestamp());
    }
    for ps in processes.values_mut() {
        for cn in &mut ps.connections {
            if cn.domain.is_none()
                && let Some(rem) = cn.remote
            {
                cn.domain = doms.lookup(cn.pid, rem.ip());
            }
        }
    }
}

fn build_snapshot(
    mode: &CaptureMode,
    rules: &HashMap<String, AppRule>,
    out: flows::FlowSnapshotOut,
    paused: bool,
) -> Snapshot {
    Snapshot {
        mode: mode.clone(),
        processes: out.processes,
        rules: rules.clone(),
        adapters: out.adapters,
        is_metered: out.is_metered,
        system_proxy_server: out.system_proxy_server,
        has_tun_adapter: out.has_tun_adapter,
        total_down_rate: out.total_down_rate,
        total_up_rate: out.total_up_rate,
        session_total_down: out.session_total_down,
        session_total_up: out.session_total_up,
        global_down_history: out.global_down_history,
        global_up_history: out.global_up_history,
        paused,
    }
}
