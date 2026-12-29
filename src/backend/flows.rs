//! 5 元组流表、端口归属回退表、网卡/代理路由归因、进程级流量计数与单连接深度诊断追踪。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;

use chrono::Local;
use windows::Win32::System::Performance::QueryPerformanceFrequency;

use super::adapters::AdapterCatalog;
use super::app_meta::friendly_app_title;
use super::estats::TcpQuality;
use super::inspect::PacketInspect;
use super::sockets::{
    IPPROTO_TCP, SocketSnapshot, UNKNOWN_EXE, display_name, query_socket_tables, resolve_pid_path,
};
use crate::types::{
    AdapterInfo, AdapterKind, ChildPidStats, ConnectionInfo, GLOBAL_HISTORY_LEN,
    PROCESS_HISTORY_LEN, ProcessStats, TcpConnState, TrafficRoute,
};

/// 端口回退映射键：`(protocol, is_ipv6, local_port)`。
type PortKey = (u8, bool, u16);

fn port_key(protocol: u8, local: SocketAddr) -> PortKey {
    (protocol, local.is_ipv6(), local.port())
}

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
struct FlowEntry {
    pid: u32,
    exe_path: String,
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
    pid: u32,
    session_down: u64,
    session_up: u64,
    down_accum: u64,
    up_accum: u64,
    last_down_rate: u64,
    last_up_rate: u64,
    down_history: Vec<u64>,
    up_history: Vec<u64>,
    pid_counters: HashMap<u32, PidCounter>,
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
    /// `(protocol, is_ipv6, local_port) -> (pid, exe_path)` 端口回退映射。
    port_owners: HashMap<PortKey, (u32, String)>,
    /// 自上次内核表全量刷新以来由 FLOW 事件学习到的新端口归属。
    recent_port_owners: HashMap<PortKey, (u32, String)>,
    /// 本机监听端口反查表：`(protocol, port) -> (pid, exe_path)`。
    listeners: HashMap<(u8, u16), (u32, String)>,
    counters: HashMap<String, ExeCounter>,
    pid_cache: HashMap<u32, Option<String>>,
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

    fn resolve_path(&mut self, pid: u32) -> Option<String> {
        if let Some(cached) = self.pid_cache.get(&pid) {
            return cached.clone();
        }
        let resolved = resolve_pid_path(pid);
        self.pid_cache.insert(pid, resolved.clone());
        resolved
    }

    /// 由 WinDivert FLOW 事件注册新连接。
    pub fn insert_flow(&mut self, protocol: u8, local: SocketAddr, remote: SocketAddr, pid: u32) {
        self.insert_flow_inner(protocol, local, remote, pid, TcpConnState::Unknown, None, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_flow_inner(
        &mut self,
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
        pid: u32,
        tcp_state: TcpConnState,
        service_name: Option<String>,
        recent: bool,
    ) {
        let exe_path = self.resolve_path(pid).unwrap_or_default();
        let now_ts = Local::now().timestamp();
        if let Some(ref svc) = service_name && pid != 0 {
            self.pid_services.entry(pid).or_default().insert(svc.clone());
        }
        if !exe_path.is_empty() {
            let c = self.counters.entry(exe_path.clone()).or_default();
            c.pid = pid;
            if pid != 0 {
                c.pid_counters.entry(pid).or_default();
            }
            self.note_port_owner(protocol, local, pid, exe_path.clone(), recent);
        }

        let is_lb = local.ip().is_loopback() || remote.ip().is_loopback();
        let key = FlowKey::new(protocol, local, remote);
        if let Some(existing) = self.flows.get_mut(&key) {
            existing.pid = pid;
            if !exe_path.is_empty() {
                existing.exe_path = exe_path;
            }
            if tcp_state != TcpConnState::Unknown {
                existing.tcp_state = tcp_state;
            }
            if service_name.is_some() {
                existing.service_name = service_name;
            }
            existing.ephemeral = false;
            existing.last_active_ts = now_ts;
        } else {
            self.flows.insert(
                key,
                FlowEntry {
                    pid,
                    exe_path,
                    if_idx: 0,
                    tcp_state,
                    service_name,
                    domain: None,
                    proxy_protocol: false,
                    inspected_pkts: 0,
                    syn_qpc: None,
                    handshake_rtt_ms: None,
                    last_out_seq: 0,
                    last_out_ack: 0,
                    last_in_seq: 0,
                    last_in_ack: 0,
                    is_loopback: is_lb,
                    down_accum: 0,
                    up_accum: 0,
                    down_rate: 0,
                    up_rate: 0,
                    down_total: 0,
                    up_total: 0,
                    last_active_ts: now_ts,
                    ephemeral: false,
                },
            );
        }
    }

    fn insert_port_owner_inner(
        &mut self,
        protocol: u8,
        local: SocketAddr,
        pid: u32,
        service_name: Option<String>,
        recent: bool,
    ) {
        if let Some(svc) = service_name && pid != 0 {
            self.pid_services.entry(pid).or_default().insert(svc);
        }
        let Some(exe_path) = self.resolve_path(pid) else {
            return;
        };
        if exe_path.is_empty() {
            return;
        }
        let c = self.counters.entry(exe_path.clone()).or_default();
        c.pid = pid;
        if pid != 0 {
            c.pid_counters.entry(pid).or_default();
        }
        self.note_port_owner(protocol, local, pid, exe_path, recent);
    }

    fn note_port_owner(
        &mut self,
        protocol: u8,
        local: SocketAddr,
        pid: u32,
        exe: String,
        recent: bool,
    ) {
        if local.port() == 0 {
            return;
        }
        let key = port_key(protocol, local);
        if recent {
            self.recent_port_owners.insert(key, (pid, exe.clone()));
        }
        self.port_owners.insert(key, (pid, exe));
    }

    /// 移除已关闭的 5 元组连接（保留端口回退映射，由下次全量表刷新自然清理）。
    pub fn remove_flow(&mut self, protocol: u8, local: SocketAddr, remote: SocketAddr) {
        self.flows.remove(&FlowKey::new(protocol, local, remote));
    }

    /// 查找数据包的归属程序路径（三层回退：精确 5 元组 → 反向 5 元组 → 本地端口回退表）。
    pub fn lookup_owner(
        &self,
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> Option<(u32, String)> {
        if let Some(entry) = self
            .flows
            .get(&FlowKey::new(protocol, local, remote))
            .or_else(|| self.flows.get(&FlowKey::new(protocol, remote, local)))
            && !entry.exe_path.is_empty()
        {
            return Some((entry.pid, entry.exe_path.clone()));
        }
        self.port_owners.get(&port_key(protocol, local)).cloned()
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
    pub fn tcp_reset_context(&self, local: SocketAddr, remote: SocketAddr) -> Option<TcpResetContext> {
        let entry = self
            .flows
            .get(&FlowKey::new(IPPROTO_TCP, local, remote))?;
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
                    && e.exe_path == key_lc
                    && !e.is_loopback
                    && matches!(e.tcp_state, TcpConnState::Established | TcpConnState::Unknown)
            })
            .map(|(k, e)| {
                (
                    (k.local, k.remote),
                    e.down_rate + e.up_rate + e.down_total + e.up_total,
                )
            })
            .collect();
        out.sort_by_key(|b| std::cmp::Reverse(b.1));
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

        let target_exe = match exe_path {
            Some(p) if !p.is_empty() => p,
            _ => UNKNOWN_EXE,
        };
        let c = self.counters.entry(target_exe.to_string()).or_default();
        if pid != 0 {
            c.pid = pid;
            let pc = c.pid_counters.entry(pid).or_default();
            pc.down_accum = pc.down_accum.saturating_add(down);
            pc.up_accum = pc.up_accum.saturating_add(up);
        }
        c.down_accum = c.down_accum.saturating_add(down);
        c.up_accum = c.up_accum.saturating_add(up);

        let outbound = up > 0;
        let qpc_freq = self.qpc_freq;

        // 同时累计到对应 5 元组连接明细
        if let Some((proto, local, remote)) = flow_tuple {
            let now_ts = Local::now().timestamp();
            let k1 = FlowKey::new(proto, local, remote);
            let k2 = FlowKey::new(proto, remote, local);
            if let Some(entry) = self.flows.get_mut(&k1) {
                update_flow_packet_state(
                    entry, if_idx, down, up, outbound, tcp_meta, inspect, now_ts, qpc_freq,
                );
            } else if let Some(entry) = self.flows.get_mut(&k2) {
                update_flow_packet_state(
                    entry, if_idx, down, up, outbound, tcp_meta, inspect, now_ts, qpc_freq,
                );
            } else if target_exe != UNKNOWN_EXE {
                let mut entry = FlowEntry {
                    pid,
                    exe_path: target_exe.to_string(),
                    if_idx,
                    tcp_state: if proto == IPPROTO_TCP {
                        TcpConnState::Established
                    } else {
                        TcpConnState::Unknown
                    },
                    service_name: None,
                    domain: None,
                    proxy_protocol: false,
                    inspected_pkts: 0,
                    syn_qpc: None,
                    handshake_rtt_ms: None,
                    last_out_seq: 0,
                    last_out_ack: 0,
                    last_in_seq: 0,
                    last_in_ack: 0,
                    is_loopback: false,
                    down_accum: 0,
                    up_accum: 0,
                    down_rate: 0,
                    up_rate: 0,
                    down_total: 0,
                    up_total: 0,
                    last_active_ts: now_ts,
                    ephemeral: true,
                };
                update_flow_packet_state(
                    &mut entry, if_idx, down, up, outbound, tcp_meta, inspect, now_ts, qpc_freq,
                );
                self.flows.insert(k1, entry);
            }
        }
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

        let Some((client_pid, client_exe)) =
            self.lookup_owner(proto, client_local, client_remote)
        else {
            return;
        };
        if client_exe.is_empty() || client_exe == UNKNOWN_EXE {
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
        let now_ts = Local::now().timestamp();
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
            service_name: None,
            domain: None,
            proxy_protocol: false,
            inspected_pkts: 0,
            syn_qpc: None,
            handshake_rtt_ms: None,
            last_out_seq: 0,
            last_out_ack: 0,
            last_in_seq: 0,
            last_in_ack: 0,
            is_loopback: true,
            down_accum: 0,
            up_accum: 0,
            down_rate: 0,
            up_rate: 0,
            down_total: 0,
            up_total: 0,
            last_active_ts: now_ts,
            ephemeral: true,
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
            let c = self.counters.entry(client_exe).or_default();
            if client_pid != 0 {
                c.pid = client_pid;
                let pc = c.pid_counters.entry(client_pid).or_default();
                pc.down_accum = pc.down_accum.saturating_add(down);
                pc.up_accum = pc.up_accum.saturating_add(up);
            }
            c.down_accum = c.down_accum.saturating_add(down);
            c.up_accum = c.up_accum.saturating_add(up);
        }
    }

    pub fn known_pid_paths(&self) -> HashMap<u32, Option<String>> {
        self.pid_cache.clone()
    }

    /// 应用在锁外采集到的系统 Socket 表快照（含 TCP 状态、系统服务名、监听表与进程命令行）。
    pub fn apply_socket_snapshot(&mut self, snap: SocketSnapshot) -> usize {
        for (pid, path) in snap.resolved {
            self.pid_cache.entry(pid).or_insert(path);
        }
        for (pid, cmd) in snap.cmdlines {
            self.pid_cmdlines.entry(pid).or_insert(cmd);
        }
        if !snap.listeners.is_empty() || snap.complete {
            self.listeners = snap.listeners;
        }

        if snap.complete {
            let mut fresh = HashMap::new();
            let mut active_pids: HashSet<u32> = HashSet::with_capacity(snap.rows.len());
            for row in &snap.rows {
                if row.pid != 0 {
                    active_pids.insert(row.pid);
                }
                if row.local.port() == 0 {
                    continue;
                }
                if let Some(exe) = self.resolve_path(row.pid) {
                    fresh.insert(port_key(row.protocol, row.local), (row.pid, exe));
                }
            }
            let recent: Vec<_> = self.recent_port_owners.drain().collect();
            for (k, v) in recent {
                if v.0 != 0 {
                    active_pids.insert(v.0);
                }
                fresh.insert(k, v);
            }
            self.port_owners = fresh;

            let active_tcp: HashSet<FlowKey> = snap
                .rows
                .iter()
                .filter_map(|r| r.remote.map(|rem| FlowKey::new(r.protocol, r.local, rem)))
                .collect();
            let now_ts = Local::now().timestamp();
            self.flows.retain(|k, entry| {
                let keep = if entry.ephemeral {
                    now_ts - entry.last_active_ts <= EPHEMERAL_TTL_SECS
                } else if k.protocol == IPPROTO_TCP {
                    active_tcp.contains(k) || now_ts - entry.last_active_ts <= 5
                } else {
                    now_ts - entry.last_active_ts <= 60
                };
                if keep && entry.pid != 0 {
                    active_pids.insert(entry.pid);
                }
                keep
            });

            for &(pid, _) in self.listeners.values() {
                if pid != 0 {
                    active_pids.insert(pid);
                }
            }

            // 定期回收已退出进程的 PID 路径/命令行/服务缓存，防止长期运行导致内存缓慢膨胀
            if self.pid_cache.len() > 256 {
                self.pid_cache.retain(|pid, _| active_pids.contains(pid));
            }
            if self.pid_cmdlines.len() > 128 {
                self.pid_cmdlines.retain(|pid, _| active_pids.contains(pid));
            }
            if self.pid_services.len() > 128 {
                self.pid_services.retain(|pid, _| active_pids.contains(pid));
            }
            for counter in self.counters.values_mut() {
                if counter.pid_counters.len() > 16 {
                    counter.pid_counters.retain(|pid, pc| {
                        active_pids.contains(pid)
                            || pc.session_down > 0
                            || pc.session_up > 0
                            || pc.down_accum > 0
                            || pc.up_accum > 0
                    });
                }
            }
        }

        for row in &snap.rows {
            match row.remote {
                Some(remote) if !remote.ip().is_unspecified() && remote.port() != 0 => {
                    self.insert_flow_inner(
                        row.protocol,
                        row.local,
                        remote,
                        row.pid,
                        row.tcp_state,
                        row.service_name.clone(),
                        false,
                    );
                }
                _ => {
                    self.insert_port_owner_inner(
                        row.protocol,
                        row.local,
                        row.pid,
                        row.service_name.clone(),
                        false,
                    );
                }
            }
        }
        snap.rows.len()
    }

    /// 启动时引导加载网卡画像与现有连接。
    pub fn bootstrap(&mut self) {
        self.adapters = AdapterCatalog::refresh();
        let snap = query_socket_tables(&self.known_pid_paths());
        let n = self.apply_socket_snapshot(snap);
        tracing::info!(
            "bootstrapped {} adapters, {} existing socket entries (tun={}, proxy={:?})",
            self.adapters.by_index.len(),
            n,
            self.adapters.has_tun_adapter,
            self.adapters.system_proxy_display
        );
    }

    /// 清零本次打开工具后的累计流量（不清除活跃连接归属关系）。
    pub fn reset_session(&mut self) {
        self.session_total_down = 0;
        self.session_total_up = 0;
        for c in self.counters.values_mut() {
            c.session_down = 0;
            c.session_up = 0;
            c.down_history.clear();
            c.up_history.clear();
            for pc in c.pid_counters.values_mut() {
                pc.session_down = 0;
                pc.session_up = 0;
            }
        }
        for f in self.flows.values_mut() {
            f.down_total = 0;
            f.up_total = 0;
        }
    }

    /// 每秒执行一次完整快照（兼容测试与可见窗口路径）。
    #[cfg(test)]
    pub fn snapshot(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
    ) -> FlowSnapshotOut {
        self.snapshot_with_detail(estats, true)
    }

    /// 每秒执行一次：结算速率、推进 60 秒全局/进程历史、计算物理总吞吐与 SQLite 增量。
    ///
    /// 当 `detailed == false`（窗口隐藏在托盘）时跳过构建 UI 专属的进程/连接详情树，
    /// 仅产出配额所需的 `session_totals`、落盘 `deltas` 与托盘速率摘要，大幅降低后台内存分配。
    pub fn snapshot_with_detail(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
        detailed: bool,
    ) -> FlowSnapshotOut {
        let now_ts = Local::now().timestamp();
        self.flows
            .retain(|_, f| !f.ephemeral || now_ts - f.last_active_ts <= EPHEMERAL_TTL_SECS);

        // 1. 结算网卡实时速率并计算物理网卡去重总速率
        let adapter_rates = std::mem::take(&mut self.adapter_accum);
        let mut hw_down_rate = 0u64;
        let mut hw_up_rate = 0u64;
        let mut has_hw_adapter = false;

        for rec in self.adapters.by_index.values() {
            if rec.info.kind == AdapterKind::Loopback {
                continue;
            }
            let (d, u) = adapter_rates.get(&rec.info.if_idx).copied().unwrap_or((0, 0));
            if (rec.info.is_up || d > 0 || u > 0)
                && rec.info.is_hardware
                && rec.info.kind.is_physical()
            {
                has_hw_adapter = true;
                hw_down_rate = hw_down_rate.saturating_add(d);
                hw_up_rate = hw_up_rate.saturating_add(u);
            }
        }
        self.last_adapter_rates = adapter_rates;

        // 2. 结算连接级速率
        for entry in self.flows.values_mut() {
            entry.down_rate = entry.down_accum;
            entry.up_rate = entry.up_accum;
            entry.down_total = entry.down_total.saturating_add(entry.down_accum);
            entry.up_total = entry.up_total.saturating_add(entry.up_accum);
            entry.down_accum = 0;
            entry.up_accum = 0;
        }

        // 3. 结算进程级速率、60 秒滚动曲线、SQLite 增量与配额基线
        let mut deltas = Vec::new();
        let mut session_totals = HashMap::with_capacity(self.counters.len());
        let mut sum_proc_down_rate = 0u64;
        let mut sum_proc_up_rate = 0u64;

        for (exe, c) in self.counters.iter_mut() {
            let down_rate = c.down_accum;
            let up_rate = c.up_accum;
            c.last_down_rate = down_rate;
            c.last_up_rate = up_rate;
            c.session_down = c.session_down.saturating_add(down_rate);
            c.session_up = c.session_up.saturating_add(up_rate);
            c.down_accum = 0;
            c.up_accum = 0;

            push_capped(&mut c.down_history, down_rate, PROCESS_HISTORY_LEN);
            push_capped(&mut c.up_history, up_rate, PROCESS_HISTORY_LEN);

            for pc in c.pid_counters.values_mut() {
                let cdr = pc.down_accum;
                let cur = pc.up_accum;
                pc.last_down_rate = cdr;
                pc.last_up_rate = cur;
                pc.session_down = pc.session_down.saturating_add(cdr);
                pc.session_up = pc.session_up.saturating_add(cur);
                pc.down_accum = 0;
                pc.up_accum = 0;
            }

            sum_proc_down_rate = sum_proc_down_rate.saturating_add(down_rate);
            sum_proc_up_rate = sum_proc_up_rate.saturating_add(up_rate);

            session_totals.insert(exe.clone(), c.session_down.saturating_add(c.session_up));
            if down_rate > 0 || up_rate > 0 {
                let display_title = friendly_app_title(exe);
                deltas.push((exe.clone(), display_title, down_rate, up_rate));
            }
        }

        // 若本机存在活跃物理网卡，则顶栏全局速率仅汇总物理网卡，彻底消除 TUN/本地代理双计；
        // 在纯虚拟网卡环境或单测中自动回退到进程累计。
        let (total_down_rate, total_up_rate) = if has_hw_adapter {
            (hw_down_rate, hw_up_rate)
        } else {
            (sum_proc_down_rate, sum_proc_up_rate)
        };

        self.last_total_down_rate = total_down_rate;
        self.last_total_up_rate = total_up_rate;
        self.session_total_down = self.session_total_down.saturating_add(total_down_rate);
        self.session_total_up = self.session_total_up.saturating_add(total_up_rate);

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
        out.session_totals = session_totals;
        out.deltas = deltas;
        out
    }

    /// 基于最近一次已结算的计数器状态构建完整 UI 视图（不重复累加字节、不推进历史序列）。
    ///
    /// 用于主窗口从托盘恢复显示时立即向界面回填完整进程与连接表。
    pub fn build_ui_view(
        &mut self,
        estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
    ) -> FlowSnapshotOut {
        let mut adapters_out: Vec<AdapterInfo> = self
            .adapters
            .by_index
            .values()
            .filter(|rec| {
                let (d, u) = self
                    .last_adapter_rates
                    .get(&rec.info.if_idx)
                    .copied()
                    .unwrap_or((0, 0));
                rec.info.kind != AdapterKind::Loopback && (rec.info.is_up || d > 0 || u > 0)
            })
            .map(|rec| {
                let mut info = rec.info.clone();
                let (d, u) = self
                    .last_adapter_rates
                    .get(&info.if_idx)
                    .copied()
                    .unwrap_or((0, 0));
                info.down_rate = d;
                info.up_rate = u;
                info
            })
            .collect();

        // 按「物理网卡 -> TUN/VPN -> 虚拟网卡」+ 名称字典序稳定排序，
        // 避免网卡实时速率波动导致下拉列表与悬浮卡片每秒跳动错位。
        adapters_out.sort_by(|a, b| {
            let tier = |ad: &AdapterInfo| -> u8 {
                if ad.is_hardware && ad.kind.is_physical() {
                    0
                } else if ad.kind == AdapterKind::TunVpn {
                    1
                } else {
                    2
                }
            };
            tier(a)
                .cmp(&tier(b))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.if_idx.cmp(&b.if_idx))
        });

        let mut conns_by_exe: HashMap<String, Vec<ConnectionInfo>> = HashMap::new();
        for (key, entry) in self.flows.iter_mut() {
            if entry.exe_path.is_empty() {
                continue;
            }

            if entry.if_idx == 0 && !entry.is_loopback && !self.adapters.by_index.is_empty() {
                entry.if_idx = self
                    .adapters
                    .resolve_if_idx(key.local.ip(), Some(key.remote.ip()));
            }
            let (adapter_name, adapter_kind) = self.adapters.adapter_name_and_kind(entry.if_idx);

            let listener_exe = if key.remote.ip().is_loopback() {
                self.listeners
                    .get(&(key.protocol, key.remote.port()))
                    .map(|(_, ex)| ex.as_str())
            } else {
                None
            };
            let (route, proxy_peer) = self.adapters.classify_route(
                entry.if_idx,
                key.local,
                key.remote,
                entry.proxy_protocol,
                listener_exe,
            );

            let quality = estats.get(&(key.local, key.remote)).copied();
            let rtt_ms = quality
                .and_then(|q| q.rtt_ms)
                .or(entry.handshake_rtt_ms);
            let min_rtt_ms = quality
                .and_then(|q| q.min_rtt_ms)
                .or(entry.handshake_rtt_ms);
            let retrans_pkts = quality.map_or(0, |q| q.retrans_pkts);
            let retrans_pct = quality.and_then(|q| q.retrans_pct);

            conns_by_exe
                .entry(entry.exe_path.clone())
                .or_default()
                .push(ConnectionInfo {
                    protocol: key.protocol,
                    local: key.local,
                    remote: Some(key.remote),
                    pid: entry.pid,
                    if_idx: entry.if_idx,
                    adapter_name,
                    adapter_kind,
                    route,
                    domain: entry.domain.clone(),
                    proxy_peer,
                    tcp_state: entry.tcp_state,
                    service_name: entry.service_name.clone(),
                    rtt_ms,
                    min_rtt_ms,
                    retrans_pkts,
                    retrans_pct,
                    down_rate: entry.down_rate,
                    up_rate: entry.up_rate,
                    down_total: entry.down_total,
                    up_total: entry.up_total,
                    last_active_ts: entry.last_active_ts,
                });
        }

        for list in conns_by_exe.values_mut() {
            list.sort_by(|a, b| {
                let ra = a.down_rate.saturating_add(a.up_rate);
                let rb = b.down_rate.saturating_add(b.up_rate);
                rb.cmp(&ra)
                    .then_with(|| {
                        b.down_total
                            .saturating_add(b.up_total)
                            .cmp(&a.down_total.saturating_add(a.up_total))
                    })
                    .then_with(|| b.last_active_ts.cmp(&a.last_active_ts))
            });
            if list.len() > MAX_CONNS_PER_APP {
                list.truncate(MAX_CONNS_PER_APP);
            }
        }

        let mut processes = HashMap::with_capacity(self.counters.len());
        let mut session_totals = HashMap::with_capacity(self.counters.len());

        for (exe, c) in &self.counters {
            let name = display_name(exe);
            let display_title = friendly_app_title(exe);
            let conns = conns_by_exe.remove(exe).unwrap_or_default();
            let connection_count = conns.len();

            let mut adapter_weights: HashMap<u32, u64> = HashMap::new();
            let mut route_weights: HashMap<TrafficRoute, u64> = HashMap::new();
            let mut direct_rate = 0u64;
            let mut proxy_rate = 0u64;
            let mut lan_rate = 0u64;
            let mut service_set: HashSet<String> = HashSet::new();
            let mut pid_conn_counts: HashMap<u32, usize> = HashMap::new();

            for cn in &conns {
                if cn.pid != 0 {
                    *pid_conn_counts.entry(cn.pid).or_default() += 1;
                }
                if let Some(ref svc) = cn.service_name {
                    service_set.insert(svc.clone());
                }
                let r_sum = cn.down_rate.saturating_add(cn.up_rate);
                let weight = r_sum
                    .saturating_mul(1000)
                    .saturating_add(cn.down_total.saturating_add(cn.up_total))
                    .saturating_add(1);

                if cn.if_idx != 0 && cn.adapter_kind != AdapterKind::Loopback {
                    *adapter_weights.entry(cn.if_idx).or_default() += weight;
                }
                *route_weights.entry(cn.route).or_default() += weight;

                match cn.route {
                    TrafficRoute::Direct => direct_rate = direct_rate.saturating_add(r_sum),
                    TrafficRoute::TunProxy | TrafficRoute::LocalProxy => {
                        proxy_rate = proxy_rate.saturating_add(r_sum)
                    }
                    TrafficRoute::Lan => lan_rate = lan_rate.saturating_add(r_sum),
                    _ => {}
                }
            }

            let mut adapter_list: Vec<(u32, u64)> = adapter_weights.into_iter().collect();
            adapter_list.sort_by_key(|b| std::cmp::Reverse(b.1));
            let primary_adapter_idx = adapter_list.first().map_or(0, |&(id, _)| id);
            let (primary_adapter_name, primary_adapter_kind) =
                self.adapters.adapter_name_and_kind(primary_adapter_idx);
            let adapters_used: Vec<u32> = adapter_list.into_iter().map(|(id, _)| id).collect();

            let mut route_list: Vec<(TrafficRoute, u64)> = route_weights.into_iter().collect();
            route_list.sort_by_key(|b| std::cmp::Reverse(b.1));
            let routes_used: Vec<TrafficRoute> = route_list.into_iter().map(|(r, _)| r).collect();

            let mut children: Vec<ChildPidStats> = Vec::with_capacity(c.pid_counters.len());
            for (&child_pid, pc) in &c.pid_counters {
                let cc = pid_conn_counts.get(&child_pid).copied().unwrap_or(0);
                let pid_svc = self.pid_services.get(&child_pid).and_then(|set| {
                    let mut v: Vec<&str> = set.iter().map(|s| s.as_str()).collect();
                    v.sort_unstable();
                    for s in &v {
                        service_set.insert((*s).to_string());
                    }
                    if v.is_empty() { None } else { Some(v.join(", ")) }
                });
                let cmdline = self.pid_cmdlines.get(&child_pid).and_then(|o| o.clone());

                if cc > 0
                    || pc.session_down > 0
                    || pc.session_up > 0
                    || pc.last_down_rate > 0
                    || pc.last_up_rate > 0
                {
                    children.push(ChildPidStats {
                        pid: child_pid,
                        down_rate: pc.last_down_rate,
                        up_rate: pc.last_up_rate,
                        session_down: pc.session_down,
                        session_up: pc.session_up,
                        connection_count: cc,
                        service_name: pid_svc,
                        command_line: cmdline,
                    });
                }
            }
            children.sort_by(|a, b| {
                b.down_rate
                    .saturating_add(b.up_rate)
                    .cmp(&a.down_rate.saturating_add(a.up_rate))
                    .then_with(|| b.session_total().cmp(&a.session_total()))
                    .then_with(|| b.connection_count.cmp(&a.connection_count))
            });

            let mut services: Vec<String> = service_set.into_iter().collect();
            services.sort();
            let command_line = children
                .iter()
                .find_map(|ch| ch.command_line.clone())
                .or_else(|| self.pid_cmdlines.get(&c.pid).and_then(|o| o.clone()));

            session_totals.insert(exe.clone(), c.session_down.saturating_add(c.session_up));
            processes.insert(
                exe.clone(),
                ProcessStats {
                    pid: c.pid,
                    exe_path: exe.clone(),
                    name,
                    display_title,
                    down_rate: c.last_down_rate,
                    up_rate: c.last_up_rate,
                    session_down: c.session_down,
                    session_up: c.session_up,
                    down_history: c.down_history.clone(),
                    up_history: c.up_history.clone(),
                    connection_count,
                    primary_adapter_idx,
                    primary_adapter_name,
                    primary_adapter_kind,
                    adapters_used,
                    routes_used,
                    direct_rate,
                    proxy_rate,
                    lan_rate,
                    services,
                    command_line,
                    children,
                    connections: conns,
                    quota_status: None,
                },
            );
        }

        FlowSnapshotOut {
            processes,
            session_totals,
            adapters: adapters_out,
            is_metered: self.adapters.is_metered,
            system_proxy_server: self.adapters.system_proxy_display.clone(),
            has_tun_adapter: self.adapters.has_tun_adapter,
            deltas: Vec::new(),
            total_down_rate: self.last_total_down_rate,
            total_up_rate: self.last_total_up_rate,
            session_total_down: self.session_total_down,
            session_total_up: self.session_total_up,
            global_down_history: self.global_down_hist.iter().copied().collect(),
            global_up_history: self.global_up_hist.iter().copied().collect(),
        }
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
            if (meta.flags & (TCP_FLAG_SYN | TCP_FLAG_ACK)) == TCP_FLAG_SYN {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn sa(ip: [u8; 4], port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port)
    }

    #[test]
    fn attributes_exact_and_udp_port_fallback() {
        let mut ft = FlowTable::new();
        let local = sa([192, 168, 1, 10], 54321);
        let remote = sa([1, 1, 1, 1], 443);

        ft.flows.insert(
            FlowKey::new(6, local, remote),
            FlowEntry {
                pid: 42,
                exe_path: "c:\\demo\\browser.exe".into(),
                if_idx: 0,
                tcp_state: TcpConnState::Established,
                service_name: None,
                domain: Some("cloudflare.com".into()),
                proxy_protocol: false,
                inspected_pkts: 1,
                syn_qpc: None,
                handshake_rtt_ms: Some(18),
                last_out_seq: 0,
                last_out_ack: 0,
                last_in_seq: 0,
                last_in_ack: 0,
                is_loopback: false,
                down_accum: 0,
                up_accum: 0,
                down_rate: 0,
                up_rate: 0,
                down_total: 0,
                up_total: 0,
                last_active_ts: Local::now().timestamp(),
                ephemeral: false,
            },
        );
        ft.port_owners.insert(
            (17, false, 54321),
            (42, "c:\\demo\\browser.exe".into()),
        );

        assert_eq!(
            ft.lookup_owner(6, local, remote).map(|(_, e)| e),
            Some("c:\\demo\\browser.exe".into())
        );
        assert_eq!(
            ft.lookup_owner(6, remote, local).map(|(_, e)| e),
            Some("c:\\demo\\browser.exe".into())
        );
        let other_remote = sa([8, 8, 8, 8], 443);
        assert_eq!(
            ft.lookup_owner(17, local, other_remote).map(|(_, e)| e),
            Some("c:\\demo\\browser.exe".into())
        );

        ft.record_packet(
            Some("c:\\demo\\browser.exe"),
            42,
            Some((6, local, remote)),
            0,
            1500,
            300,
            None,
            None,
        );
        let snap = ft.snapshot(&HashMap::new());
        assert_eq!(snap.total_down_rate, 1500);
        assert_eq!(snap.total_up_rate, 300);
        let proc_stats = snap.processes.get("c:\\demo\\browser.exe").unwrap();
        assert_eq!(proc_stats.session_down, 1500);
        assert_eq!(proc_stats.connections.len(), 1);
        assert_eq!(proc_stats.connections[0].down_total, 1500);
        assert_eq!(
            proc_stats.connections[0].domain.as_deref(),
            Some("cloudflare.com")
        );
        assert_eq!(proc_stats.connections[0].rtt_ms, Some(18));
    }

    #[test]
    fn attributes_local_proxy_loopback_to_client_without_double_counting_hw() {
        let mut ft = FlowTable::new();
        ft.listeners.insert(
            (6, 7890),
            (999, "c:\\proxy\\mihomo.exe".into()),
        );
        let client = sa([127, 0, 0, 1], 55555);
        let proxy = sa([127, 0, 0, 1], 7890);
        ft.port_owners
            .insert((6, false, 55555), (100, "c:\\apps\\chrome.exe".into()));

        ft.record_loopback_packet(
            6,
            client,
            proxy,
            1200,
            Some(PacketInspect {
                domain: Some("github.com".into()),
                is_proxy_protocol: true,
            }),
        );
        ft.record_loopback_packet(6, proxy, client, 4800, None);

        let snap = ft.snapshot(&HashMap::new());
        let chrome = snap.processes.get("c:\\apps\\chrome.exe").unwrap();
        assert_eq!(chrome.up_rate, 1200);
        assert_eq!(chrome.down_rate, 4800);
        assert_eq!(chrome.connections[0].route, TrafficRoute::LocalProxy);
        assert_eq!(chrome.connections[0].domain.as_deref(), Some("github.com"));
        assert_eq!(
            chrome.connections[0].proxy_peer.as_deref(),
            Some("mihomo.exe")
        );
    }

    #[test]
    fn deduplicates_tun_and_physical_adapter_in_global_total_rate() {
        use super::super::adapters::AdapterRecord;

        let mut ft = FlowTable::new();
        let mut cat = AdapterCatalog::default();
        cat.by_index.insert(
            10,
            AdapterRecord {
                info: AdapterInfo {
                    if_idx: 10,
                    name: "WLAN".into(),
                    description: "Intel Wi-Fi 6E".into(),
                    kind: AdapterKind::Wifi,
                    is_hardware: true,
                    is_up: true,
                    ..Default::default()
                },
                ipv4_addrs: vec![(Ipv4Addr::new(192, 168, 1, 50), 24)],
                ipv6_addrs: Vec::new(),
            },
        );
        cat.by_index.insert(
            20,
            AdapterRecord {
                info: AdapterInfo {
                    if_idx: 20,
                    name: "Meta".into(),
                    description: "Wintun Userspace Tunnel".into(),
                    kind: AdapterKind::TunVpn,
                    is_hardware: false,
                    is_up: true,
                    ..Default::default()
                },
                ipv4_addrs: vec![(Ipv4Addr::new(198, 18, 0, 1), 16)],
                ipv6_addrs: Vec::new(),
            },
        );
        ft.update_adapters(cat);

        // Chrome 经 TUN 虚拟网卡收到 2000 B，mihomo 经物理 WLAN 网卡收到 2100 B（含隧道封装）
        ft.record_packet(
            Some("c:\\apps\\chrome.exe"),
            100,
            Some((6, sa([198, 18, 0, 1], 50000), sa([198, 18, 0, 5], 443))),
            20,
            2000,
            200,
            None,
            None,
        );
        ft.record_packet(
            Some("c:\\proxy\\mihomo.exe"),
            200,
            Some((6, sa([192, 168, 1, 50], 51000), sa([1, 2, 3, 4], 443))),
            10,
            2100,
            220,
            None,
            None,
        );

        let snap = ft.snapshot(&HashMap::new());
        // 全局总速率仅统计物理网卡 WLAN（2100 / 220），绝不双计为 4100 / 420
        assert_eq!(snap.total_down_rate, 2100);
        assert_eq!(snap.total_up_rate, 220);

        let chrome = snap.processes.get("c:\\apps\\chrome.exe").unwrap();
        assert_eq!(chrome.primary_adapter_name, "Meta");
        assert_eq!(chrome.connections[0].route, TrafficRoute::TunProxy);

        let mihomo = snap.processes.get("c:\\proxy\\mihomo.exe").unwrap();
        assert_eq!(mihomo.primary_adapter_name, "WLAN");
        assert_eq!(mihomo.connections[0].route, TrafficRoute::Direct);
    }

    #[test]
    fn hidden_snapshot_skips_ui_detail_and_restore_preserves_totals() {
        let mut ft = FlowTable::new();
        let local = sa([192, 168, 1, 10], 55000);
        let remote = sa([1, 1, 1, 1], 443);

        ft.record_packet(
            Some("c:\\apps\\browser.exe"),
            100,
            Some((6, local, remote)),
            0,
            4096,
            512,
            None,
            None,
        );

        let hidden = ft.snapshot_with_detail(&HashMap::new(), false);
        assert!(hidden.processes.is_empty(), "hidden snapshot should skip UI process tree");
        assert_eq!(hidden.total_down_rate, 4096);
        assert_eq!(hidden.total_up_rate, 512);
        assert_eq!(hidden.deltas.len(), 1);
        assert_eq!(
            hidden.session_totals.get("c:\\apps\\browser.exe").copied(),
            Some(4608)
        );

        let restored = ft.build_ui_view(&HashMap::new());
        assert_eq!(restored.total_down_rate, 4096);
        assert_eq!(restored.session_total_down, 4096);
        assert_eq!(restored.global_down_history.last().copied(), Some(4096));
        let proc_s = restored.processes.get("c:\\apps\\browser.exe").unwrap();
        assert_eq!(proc_s.session_down, 4096);
        assert_eq!(proc_s.session_up, 512);
        assert_eq!(proc_s.connections.len(), 1);
    }
}
