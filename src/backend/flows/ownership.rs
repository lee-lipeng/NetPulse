//! 连接和本地端口的进程归属。系统扫描不完整时保留上一次有效映射。

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use chrono::Utc;

use super::{EPHEMERAL_TTL_SECS, FlowEntry, FlowKey, FlowTable, PortKey};
use crate::backend::adapters::AdapterCatalog;
use crate::backend::sockets::{IPPROTO_TCP, SocketSnapshot, query_socket_tables};
use crate::types::TcpConnState;

const CLOSED_TCP_GRACE_SECS: i64 = 5;
const IDLE_UDP_TTL_SECS: i64 = 60;

fn port_key(protocol: u8, local: SocketAddr) -> PortKey {
    (protocol, local.is_ipv6(), local.port())
}

impl FlowTable {
    fn resolve_path(&self, pid: u32) -> Option<Arc<str>> {
        self.pid_cache.get(&pid).cloned().flatten()
    }

    pub(in crate::backend) fn has_pid(&self, pid: u32) -> bool {
        self.pid_cache.contains_key(&pid)
    }

    pub(in crate::backend) fn remember_pid(&mut self, pid: u32, path: Option<String>) {
        self.pid_cache
            .entry(pid)
            .or_insert_with(|| path.map(Arc::from));
    }

    /// 由 WinDivert FLOW 事件注册新连接。
    pub fn insert_flow(&mut self, protocol: u8, local: SocketAddr, remote: SocketAddr, pid: u32) {
        self.insert_flow_inner(
            protocol,
            local,
            remote,
            pid,
            TcpConnState::Unknown,
            None,
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_flow_inner(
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
        let now_ts = Utc::now().timestamp();
        if let Some(ref svc) = service_name
            && pid != 0
        {
            self.pid_services
                .entry(pid)
                .or_default()
                .insert(svc.clone());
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
        if protocol == IPPROTO_TCP
            && let Some(mut entry) = self.claim_handshake(&key, pid, &exe_path)
        {
            entry.pid = pid;
            entry.exe_path = exe_path;
            entry.service_name = service_name;
            if tcp_state != TcpConnState::Unknown {
                entry.tcp_state = tcp_state;
            }
            self.flows.insert(key, entry);
            return;
        }
        if let Some(existing) = self.flows.get_mut(&key) {
            // TIME_WAIT 行可能没有 PID。保留原归属，但同一五元组交给新进程时
            // 必须丢弃前一条连接的域名、握手、服务和字节明细。
            let same_owner = pid == 0
                || (existing.pid == pid && (exe_path.is_empty() || existing.exe_path == exe_path));
            let reopened = matches!(
                existing.tcp_state,
                TcpConnState::Closed | TcpConnState::TimeWait
            ) && (recent || tcp_state == TcpConnState::Established);
            if same_owner && !reopened {
                if tcp_state != TcpConnState::Unknown {
                    existing.tcp_state = tcp_state;
                }
                if service_name.is_some() {
                    existing.service_name = service_name;
                }
                existing.ephemeral = false;
                // 轮询观察到连接仍存在不代表有数据包活动。
                return;
            }
        }
        self.flows.insert(
            key,
            FlowEntry {
                pid,
                exe_path,
                tcp_state,
                service_name,
                is_loopback: is_lb,
                last_active_ts: now_ts,
                ..Default::default()
            },
        );
    }

    fn insert_port_owner_inner(
        &mut self,
        protocol: u8,
        local: SocketAddr,
        pid: u32,
        service_name: Option<String>,
        recent: bool,
    ) {
        if let Some(svc) = service_name
            && pid != 0
        {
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
        exe: Arc<str>,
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

    pub(in crate::backend) fn remove_owned_flow(
        &mut self,
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
        pid: u32,
    ) {
        let key = FlowKey::new(protocol, local, remote);
        if self.flows.get(&key).is_some_and(|entry| entry.pid == pid) {
            self.flows.remove(&key);
        }
    }

    /// 查找数据包的归属程序路径（三层回退：精确 5 元组 → 反向 5 元组 → 本地端口回退表）。
    pub fn lookup_owner(
        &self,
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
    ) -> Option<(u32, Arc<str>)> {
        self.packet_owner(FlowKey::new(protocol, local, remote), false)
    }

    pub(in crate::backend) fn packet_owner(
        &self,
        key: FlowKey,
        opening: bool,
    ) -> Option<(u32, Arc<str>)> {
        if let Some(entry) = self.flows.get(&key).or_else(|| {
            self.flows
                .get(&FlowKey::new(key.protocol, key.remote, key.local))
        }) && !entry.exe_path.is_empty()
        {
            if !entry.active_owner() && (opening || self.handshakes.contains_key(&key)) {
                return None;
            }
            return Some((entry.pid, entry.exe_path.clone()));
        }
        // 上一个进程关闭后，端口回退表要到下一次扫描才更新。新握手不能继承旧进程的规则和流量。
        if opening || self.handshakes.contains_key(&key) {
            return None;
        }
        self.port_owners
            .get(&port_key(key.protocol, key.local))
            .cloned()
    }

    pub fn known_pid_paths(&self) -> HashMap<u32, Option<Arc<str>>> {
        // 无法读取路径时仅有临时 PID 身份。下一轮扫描允许恢复真实程序路径。
        self.pid_cache
            .iter()
            .filter(|(pid, path)| {
                self.pid_cmdlines.contains_key(pid)
                    && path
                        .as_deref()
                        .is_some_and(|value| !value.starts_with("pid:"))
            })
            .map(|(&pid, exe)| (pid, exe.clone()))
            .collect()
    }

    /// 应用在锁外采集到的系统 Socket 表快照（含 TCP 状态、系统服务名、监听表与进程命令行）。
    pub fn apply_socket_snapshot(&mut self, snap: SocketSnapshot) -> usize {
        for (pid, path) in snap.resolved {
            self.pid_cache.insert(pid, path.map(Arc::from));
        }
        for (pid, cmd) in snap.cmdlines {
            self.pid_cmdlines.insert(pid, cmd);
        }
        if snap.complete {
            self.listeners = snap.listeners;
        } else {
            self.listeners.extend(snap.listeners);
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
            for (k, v) in self.recent_port_owners.drain() {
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
            let now_ts = Utc::now().timestamp();
            self.flows.retain(|k, entry| {
                let keep = if entry.ephemeral {
                    now_ts - entry.last_active_ts <= EPHEMERAL_TTL_SECS
                } else if k.protocol == IPPROTO_TCP {
                    active_tcp.contains(k) || now_ts - entry.last_active_ts <= CLOSED_TCP_GRACE_SECS
                } else {
                    now_ts - entry.last_active_ts <= IDLE_UDP_TTL_SECS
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
            self.pid_cache.retain(|pid, _| active_pids.contains(pid));
            self.pid_cmdlines.retain(|pid, _| active_pids.contains(pid));
            self.pid_services.clear();
            // 应用会话累计独立保存，失效 PID 不应永久保留或展示其他进程的命令行。
            for (path, counter) in &mut self.counters {
                counter.pid_counters.retain(|pid, _| {
                    active_pids.contains(pid)
                        && self
                            .pid_cache
                            .get(pid)
                            .and_then(Option::as_ref)
                            .is_some_and(|owner| owner == path)
                });
                if !counter.pid_counters.contains_key(&counter.pid) {
                    counter.pid = counter
                        .pid_counters
                        .keys()
                        .copied()
                        .min()
                        .unwrap_or_default();
                }
            }
            self.counters.retain(|_, counter| {
                !counter.pid_counters.is_empty()
                    || counter.session_down != 0
                    || counter.session_up != 0
                    || counter.down_accum != 0
                    || counter.up_accum != 0
            });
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
}
