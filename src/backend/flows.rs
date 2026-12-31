//! 5 元组流表、端口归属回退表、网卡/代理路由归因、进程级流量计数与单连接深度诊断追踪。

mod handshake;
mod ownership;
mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use windows::Win32::System::Performance::QueryPerformanceFrequency;

use super::adapters::AdapterCatalog;
use super::estats::{MAX_ESTATS_CONNS_PER_TICK, TcpQuality};
use super::inspect::PacketInspect;
use super::sockets::{IPPROTO_TCP, SYSTEM_EXE, UNKNOWN_EXE, display_name};
use crate::types::{
    AdapterInfo, AdapterKind, GLOBAL_HISTORY_LEN, PROCESS_HISTORY_LEN, ProcessStats, TcpConnState,
    TrafficRoute,
};

/// 端口回退映射键：`(protocol, is_ipv6, local_port)`。
type PortKey = (u8, bool, u16);

/// 精确 5 元组连接键。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FlowKey {
    pub protocol: u8,
    pub local: SocketAddr,
    pub remote: SocketAddr,
}

impl FlowKey {
    pub fn new(protocol: u8, local: SocketAddr, remote: SocketAddr) -> Self {
        Self {
            protocol,
            local,
            remote,
        }
    }
}

/// 单个 TCP 数据包的元信息（用于握手 RTT 估算与双向 RST 构造）。
#[derive(Clone, Copy, Debug)]
pub struct TcpPacketMeta {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
    pub timestamp_qpc: i64,
}

impl TcpPacketMeta {
    pub(super) fn initial_syn(self) -> bool {
        self.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK) == TCP_FLAG_SYN
    }
}

/// 构造 TCP RST 包所需的最后观测序列号上下文。
#[derive(Clone, Copy, Debug)]
pub struct TcpResetContext {
    pub if_idx: u32,
    pub out_seq: u32,
    pub out_ack: u32,
    pub in_seq: u32,
    pub in_ack: u32,
}

/// 活跃连接统计条目。
#[derive(Default)]
struct FlowEntry {
    pid: u32,
    exe_path: Arc<str>,
    if_idx: u32,
    tcp_state: TcpConnState,
    service_name: Option<String>,
    domain: Option<String>,
    proxy_protocol: bool,
    inspected_pkts: u8,
    syn_qpc: Option<i64>,
    handshake_rtt_ms: Option<u32>,
    last_out_seq: u32,
    last_out_ack: u32,
    last_in_seq: u32,
    last_in_ack: u32,
    is_loopback: bool,
    down_accum: u64,
    up_accum: u64,
    down_rate: u64,
    up_rate: u64,
    down_total: u64,
    up_total: u64,
    last_active_ts: i64,
    /// true 表示由数据包回退动态创建的临时 UDP/连接条目，无活动超过超时即自动清理。
    ephemeral: bool,
}

impl FlowEntry {
    fn active_owner(&self) -> bool {
        !self.ephemeral
            && !matches!(
                self.tcp_state,
                TcpConnState::Closed | TcpConnState::TimeWait | TcpConnState::DeleteTcb
            )
    }
}

/// 单个子进程（PID）的局部流量计数器。
#[derive(Default)]
struct PidCounter {
    session_down: u64,
    session_up: u64,
    down_accum: u64,
    up_accum: u64,
    last_down_rate: u64,
    last_up_rate: u64,
}

/// 单个可执行文件的流量与速率滚动计数器。
#[derive(Default)]
struct ExeCounter {
    title: Option<String>,
    pid: u32,
    session_down: u64,
    session_up: u64,
    down_accum: u64,
    up_accum: u64,
    // 查询或清空历史时可能提前结算当前采样段的一部分，不能影响下一次速率。
    recorded_down: u64,
    recorded_up: u64,
    last_down_rate: u64,
    last_up_rate: u64,
    down_history: Vec<u64>,
    up_history: Vec<u64>,
    pid_counters: HashMap<u32, PidCounter>,
}

impl ExeCounter {
    fn take_delta(&mut self, exe: &str) -> Option<(String, String, u64, u64)> {
        let down = self.down_accum.saturating_sub(self.recorded_down);
        let up = self.up_accum.saturating_sub(self.recorded_up);
        self.recorded_down = self.down_accum;
        self.recorded_up = self.up_accum;
        (down > 0 || up > 0).then(|| {
            (
                exe.into(),
                self.title.clone().unwrap_or_else(|| display_name(exe)),
                down,
                up,
            )
        })
    }
}

/// 每次 1 Hz 快照产出的完整数据。
pub struct FlowSnapshotOut {
    pub processes: HashMap<String, ProcessStats>,
    /// 本次运行各程序的累计总字节数（无论窗口是否隐藏都会产出，供配额评估使用）。
    pub session_totals: HashMap<String, u64>,
    pub adapters: Vec<AdapterInfo>,
    pub is_metered: bool,
    pub system_proxy_server: Option<String>,
    pub has_tun_adapter: bool,
    /// 本秒内每个程序的增量 `(exe_path, app_name, down_bytes, up_bytes)`，供 SQLite 聚合刷盘。
    pub deltas: Vec<(String, String, u64, u64)>,
    pub total_down_rate: u64,
    pub total_up_rate: u64,
    pub session_total_down: u64,
    pub session_total_up: u64,
    pub global_down_history: Vec<u64>,
    pub global_up_history: Vec<u64>,
}

/// 单程序展示的最大连接明细条数（防止极端 P2P 场景数千条连接拖慢 UI）。
const MAX_CONNS_PER_APP: usize = 128;
/// 临时回退连接超时秒数。
const EPHEMERAL_TTL_SECS: i64 = 30;
/// 每条连接最多检查前几个含负载数据包以提取 SNI / HTTP / SOCKS5 特征。
const MAX_INSPECT_PKTS: u8 = 6;

const TCP_FLAG_SYN: u8 = 0x02;
const TCP_FLAG_ACK: u8 = 0x10;

/// 共享流表与流量计量核心。
pub struct FlowTable {
    flows: HashMap<FlowKey, FlowEntry>,
    handshakes: HashMap<FlowKey, handshake::PendingHandshake>,
    /// `(protocol, is_ipv6, local_port) -> (pid, exe_path)` 端口回退映射。
    port_owners: HashMap<PortKey, (u32, Arc<str>)>,
    /// 自上次内核表全量刷新以来由 FLOW 事件学习到的新端口归属。
    recent_port_owners: HashMap<PortKey, (u32, Arc<str>)>,
    /// 本机监听端口反查表：`(protocol, port) -> (pid, exe_path)`。
    listeners: HashMap<(u8, u16), (u32, String)>,
    counters: HashMap<Arc<str>, ExeCounter>,
    pid_cache: HashMap<u32, Option<Arc<str>>>,
    pid_cmdlines: HashMap<u32, Option<String>>,
    pid_services: HashMap<u32, HashSet<String>>,
    adapters: AdapterCatalog,
    /// 每秒按网卡索引累计的 `(down, up)` 字节数（仅统计非回环包）。
    adapter_accum: HashMap<u32, (u64, u64)>,
    /// 上一秒各网卡结算出的 `(down, up)` 速率，用于窗口恢复时无损重建 UI 视图。
    last_adapter_rates: HashMap<u32, (u64, u64)>,
    last_total_down_rate: u64,
    last_total_up_rate: u64,
    global_down_hist: VecDeque<u64>,
    global_up_hist: VecDeque<u64>,
    session_total_down: u64,
    session_total_up: u64,
    qpc_freq: i64,
}

impl Default for FlowTable {
    fn default() -> Self {
        Self::new()
    }
}

impl FlowTable {
    pub fn new() -> Self {
        let mut global_down_hist = VecDeque::with_capacity(GLOBAL_HISTORY_LEN);
        let mut global_up_hist = VecDeque::with_capacity(GLOBAL_HISTORY_LEN);
        global_down_hist.resize(GLOBAL_HISTORY_LEN, 0);
        global_up_hist.resize(GLOBAL_HISTORY_LEN, 0);
        Self {
            flows: HashMap::new(),
            handshakes: HashMap::new(),
            port_owners: HashMap::new(),
            recent_port_owners: HashMap::new(),
            listeners: HashMap::new(),
            counters: HashMap::new(),
            pid_cache: HashMap::new(),
            pid_cmdlines: HashMap::new(),
            pid_services: HashMap::new(),
            adapters: AdapterCatalog::default(),
            adapter_accum: HashMap::new(),
            last_adapter_rates: HashMap::new(),
            last_total_down_rate: 0,
            last_total_up_rate: 0,
            global_down_hist,
            global_up_hist,
            session_total_down: 0,
            session_total_up: 0,
            qpc_freq: query_qpc_frequency(),
        }
    }

    /// 原子替换在锁外刷新完成的网卡与系统代理画像表。
    pub fn update_adapters(&mut self, catalog: AdapterCatalog) {
        self.adapters = catalog;
    }

    /// 只复制未解析的路径。PE 文件访问由聚合线程在流表锁外完成。
    pub(super) fn missing_titles(&self) -> Vec<Arc<str>> {
        self.counters
            .iter()
            .filter(|(path, counter)| {
                counter.title.is_none()
                    && !matches!(path.as_ref(), SYSTEM_EXE | UNKNOWN_EXE)
                    && !path.starts_with("pid:")
            })
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub(super) fn set_titles(&mut self, titles: Vec<(Arc<str>, String)>) {
        for (exe, title) in titles {
            if let Some(counter) = self.counters.get_mut(&exe) {
                counter.title = Some(title);
            }
        }
    }

    /// 判断指定连接是否还需要执行首包协议嗅探（已拿到域名或超过首包上限则直接跳过，零热路径负担）。
    pub fn should_inspect_flow(&self, protocol: u8, local: SocketAddr, remote: SocketAddr) -> bool {
        if protocol != IPPROTO_TCP {
            return false;
        }
        match self
            .flows
            .get(&FlowKey::new(protocol, local, remote))
            .or_else(|| self.flows.get(&FlowKey::new(protocol, remote, local)))
        {
            Some(e) => e.domain.is_none() && e.inspected_pkts < MAX_INSPECT_PKTS,
            None => true,
        }
    }

    /// 读取指定 TCP 连接的最后观测序列号，用于 `KillConnection` 构造双向 RST。
    pub fn tcp_reset_context(
        &self,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> Option<TcpResetContext> {
        let entry = self.flows.get(&FlowKey::new(IPPROTO_TCP, local, remote))?;
        if entry.last_out_seq == 0 && entry.last_in_seq == 0 {
            return None;
        }
        Some(TcpResetContext {
            if_idx: entry.if_idx,
            out_seq: entry.last_out_seq,
            out_ack: entry.last_out_ack,
            in_seq: entry.last_in_seq,
            in_ack: entry.last_in_ack,
        })
    }

    /// 获取指定程序当前处于 ESTABLISHED 的 TCP 连接列表，供按需 EStats 采样使用。
    pub fn established_tcp_conns_for_exe(&self, exe_path: &str) -> Vec<(SocketAddr, SocketAddr)> {
        let key_lc = exe_path.to_lowercase();
        let mut out: Vec<((SocketAddr, SocketAddr), u64)> = self
            .flows
            .iter()
            .filter(|(k, e)| {
                k.protocol == IPPROTO_TCP
                    && e.exe_path.as_ref() == key_lc
                    && !e.is_loopback
                    && matches!(
                        e.tcp_state,
                        TcpConnState::Established | TcpConnState::Unknown
                    )
            })
            .map(|(k, e)| {
                (
                    (k.local, k.remote),
                    e.down_rate
                        .saturating_add(e.up_rate)
                        .saturating_add(e.down_total)
                        .saturating_add(e.up_total),
                )
            })
            .collect();
        let priority =
            |&(pair, weight): &((SocketAddr, SocketAddr), u64)| (std::cmp::Reverse(weight), pair);
        if out.len() > MAX_ESTATS_CONNS_PER_TICK {
            out.select_nth_unstable_by_key(MAX_ESTATS_CONNS_PER_TICK, priority);
            out.truncate(MAX_ESTATS_CONNS_PER_TICK);
        }
        out.sort_unstable_by_key(priority);
        out.into_iter().map(|(pair, _)| pair).collect()
    }

    /// 记录实际放行（已注入）的非回环数据包字节数，同时更新网卡计数、进程统计、握手延迟与连接明细。
    #[allow(clippy::too_many_arguments)]
    pub fn record_packet(
        &mut self,
        exe_path: Option<&str>,
        pid: u32,
        flow_tuple: Option<(u8, SocketAddr, SocketAddr)>,
        if_idx: u32,
        down: u64,
        up: u64,
        tcp_meta: Option<TcpPacketMeta>,
        inspect: Option<PacketInspect>,
    ) {
        if if_idx != 0 {
            let acc = self.adapter_accum.entry(if_idx).or_default();
            acc.0 = acc.0.saturating_add(down);
            acc.1 = acc.1.saturating_add(up);
        }

        let outbound = up > 0;
        let qpc_freq = self.qpc_freq;
        let target_exe = exe_path.filter(|p| !p.is_empty()).unwrap_or(UNKNOWN_EXE);
        let mut resolved = None;
        if matches!(target_exe, SYSTEM_EXE | UNKNOWN_EXE)
            && let Some((IPPROTO_TCP, local, remote)) = flow_tuple
            && let Some(meta) = tcp_meta
        {
            let key = FlowKey::new(IPPROTO_TCP, local, remote);
            // 查询归属和成功放行之间，FLOW 线程可能已经补齐了精确归属。
            resolved = self.confirmed_owner(&key);
            if resolved.is_none()
                && let Some(pending) = self.pending_handshake(key, meta, outbound)
            {
                pending.remember_fallback(target_exe, pid, down, up);
                update_flow_packet_state(
                    &mut pending.entry,
                    if_idx,
                    down,
                    up,
                    outbound,
                    tcp_meta,
                    inspect,
                    Utc::now().timestamp(),
                    qpc_freq,
                );
                return;
            }
        }
        let (pid, target_exe) = resolved
            .as_ref()
            .map_or((pid, target_exe), |(id, path)| (*id, path.as_ref()));
        self.credit_process(target_exe, pid, down, up);

        // 同时累计到对应 5 元组连接明细
        if let Some((proto, local, remote)) = flow_tuple {
            let now_ts = Utc::now().timestamp();
            let k1 = FlowKey::new(proto, local, remote);
            let k2 = FlowKey::new(proto, remote, local);
            let entry = match self.flows.get_mut(&k1) {
                Some(entry) => Some(entry),
                None => self.flows.get_mut(&k2),
            };
            if let Some(entry) = entry {
                // 已排队的包仍属于原程序，不能把它的统计与协议状态写入复用后的连接。
                if entry.pid != pid
                    || (!entry.exe_path.is_empty() && entry.exe_path.as_ref() != target_exe)
                {
                    return;
                }
                update_flow_packet_state(
                    entry, if_idx, down, up, outbound, tcp_meta, inspect, now_ts, qpc_freq,
                );
            } else if target_exe != UNKNOWN_EXE {
                let mut entry = FlowEntry {
                    pid,
                    exe_path: target_exe.into(),
                    if_idx,
                    tcp_state: if proto == IPPROTO_TCP {
                        TcpConnState::Established
                    } else {
                        TcpConnState::Unknown
                    },
                    ephemeral: true,
                    ..Default::default()
                };
                update_flow_packet_state(
                    &mut entry, if_idx, down, up, outbound, tcp_meta, inspect, now_ts, qpc_freq,
                );
                self.flows.insert(k1, entry);
            }
        }
    }

    fn credit_process(&mut self, exe: &str, pid: u32, down: u64, up: u64) {
        let c = match self.counters.get_mut(exe) {
            Some(counter) => counter,
            None => self.counters.entry(Arc::from(exe)).or_default(),
        };
        if pid != 0 {
            c.pid = pid;
            let pc = c.pid_counters.entry(pid).or_default();
            pc.down_accum = pc.down_accum.saturating_add(down);
            pc.up_accum = pc.up_accum.saturating_add(up);
        }
        c.down_accum = c.down_accum.saturating_add(down);
        c.up_accum = c.up_accum.saturating_add(up);
    }

    /// 处理只读 `loopback` Sniff 旁路捕获的数据包（用于精确识别本地 HTTP/SOCKS5 代理流量与真实域名）。
    ///
    /// 严格约束：
    /// - 永不计入硬件网卡总吞吐（避免与代理进程真实物理出口流量双计）。
    /// - 当且仅当判定为 `TrafficRoute::LocalProxy` 时，把速率与本次开销归属到**发起请求的客户端进程**，
    ///   解决系统代理模式下浏览器/应用显示 `0 B/s` 的盲区。
    pub fn record_loopback_packet(
        &mut self,
        proto: u8,
        src: SocketAddr,
        dst: SocketAddr,
        len: u64,
        inspect: Option<PacketInspect>,
    ) {
        // 判定客户端与服务端端点（通过本机 LISTEN 端口反查，或回退查流表方向）
        let dst_listener = self.listeners.get(&(proto, dst.port())).cloned();
        let src_listener = self.listeners.get(&(proto, src.port())).cloned();

        let (client_local, client_remote, is_client_up, listener_exe) =
            match (dst_listener, src_listener) {
                (Some((_, lex)), None) => (src, dst, true, Some(lex)),
                (None, Some((_, lex))) => (dst, src, false, Some(lex)),
                _ => {
                    // 回退：检查流表中已登记的 5 元组方向
                    if self.flows.contains_key(&FlowKey::new(proto, src, dst)) {
                        (src, dst, true, None)
                    } else if self.flows.contains_key(&FlowKey::new(proto, dst, src)) {
                        (dst, src, false, None)
                    } else {
                        return;
                    }
                }
            };

        let Some((client_pid, client_exe)) = self.lookup_owner(proto, client_local, client_remote)
        else {
            return;
        };
        if client_exe.is_empty() || client_exe.as_ref() == UNKNOWN_EXE {
            return;
        }
        // 跳过同进程自连内部 IPC
        if listener_exe
            .as_deref()
            .is_some_and(|lex| lex.eq_ignore_ascii_case(&client_exe))
        {
            return;
        }

        let (down, up) = if is_client_up { (0, len) } else { (len, 0) };
        let now_ts = Utc::now().timestamp();
        let key = FlowKey::new(proto, client_local, client_remote);

        let entry = self.flows.entry(key).or_insert_with(|| FlowEntry {
            pid: client_pid,
            exe_path: client_exe.clone(),
            if_idx: 0,
            tcp_state: if proto == IPPROTO_TCP {
                TcpConnState::Established
            } else {
                TcpConnState::Unknown
            },
            ephemeral: true,
            ..Default::default()
        });

        entry.is_loopback = true;
        entry.down_accum = entry.down_accum.saturating_add(down);
        entry.up_accum = entry.up_accum.saturating_add(up);
        entry.last_active_ts = now_ts;
        if let Some(insp) = inspect {
            entry.inspected_pkts = entry.inspected_pkts.saturating_add(1);
            if insp.is_proxy_protocol {
                entry.proxy_protocol = true;
            }
            if entry.domain.is_none() && insp.domain.is_some() {
                entry.domain = insp.domain;
            }
        }

        let proxy_proto = entry.proxy_protocol;
        let (route, _) = self.adapters.classify_route(
            0,
            client_local,
            client_remote,
            proxy_proto,
            listener_exe.as_deref(),
        );

        // 仅将确认为本地代理的回环流量计入发起端进程，普通本机 IPC 不污染进程网速
        if route == TrafficRoute::LocalProxy {
            self.credit_process(&client_exe, client_pid, down, up);
        }
    }

    /// 退出、清空或重置时必须结清所有字节，不能带入下一段历史。
    pub fn take_history_deltas(&mut self) -> Vec<(String, String, u64, u64)> {
        self.flush_handshakes(true);
        self.ready_history_deltas()
    }

    /// 普通查询只读取已确认的增量，不提前给握手定归属，也不推进速率或波形。
    pub(super) fn ready_history_deltas(&mut self) -> Vec<(String, String, u64, u64)> {
        self.counters
            .iter_mut()
            .filter_map(|(exe, c)| c.take_delta(exe))
            .collect()
    }

    /// 清零会话前先保留最后一个采样间隔内的历史增量。
    pub fn reset_session(&mut self) -> Vec<(String, String, u64, u64)> {
        let deltas = self.take_history_deltas();
        self.adapter_accum.clear();
        self.session_total_down = 0;
        self.session_total_up = 0;
        self.global_down_hist.make_contiguous().fill(0);
        self.global_up_hist.make_contiguous().fill(0);
        self.last_adapter_rates.clear();
        self.last_total_down_rate = 0;
        self.last_total_up_rate = 0;
        for c in self.counters.values_mut() {
            c.down_accum = 0;
            c.up_accum = 0;
            c.recorded_down = 0;
            c.recorded_up = 0;
            c.session_down = 0;
            c.session_up = 0;
            c.last_down_rate = 0;
            c.last_up_rate = 0;
            c.down_history.clear();
            c.up_history.clear();
            for pc in c.pid_counters.values_mut() {
                *pc = PidCounter::default();
            }
        }
        for f in self.flows.values_mut() {
            f.down_rate = 0;
            f.up_rate = 0;
            f.down_accum = 0;
            f.up_accum = 0;
            f.down_total = 0;
            f.up_total = 0;
        }
        deltas
    }

    /// 每秒执行一次完整快照（兼容测试与可见窗口路径）。
    #[cfg(test)]
    pub fn snapshot(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
    ) -> FlowSnapshotOut {
        self.snapshot_with_detail(estats, true)
    }

    #[cfg(test)]
    pub fn snapshot_with_detail(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
        detailed: bool,
    ) -> FlowSnapshotOut {
        self.sample(estats, detailed, Duration::from_secs(1))
    }

    /// 按实际时间间隔换算速率，历史和配额始终使用未折算的字节数。托盘模式跳过详情树。
    pub fn sample(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
        detailed: bool,
        elapsed: Duration,
    ) -> FlowSnapshotOut {
        self.flush_handshakes(false);
        let scale = if elapsed.is_zero() {
            1.0
        } else {
            1.0 / elapsed.as_secs_f64()
        };
        let rate = |bytes: u64| (bytes as f64 * scale).round() as u64;
        let now_ts = Utc::now().timestamp();
        self.flows
            .retain(|_, f| !f.ephemeral || now_ts - f.last_active_ts <= EPHEMERAL_TTL_SECS);

        // 1. 结算网卡实时速率并计算物理网卡去重总速率
        let adapter_rates = std::mem::take(&mut self.adapter_accum);
        let mut hardware_down_bytes = 0u64;
        let mut hardware_up_bytes = 0u64;
        let mut has_hw_adapter = false;

        for rec in self.adapters.by_index.values() {
            if rec.info.kind == AdapterKind::Loopback {
                continue;
            }
            let (d, u) = adapter_rates
                .get(&rec.info.if_idx)
                .copied()
                .unwrap_or((0, 0));
            if (rec.info.is_up || d > 0 || u > 0)
                && rec.info.is_hardware
                && rec.info.kind.is_physical()
            {
                has_hw_adapter = true;
                hardware_down_bytes = hardware_down_bytes.saturating_add(d);
                hardware_up_bytes = hardware_up_bytes.saturating_add(u);
            }
        }
        self.last_adapter_rates.clear();
        for (index, (down, up)) in adapter_rates {
            self.last_adapter_rates
                .insert(index, (rate(down), rate(up)));
        }

        // 2. 结算连接级速率
        for entry in self.flows.values_mut() {
            entry.down_rate = rate(entry.down_accum);
            entry.up_rate = rate(entry.up_accum);
            entry.down_total = entry.down_total.saturating_add(entry.down_accum);
            entry.up_total = entry.up_total.saturating_add(entry.up_accum);
            entry.down_accum = 0;
            entry.up_accum = 0;
        }

        // 3. 结算进程级速率、60 秒滚动曲线、SQLite 增量与配额基线
        let mut deltas = Vec::new();
        let mut session_totals =
            HashMap::with_capacity(if detailed { 0 } else { self.counters.len() });
        let mut process_down_bytes = 0u64;
        let mut process_up_bytes = 0u64;

        for (exe, c) in self.counters.iter_mut() {
            if let Some(delta) = c.take_delta(exe) {
                deltas.push(delta);
            }
            c.recorded_down = 0;
            c.recorded_up = 0;
            let down_rate = rate(c.down_accum);
            let up_rate = rate(c.up_accum);
            c.last_down_rate = down_rate;
            c.last_up_rate = up_rate;
            process_down_bytes = process_down_bytes.saturating_add(c.down_accum);
            process_up_bytes = process_up_bytes.saturating_add(c.up_accum);
            c.session_down = c.session_down.saturating_add(c.down_accum);
            c.session_up = c.session_up.saturating_add(c.up_accum);
            c.down_accum = 0;
            c.up_accum = 0;

            push_capped(&mut c.down_history, down_rate, PROCESS_HISTORY_LEN);
            push_capped(&mut c.up_history, up_rate, PROCESS_HISTORY_LEN);

            for pc in c.pid_counters.values_mut() {
                let cdr = pc.down_accum;
                let cur = pc.up_accum;
                pc.last_down_rate = rate(cdr);
                pc.last_up_rate = rate(cur);
                pc.session_down = pc.session_down.saturating_add(cdr);
                pc.session_up = pc.session_up.saturating_add(cur);
                pc.down_accum = 0;
                pc.up_accum = 0;
            }

            if !detailed {
                session_totals.insert(exe.to_string(), c.session_down.saturating_add(c.session_up));
            }
        }

        // 若本机存在活跃物理网卡，则顶栏全局速率仅汇总物理网卡，彻底消除 TUN/本地代理双计；
        // 在纯虚拟网卡环境或单测中自动回退到进程累计。
        let (down_bytes, up_bytes) = if has_hw_adapter {
            (hardware_down_bytes, hardware_up_bytes)
        } else {
            (process_down_bytes, process_up_bytes)
        };

        let (total_down_rate, total_up_rate) = (rate(down_bytes), rate(up_bytes));
        self.last_total_down_rate = total_down_rate;
        self.last_total_up_rate = total_up_rate;
        self.session_total_down = self.session_total_down.saturating_add(down_bytes);
        self.session_total_up = self.session_total_up.saturating_add(up_bytes);

        self.global_down_hist.push_back(total_down_rate);
        while self.global_down_hist.len() > GLOBAL_HISTORY_LEN {
            self.global_down_hist.pop_front();
        }
        self.global_up_hist.push_back(total_up_rate);
        while self.global_up_hist.len() > GLOBAL_HISTORY_LEN {
            self.global_up_hist.pop_front();
        }

        if !detailed {
            return FlowSnapshotOut {
                processes: HashMap::new(),
                session_totals,
                adapters: Vec::new(),
                is_metered: self.adapters.is_metered,
                system_proxy_server: None,
                has_tun_adapter: self.adapters.has_tun_adapter,
                deltas,
                total_down_rate,
                total_up_rate,
                session_total_down: self.session_total_down,
                session_total_up: self.session_total_up,
                global_down_history: Vec::new(),
                global_up_history: Vec::new(),
            };
        }

        let mut out = self.build_ui_view(estats);
        out.deltas = deltas;
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn update_flow_packet_state(
    entry: &mut FlowEntry,
    if_idx: u32,
    down: u64,
    up: u64,
    outbound: bool,
    tcp_meta: Option<TcpPacketMeta>,
    inspect: Option<PacketInspect>,
    now_ts: i64,
    qpc_freq: i64,
) {
    entry.down_accum = entry.down_accum.saturating_add(down);
    entry.up_accum = entry.up_accum.saturating_add(up);
    entry.last_active_ts = now_ts;
    if if_idx != 0 {
        entry.if_idx = if_idx;
    }

    if let Some(meta) = tcp_meta {
        if outbound {
            entry.last_out_seq = meta.seq;
            entry.last_out_ack = meta.ack;
            if meta.initial_syn() {
                entry.syn_qpc = Some(meta.timestamp_qpc);
                if entry.tcp_state == TcpConnState::Unknown {
                    entry.tcp_state = TcpConnState::SynSent;
                }
            }
        } else {
            entry.last_in_seq = meta.seq;
            entry.last_in_ack = meta.ack;
            if (meta.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK)) == (TCP_FLAG_SYN | TCP_FLAG_ACK) {
                if let Some(syn_ts) = entry.syn_qpc.take()
                    && qpc_freq > 0
                    && meta.timestamp_qpc >= syn_ts
                {
                    let rtt = ((meta.timestamp_qpc - syn_ts) as f64 * 1000.0 / qpc_freq as f64)
                        .round() as u32;
                    if rtt < 60_000 {
                        entry.handshake_rtt_ms = Some(rtt.max(1));
                    }
                }
                entry.tcp_state = TcpConnState::Established;
            }
        }
    }

    if let Some(insp) = inspect {
        entry.inspected_pkts = entry.inspected_pkts.saturating_add(1);
        if insp.is_proxy_protocol {
            entry.proxy_protocol = true;
        }
        if entry.domain.is_none() && insp.domain.is_some() {
            entry.domain = insp.domain;
        }
    }
}

fn query_qpc_frequency() -> i64 {
    unsafe {
        let mut freq = 0i64;
        if QueryPerformanceFrequency(&mut freq).is_ok() && freq > 0 {
            freq
        } else {
            10_000_000
        }
    }
}

fn push_capped(history: &mut Vec<u64>, val: u64, cap: usize) {
    history.push(val);
    if history.len() > cap {
        let excess = history.len() - cap;
        history.drain(0..excess);
    }
}
