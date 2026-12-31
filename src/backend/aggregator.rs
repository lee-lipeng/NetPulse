//! 单线程协调采样、配额和持久化。数据包线程不接触 SQLite，界面只消费最新视图。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{Receiver, tick};

use super::accounting::TrafficLedger;
use super::events::Publishers;
use super::{SAMPLE_INTERVAL, Shared, adapters, engine, estats, flows, quota, sockets};
use crate::i18n::Tr;
use crate::storage::db::TrafficDb;
use crate::types::{AppRule, CaptureMode, Command, HistoryRange, QuotaStatus, Snapshot};

const SOCKET_INTERVAL: Duration = Duration::from_secs(2);
const ADAPTER_INTERVAL: Duration = Duration::from_secs(5);
const FLUSH_INTERVAL: Duration = Duration::from_secs(15);
const PRUNE_INTERVAL: Duration = Duration::from_secs(3600);
const HIDDEN_TRAY_INTERVAL: Duration = Duration::from_secs(2);

pub(super) struct Aggregator {
    shared: Arc<Shared>,
    db: TrafficDb,
    ledger: TrafficLedger,
    pub(super) mode: CaptureMode,
    engine_handle: Weak<engine::EngineHandle>,
    events: Publishers,
    rules: HashMap<String, AppRule>,
    session_totals: HashMap<String, u64>,
    inspected_exe: Option<String>,
    estats_tracker: estats::EstatsTracker,
    visible: bool,
    last_sample: Instant,
    last_tray: Option<((u64, u64), Instant)>,
}

impl Drop for Aggregator {
    fn drop(&mut self) {
        // 启动中途失败或线程异常返回时同样释放队列等待者和当前 ETW 会话。
        self.shared.stop();
        self.shared.dns_session.stop();
    }
}

impl Aggregator {
    pub fn new(
        shared: Arc<Shared>,
        db: TrafficDb,
        events: Publishers,
        visible: bool,
        open_driver: impl FnOnce() -> Result<engine::EngineHandle, String>,
    ) -> anyhow::Result<(Self, Option<Arc<engine::EngineHandle>>)> {
        let now = Local::now();
        let ledger = TrafficLedger::load(&db, now)?;
        let rules = db.load_rules()?;
        // 导入账本和规则可能涉及磁盘等待，准备就绪后才能开始接管数据包。
        let (mode, receiver) = match open_driver() {
            Ok(handle) => (CaptureMode::FullDriver, Some(Arc::new(handle))),
            Err(reason) => (CaptureMode::Degraded { reason }, None),
        };
        let engine_handle = receiver.as_ref().map(Arc::downgrade).unwrap_or_default();
        let this = Self {
            shared,
            db,
            ledger,
            mode,
            engine_handle,
            events,
            rules,
            visible,
            session_totals: HashMap::new(),
            inspected_exe: None,
            estats_tracker: estats::EstatsTracker::default(),
            last_sample: Instant::now(),
            last_tray: None,
        };
        this.refresh_controls();
        Ok((this, receiver))
    }

    pub fn run(mut self, commands: Receiver<Command>) -> anyhow::Result<()> {
        let sample = tick(SAMPLE_INTERVAL);
        let sockets = tick(SOCKET_INTERVAL);
        let adapters = tick(ADAPTER_INTERVAL);
        let flush = tick(FLUSH_INTERVAL);
        let prune = tick(PRUNE_INTERVAL);
        let domains = tick(Duration::from_secs(60));

        while self.shared.running.load(Ordering::Acquire) {
            crossbeam_channel::select! {
                recv(commands) -> msg => match msg {
                    Err(_) => break,
                    Ok(command) => self.handle(command),
                },
                recv(sample) -> _ => self.sample(),
                recv(sockets) -> _ => {
                    let known = self.shared.flows.lock().unwrap().known_pid_paths();
                    let snapshot = sockets::query_socket_tables(&known);
                    self.shared.flows.lock().unwrap().apply_socket_snapshot(snapshot);
                }
                recv(adapters) -> _ => {
                    let catalog = adapters::AdapterCatalog::refresh();
                    self.shared.flows.lock().unwrap().update_adapters(catalog);
                }
                recv(flush) -> _ => self.flush(),
                recv(prune) -> _ => {
                    if let Err(err) = self.db.prune_old_buckets(Local::now()) {
                        tracing::warn!("清理过期流量失败: {err:#}");
                    }
                }
                recv(domains) -> _ => self.shared.domains.lock().unwrap().prune(Local::now().timestamp()),
            }
        }
        self.shared.stop();
        self.checkpoint(false);
        self.ledger.flush(&mut self.db)
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::SetRule(rule) => self.set_rule(rule),
            Command::RemoveRule(path) => self.set_rule(AppRule::new(path)),
            Command::ToggleBlock { exe_path, blocked } => {
                let mut rule = self.current_rule(exe_path);
                rule.blocked = blocked;
                rule.enabled |= blocked;
                self.set_rule(rule);
            }
            Command::QuickDownLimit {
                exe_path,
                down_limit,
            } => {
                let mut rule = self.current_rule(exe_path);
                rule.down_limit = down_limit;
                if down_limit.is_some() {
                    rule.enabled = true;
                    rule.blocked = false;
                }
                self.set_rule(rule);
            }
            Command::ToggleRuleEnabled(exe_path) => {
                if let Some(mut rule) = self.rules.get(&exe_path.to_lowercase()).cloned() {
                    rule.enabled = !rule.enabled;
                    self.set_rule(rule);
                }
            }
            Command::ResetSessionStats => {
                self.checkpoint(true);
                self.session_totals.clear();
                self.last_sample = Instant::now();
                self.refresh_controls();
            }
            Command::TogglePause => {
                self.shared.paused.fetch_xor(true, Ordering::AcqRel);
                self.shared.notify_drainer();
                self.last_tray = None;
            }
            Command::QueryHistory(range) => self.query_history(range),
            Command::ClearHistory => {
                self.checkpoint(false);
                if let Err(err) = self.ledger.clear(&mut self.db) {
                    self.report_error(Tr::ClearHistoryFailed, err);
                } else {
                    self.refresh_controls();
                }
            }
            Command::InspectProcess(exe) => {
                self.inspected_exe = exe.map(|path| path.to_lowercase())
            }
            Command::KillConnection {
                protocol,
                local,
                remote,
            } => {
                if let Some(handle) = self.engine_handle.upgrade() {
                    self.disconnect(&handle, protocol, local, remote);
                }
            }
            Command::SaveSettings(settings) => {
                if let Err(err) = self.db.save_settings(&settings) {
                    self.report_error(Tr::SaveSettingsFailed, err);
                }
            }
            Command::SetUiVisible(visible) => {
                let restore = visible && !self.visible;
                self.visible = visible;
                if restore {
                    self.refresh_titles();
                    let quality = self.sample_quality();
                    let out = self.shared.flows.lock().unwrap().build_ui_view(&quality);
                    self.publish(out);
                }
            }
            Command::Shutdown => self.shared.stop(),
        }
    }

    fn current_rule(&self, path: String) -> AppRule {
        self.rules
            .get(&path.to_lowercase())
            .cloned()
            .unwrap_or_else(|| AppRule::new(path))
    }

    /// 先完成持久化，再同步内存策略，避免保存失败时界面、引擎和重启后的行为分裂。
    fn set_rule(&mut self, mut rule: AppRule) {
        rule.exe_path = rule.exe_path.to_lowercase();
        let keep = rule.has_any_control();
        if keep && !sockets::is_controllable(&rule.exe_path) {
            return;
        }
        let result = if keep {
            self.db.save_rule(&rule)
        } else {
            self.db.delete_rule(&rule.exe_path)
        };
        if let Err(err) = result {
            self.report_error(Tr::SaveRuleFailed, err);
            return;
        }
        if keep {
            self.rules.insert(rule.exe_path.clone(), rule);
        } else {
            self.rules.remove(&rule.exe_path);
        }
        self.last_tray = None;
        self.refresh_controls();
    }

    fn refresh_controls(&self) -> HashMap<String, QuotaStatus> {
        let (statuses, controls) = quota::evaluate_controls(
            &self.rules,
            &self.session_totals,
            &self.ledger.daily,
            &self.ledger.weekly,
            &self.ledger.monthly,
        );
        self.shared.replace_controls(controls);
        statuses
    }

    fn report_error(&self, reason: Tr, err: anyhow::Error) {
        tracing::warn!("{} {err:#}", reason.text());
        self.events.errors.publish((reason, format!("{err:#}")));
        self.shared.wake_ui();
    }

    fn account(&mut self, deltas: Vec<(String, String, u64, u64)>) {
        let now = Local::now();
        if let Err(err) = self.ledger.refresh_day(&self.db, now) {
            self.report_error(Tr::QuotaRefreshFailed, err);
        }
        self.ledger.record(now, deltas);
    }

    fn checkpoint(&mut self, reset: bool) {
        let deltas = {
            let mut flows = self.shared.flows.lock().unwrap();
            if reset {
                flows.reset_session()
            } else {
                flows.take_history_deltas()
            }
        };
        self.account(deltas);
    }

    fn flush(&mut self) {
        if let Err(err) = self.ledger.flush(&mut self.db) {
            self.report_error(Tr::FlushFailed, err);
        }
    }

    fn query_history(&mut self, range: HistoryRange) {
        let deltas = self.shared.flows.lock().unwrap().ready_history_deltas();
        self.account(deltas);
        if let Err(err) = self.ledger.flush(&mut self.db) {
            self.report_error(Tr::FlushFailed, err);
            return;
        }
        match self.db.query_history(range, Local::now()) {
            Ok(report) => {
                self.events.history.publish(report);
                self.shared.wake_ui();
            }
            Err(err) => self.report_error(Tr::QueryHistoryFailed, err),
        }
    }

    fn sample_quality(&mut self) -> HashMap<(SocketAddr, SocketAddr), estats::TcpQuality> {
        if self.visible
            && let Some(exe) = &self.inspected_exe
        {
            let conns = self
                .shared
                .flows
                .lock()
                .unwrap()
                .established_tcp_conns_for_exe(exe);
            self.estats_tracker.sample_connections(&conns)
        } else {
            HashMap::new()
        }
    }

    fn refresh_titles(&self) {
        let paths = self.shared.flows.lock().unwrap().missing_titles();
        if paths.is_empty() {
            return;
        }
        let titles = paths
            .into_iter()
            .map(|path| {
                let title = super::app_meta::friendly_app_title(&path);
                (path, title)
            })
            .collect();
        self.shared.flows.lock().unwrap().set_titles(titles);
    }

    fn sample(&mut self) {
        self.refresh_titles();
        let quality = self.sample_quality();
        let mut out = {
            let mut flows = self.shared.flows.lock().unwrap();
            let now = Instant::now();
            let elapsed = now.duration_since(self.last_sample);
            self.last_sample = now;
            flows.sample(&quality, self.visible, elapsed)
        };
        self.account(std::mem::take(&mut out.deltas));
        self.publish(out);
    }

    fn publish(&mut self, mut out: flows::FlowSnapshotOut) {
        if matches!(self.mode, CaptureMode::FullDriver) && self.engine_handle.upgrade().is_none() {
            self.mode = CaptureMode::Degraded {
                reason: Tr::DriverStopped.text().to_owned(),
            };
            self.last_tray = None;
            self.shared.notify_drainer();
        }
        self.session_totals = std::mem::take(&mut out.session_totals);
        let statuses = self.refresh_controls();
        if self.visible {
            fill_connection_domains(&self.shared, &mut out.processes);
            for (exe, status) in statuses {
                if let Some(process) = out.processes.get_mut(&exe) {
                    process.quota_status = Some(status);
                }
            }
        } else {
            let rates = (out.total_down_rate, out.total_up_rate);
            if self
                .last_tray
                .is_some_and(|(prev, time)| rates == prev || time.elapsed() < HIDDEN_TRAY_INTERVAL)
            {
                return;
            }
            self.last_tray = Some((rates, Instant::now()));
        }
        let paused = self.shared.paused.load(Ordering::Acquire);
        self.events
            .snapshots
            .publish(build_snapshot(&self.mode, &self.rules, out, paused));
        self.shared.wake_ui();
    }

    fn disconnect(
        &self,
        handle: &engine::EngineHandle,
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
    ) {
        let shared = &self.shared;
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
            if let Some(ctx) = rst_ctx {
                engine::inject_tcp_rst(handle, local, remote, ctx);
            }
        }
        // 3. 立即从流表移除以便 UI 迅速反馈
        shared
            .flows
            .lock()
            .unwrap()
            .remove_flow(protocol, local, remote);
    }
}

fn fill_connection_domains(
    shared: &Shared,
    processes: &mut HashMap<String, crate::types::ProcessStats>,
) {
    let doms = shared.domains.lock().unwrap();
    let now = chrono::Utc::now().timestamp();
    for ps in processes.values_mut() {
        for cn in &mut ps.connections {
            if cn.domain.is_none()
                && let Some(rem) = cn.remote
            {
                cn.domain = doms.lookup(cn.pid, rem.ip(), now);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::events::{self, UiEvents};
    use crate::types::{QuotaAction, QuotaConfig, QuotaPeriod};

    fn fixture() -> (Aggregator, UiEvents) {
        let (publishers, events) = events::channels();
        let (runtime, _) = Aggregator::new(
            Arc::new(Shared::new()),
            TrafficDb::open_in_memory().unwrap(),
            publishers,
            true,
            || Err("test".into()),
        )
        .unwrap();
        (runtime, events)
    }

    fn traffic(runtime: &Aggregator, bytes: u64) {
        runtime.shared.flows.lock().unwrap().record_packet(
            Some("app"),
            1,
            None,
            0,
            bytes,
            0,
            None,
            None,
        );
    }

    #[test]
    fn snapshot_wakes_an_idle_ui_without_a_second_repaint() {
        use eframe::egui;

        let (mut runtime, events) = fixture();
        let ctx = egui::Context::default();
        let frame = || {
            let mut output = ctx.run_ui(Default::default(), |_| {});
            // 无 GPU 的测试只检查调度，不上传字体纹理。
            output.textures_delta.clear();
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        for _ in 0..3 {
            let _ = frame();
        }
        *runtime.shared.ui_ctx.lock().unwrap() = Some(ctx.clone());
        for _ in 0..3 {
            runtime.sample();
            assert!(events.snapshots.try_recv().is_ok());
            assert!(ctx.has_requested_repaint());
            assert_eq!(frame(), Duration::MAX);
        }
    }

    #[test]
    fn stopped_receiver_reports_degraded_mode_even_when_tray_is_idle() {
        let (mut runtime, events) = fixture();
        runtime.visible = false;
        runtime.mode = CaptureMode::FullDriver;
        runtime.last_tray = Some(((0, 0), Instant::now()));
        runtime.sample();
        assert!(matches!(
            events.snapshots.try_recv().unwrap().mode,
            CaptureMode::Degraded { .. }
        ));
    }

    #[test]
    fn rule_persistence_failure_does_not_change_enforcement() {
        let (mut runtime, events) = fixture();
        runtime.handle(Command::ToggleBlock {
            exe_path: "App".into(),
            blocked: true,
        });
        assert!(runtime.shared.has_active_controls.load(Ordering::Acquire));
        runtime
            .db
            .execute_test_sql("PRAGMA query_only = ON")
            .unwrap();
        runtime.handle(Command::RemoveRule("APP".into()));
        assert_eq!(events.errors.try_recv().unwrap().0, Tr::SaveRuleFailed);
        assert_eq!(runtime.rules, runtime.db.load_rules().unwrap());
        assert!(runtime.rules["app"].blocked);
        runtime
            .db
            .execute_test_sql("PRAGMA query_only = OFF")
            .unwrap();
        runtime.handle(Command::ToggleRuleEnabled("app".into()));
        assert!(!runtime.shared.has_active_controls.load(Ordering::Acquire));
        runtime.handle(Command::RemoveRule("APP".into()));
        assert!(runtime.db.load_rules().unwrap().is_empty());
    }

    #[test]
    fn actions_between_snapshots_preserve_unrelated_rule_fields_and_toggle_in_order() {
        let (mut runtime, _) = fixture();
        let mut rule = AppRule::new("App");
        rule.up_limit = Some(8192);
        rule.quota = Some(QuotaConfig {
            enabled: true,
            period: QuotaPeriod::Daily,
            limit_bytes: 100,
            action: QuotaAction::Block,
        });
        runtime.handle(Command::SetRule(rule.clone()));
        runtime.handle(Command::ToggleBlock {
            exe_path: "APP".into(),
            blocked: true,
        });
        runtime.handle(Command::QuickDownLimit {
            exe_path: "App".into(),
            down_limit: Some(1024),
        });
        assert!(!runtime.rules["app"].blocked);
        assert_eq!(runtime.rules["app"].down_limit, Some(1024));
        for expected_pause in [true, false] {
            runtime.handle(Command::TogglePause);
            runtime.handle(Command::ToggleRuleEnabled("App".into()));
            assert_eq!(
                runtime.shared.paused.load(Ordering::Acquire),
                expected_pause
            );
            assert_eq!(runtime.rules["app"].enabled, !expected_pause);
        }
        runtime.handle(Command::QuickDownLimit {
            exe_path: "APP".into(),
            down_limit: None,
        });
        assert_eq!(runtime.rules["app"], rule);
        assert_eq!(runtime.db.load_rules().unwrap(), runtime.rules);
    }

    #[test]
    fn temporary_identities_never_create_persistent_controls() {
        let (mut runtime, _) = fixture();
        for path in ["", sockets::UNKNOWN_EXE, "PID:42"] {
            runtime.handle(Command::ToggleBlock {
                exe_path: path.into(),
                blocked: true,
            });
            runtime.handle(Command::QuickDownLimit {
                exe_path: path.into(),
                down_limit: Some(1024),
            });
        }
        assert!(runtime.db.load_rules().unwrap().is_empty());
        assert!(!runtime.shared.has_active_controls.load(Ordering::Acquire));
    }

    #[test]
    fn hidden_quota_restore_reset_and_clear_preserve_distinct_totals() {
        let (mut runtime, events) = fixture();
        let mut rule = AppRule::new("app");
        rule.quota = Some(QuotaConfig {
            enabled: true,
            period: QuotaPeriod::Session,
            limit_bytes: 50,
            action: QuotaAction::Block,
        });
        runtime.handle(Command::SetRule(rule));
        runtime.handle(Command::SetUiVisible(false));
        traffic(&runtime, 60);
        runtime.sample();
        assert!(events.snapshots.try_recv().unwrap().processes.is_empty());
        assert!(runtime.shared.has_active_controls.load(Ordering::Acquire));
        runtime.handle(Command::SetUiVisible(true));
        let snap = events.snapshots.try_recv().unwrap();
        assert_eq!(
            snap.processes["app"]
                .quota_status
                .as_ref()
                .unwrap()
                .used_bytes,
            60
        );
        traffic(&runtime, 12);
        runtime.handle(Command::ResetSessionStats);
        assert!(!runtime.shared.has_active_controls.load(Ordering::Acquire));
        runtime.handle(Command::QueryHistory(HistoryRange::AllTime));
        assert_eq!(events.history.try_recv().unwrap().total_down, 72);
        traffic(&runtime, 14);
        runtime.handle(Command::ClearHistory);
        traffic(&runtime, 13);
        runtime.sample();
        runtime.handle(Command::QueryHistory(HistoryRange::AllTime));
        assert_eq!(events.history.try_recv().unwrap().total_down, 13);
        assert_eq!(runtime.session_totals["app"], 27);
    }

    #[test]
    fn command_channel_shutdown_flushes_the_final_partial_sample() {
        let (mut runtime, _) = fixture();
        let path =
            std::env::temp_dir().join(format!("netpulse-{}-shutdown.db", std::process::id()));
        assert!(!path.exists());
        runtime.db = TrafficDb::open(&path).unwrap();
        traffic(&runtime, 123);
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(tx);
        runtime.run(rx).unwrap();
        let db = TrafficDb::open(&path).unwrap();
        let report = db
            .query_history(HistoryRange::AllTime, Local::now())
            .unwrap();
        drop(db);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(report.total_down, 123);
    }
}
