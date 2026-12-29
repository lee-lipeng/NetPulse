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
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{Local, NaiveDate};
use crossbeam_channel::{Receiver, Sender, unbounded};
use windivert::prelude::*;

use crate::storage::db::TrafficDb;
use crate::types::{AppRule, CaptureMode, Command, HistoryReport, QuotaPeriod, Snapshot};

/// 跨后端线程共享状态（严守单锁纪律，避免死锁）。
pub(crate) struct Shared {
    pub flows: Mutex<flows::FlowTable>,
    pub domains: Arc<Mutex<inspect::DomainCache>>,
    pub effective_controls: Mutex<HashMap<String, quota::EffectiveControl>>,
    pub buckets: Mutex<HashMap<engine::BucketKey, engine::ShapedBucket>>,
    pub killed_flows: Mutex<HashMap<flows::FlowKey, Instant>>,
    pub running: Arc<AtomicBool>,
    pub paused: AtomicBool,
}

/// 后端运行句柄。
pub struct Backend {
    pub mode: CaptureMode,
    pub snapshot_rx: Receiver<Snapshot>,
    pub history_rx: Receiver<HistoryReport>,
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
pub fn start(db_path: PathBuf, cmd_rx: Receiver<Command>) -> anyhow::Result<Backend> {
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

    let shared = Arc::new(Shared {
        flows: Mutex::new(flows::FlowTable::new()),
        domains: domains.clone(),
        effective_controls: Mutex::new(HashMap::new()),
        buckets: Mutex::new(HashMap::new()),
        killed_flows: Mutex::new(HashMap::new()),
        running: running.clone(),
        paused: AtomicBool::new(false),
    });

    // 先加载网卡画像与已存连接
    shared.flows.lock().unwrap().bootstrap();

    let (snapshot_tx, snapshot_rx) = unbounded::<Snapshot>();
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
                history_tx,
            )
        }
    })?;

    Ok(Backend {
        mode,
        snapshot_rx,
        history_rx,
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

#[allow(clippy::too_many_arguments)]
fn run_aggregator(
    shared: Arc<Shared>,
    db: &mut TrafficDb,
    mut rules: HashMap<String, AppRule>,
    mode: CaptureMode,
    engine_handle: Option<Arc<engine::EngineHandle>>,
    cmd_rx: Receiver<Command>,
    snapshot_tx: Sender<Snapshot>,
    history_tx: Sender<HistoryReport>,
) {
    tracing::info!("aggregator thread started");
    let tick_1s = crossbeam_channel::tick(Duration::from_secs(1));
    let tick_table = crossbeam_channel::tick(Duration::from_secs(2));
    let tick_adapters = crossbeam_channel::tick(Duration::from_secs(5));
    let tick_flush = crossbeam_channel::tick(Duration::from_secs(5));
    let tick_prune = crossbeam_channel::tick(Duration::from_secs(3600));

    let mut pending_deltas: HashMap<String, (String, u64, u64)> = HashMap::new();
    let mut quota_cache = QuotaCache::load(db);
    let mut session_totals: HashMap<String, u64> = HashMap::new();
    let mut inspected_exe: Option<String> = None;
    let mut estats_tracker = estats::EstatsTracker::default();
    let mut tick_count: u64 = 0;

    {
        let (_, eff) = quota::evaluate_controls(
            &rules,
            &session_totals,
            &quota_cache.daily,
            &quota_cache.weekly,
            &quota_cache.monthly,
        );
        *shared.effective_controls.lock().unwrap() = eff;
    }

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
                        clear_buckets_for(&shared, &key);
                        let (_, eff) = quota::evaluate_controls(
                            &rules,
                            &session_totals,
                            &quota_cache.daily,
                            &quota_cache.weekly,
                            &quota_cache.monthly,
                        );
                        *shared.effective_controls.lock().unwrap() = eff;
                    }
                    Ok(Command::RemoveRule(path)) => {
                        let key = path.to_lowercase();
                        rules.remove(&key);
                        let _ = db.delete_rule(&key);
                        clear_buckets_for(&shared, &key);
                        let (_, eff) = quota::evaluate_controls(
                            &rules,
                            &session_totals,
                            &quota_cache.daily,
                            &quota_cache.weekly,
                            &quota_cache.monthly,
                        );
                        *shared.effective_controls.lock().unwrap() = eff;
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
                        clear_buckets_for(&shared, &key);
                        let (_, eff) = quota::evaluate_controls(
                            &rules,
                            &session_totals,
                            &quota_cache.daily,
                            &quota_cache.weekly,
                            &quota_cache.monthly,
                        );
                        *shared.effective_controls.lock().unwrap() = eff;
                    }
                    Ok(Command::ToggleRuleEnabled { exe_path, enabled }) => {
                        let key = exe_path.to_lowercase();
                        if let Some(rule) = rules.get_mut(&key) {
                            rule.enabled = enabled;
                            let _ = db.save_rule(rule);
                            if !enabled {
                                clear_buckets_for(&shared, &key);
                            }
                            let (_, eff) = quota::evaluate_controls(
                                &rules,
                                &session_totals,
                                &quota_cache.daily,
                                &quota_cache.weekly,
                                &quota_cache.monthly,
                            );
                            *shared.effective_controls.lock().unwrap() = eff;
                        }
                    }
                    Ok(Command::ResetSessionStats) => {
                        shared.flows.lock().unwrap().reset_session();
                        session_totals.clear();
                    }
                    Ok(Command::SetPaused(p)) => {
                        shared.paused.store(p, Ordering::Relaxed);
                    }
                    Ok(Command::QueryHistory(range)) => {
                        flush_pending(db, &mut pending_deltas);
                        match db.query_history(range, Local::now()) {
                            Ok(report) => {
                                let _ = history_tx.send(report);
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
                        shared.killed_flows.lock().unwrap().insert(
                            flows::FlowKey::new(protocol, local, remote),
                            Instant::now() + Duration::from_secs(3),
                        );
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
                    Ok(Command::Shutdown) | Err(_) => {
                        tracing::info!("aggregator shutting down, flushing sqlite deltas");
                        shared.running.store(false, Ordering::Relaxed);
                        dns_etw::stop_dns_etw_session();
                        flush_pending(db, &mut pending_deltas);
                        break;
                    }
                }
            }
            recv(tick_table) -> _ => {
                let known = shared.flows.lock().unwrap().known_pids();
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

                // 按需对当前展开检查的单个程序采样 TCP EStats（完全在锁外执行）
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

                let mut out = shared.flows.lock().unwrap().snapshot(&estats_map);

                // 单独锁一次 DomainCache 补齐未通过 SNI/HTTP/SOCKS5 直接拿到的连接域名
                {
                    let mut doms = shared.domains.lock().unwrap();
                    if tick_count.is_multiple_of(60) {
                        doms.prune(Local::now().timestamp());
                    }
                    for ps in out.processes.values_mut() {
                        for cn in &mut ps.connections {
                            if cn.domain.is_none()
                                && let Some(rem) = cn.remote
                            {
                                cn.domain = doms.lookup(cn.pid, rem.ip());
                            }
                        }
                    }
                }

                for (exe, name, down, up) in out.deltas {
                    let e = pending_deltas
                        .entry(exe.clone())
                        .or_insert_with(|| (name.clone(), 0, 0));
                    e.0 = name;
                    e.1 = e.1.saturating_add(down);
                    e.2 = e.2.saturating_add(up);
                    quota_cache.add_delta(&exe, down.saturating_add(up));
                }

                session_totals.clear();
                for (exe, proc_stats) in &out.processes {
                    session_totals.insert(exe.clone(), proc_stats.session_total());
                }

                let (quota_statuses, eff) = quota::evaluate_controls(
                    &rules,
                    &session_totals,
                    &quota_cache.daily,
                    &quota_cache.weekly,
                    &quota_cache.monthly,
                );
                *shared.effective_controls.lock().unwrap() = eff;

                for (exe, status) in quota_statuses {
                    if let Some(p) = out.processes.get_mut(&exe) {
                        p.quota_status = Some(status);
                    }
                }

                let snap = Snapshot {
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
                    paused: shared.paused.load(Ordering::Relaxed),
                };

                if snapshot_tx.send(snap).is_err() {
                    shared.running.store(false, Ordering::Relaxed);
                    dns_etw::stop_dns_etw_session();
                    flush_pending(db, &mut pending_deltas);
                    break;
                }
            }
        }
    }

    tracing::info!("aggregator thread exiting");
}
