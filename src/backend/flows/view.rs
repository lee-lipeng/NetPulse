//! 将已结算计数器投影为界面数据，在筛选最活跃连接后才复制明细字符串。

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;

use super::{FlowEntry, FlowKey, FlowSnapshotOut, FlowTable, MAX_CONNS_PER_APP};
use crate::backend::{adapters::AdapterCatalog, estats::TcpQuality, sockets::display_name};
use crate::types::{
    AdapterInfo, AdapterKind, ChildPidStats, ConnectionInfo, ProcessStats, TrafficRoute,
};

struct ConnectionCandidate<'a> {
    key: &'a FlowKey,
    entry: &'a FlowEntry,
    route: TrafficRoute,
    proxy_peer: Option<String>,
}

fn top_connections(
    mut candidates: Vec<ConnectionCandidate<'_>>,
    adapters: &AdapterCatalog,
    estats: &HashMap<(SocketAddr, SocketAddr), TcpQuality>,
) -> Vec<ConnectionInfo> {
    let rank = |candidate: &ConnectionCandidate<'_>| {
        let entry = candidate.entry;
        (
            Reverse(entry.down_rate.saturating_add(entry.up_rate)),
            Reverse(entry.down_total.saturating_add(entry.up_total)),
            Reverse(entry.last_active_ts),
            candidate.key.protocol,
            candidate.key.local,
            candidate.key.remote,
        )
    };
    if candidates.len() > MAX_CONNS_PER_APP {
        candidates.select_nth_unstable_by_key(MAX_CONNS_PER_APP, rank);
        candidates.truncate(MAX_CONNS_PER_APP);
    }
    candidates.sort_unstable_by_key(rank);
    candidates
        .into_iter()
        .map(|candidate| {
            let ConnectionCandidate {
                key,
                entry,
                route,
                proxy_peer,
            } = candidate;
            let (adapter_name, adapter_kind) = adapters.adapter_name_and_kind(entry.if_idx);
            let quality = estats.get(&(key.local, key.remote)).copied();
            let rtt_ms = quality.and_then(|q| q.rtt_ms).or(entry.handshake_rtt_ms);
            let min_rtt_ms = quality
                .and_then(|q| q.min_rtt_ms)
                .or(entry.handshake_rtt_ms);
            let retrans_pkts = quality.map_or(0, |q| q.retrans_pkts);
            let retrans_pct = quality.and_then(|q| q.retrans_pct);

            ConnectionInfo {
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
            }
        })
        .collect()
}

impl FlowTable {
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

        let mut conns_by_exe: HashMap<&str, Vec<ConnectionCandidate>> = HashMap::new();
        for (key, entry) in self.flows.iter_mut() {
            if entry.exe_path.is_empty() {
                continue;
            }

            if entry.if_idx == 0 && !entry.is_loopback && !self.adapters.by_index.is_empty() {
                entry.if_idx = self
                    .adapters
                    .resolve_if_idx(key.local.ip(), Some(key.remote.ip()));
            }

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

            conns_by_exe
                .entry(&entry.exe_path)
                .or_default()
                .push(ConnectionCandidate {
                    key,
                    entry,
                    route,
                    proxy_peer,
                });
        }

        let mut processes = HashMap::with_capacity(self.counters.len());
        let mut session_totals = HashMap::with_capacity(self.counters.len());

        for (exe, c) in &self.counters {
            let name = display_name(exe);
            let display_title = c.title.clone().unwrap_or_else(|| name.clone());
            let candidates = conns_by_exe.remove(exe.as_ref()).unwrap_or_default();
            let connection_count = candidates.len();

            let mut adapter_weights: HashMap<u32, u64> = HashMap::new();
            let mut route_weights: HashMap<TrafficRoute, u64> = HashMap::new();
            let mut direct_rate = 0u64;
            let mut proxy_rate = 0u64;
            let mut lan_rate = 0u64;
            let mut service_set: HashSet<String> = HashSet::new();
            let mut pid_conn_counts: HashMap<u32, usize> = HashMap::new();

            // 展示上限只影响抽屉明细，程序、路由、PID 和网卡统计必须覆盖所有连接。
            for candidate in &candidates {
                let cn = candidate.entry;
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

                if cn.if_idx != 0 && !cn.is_loopback {
                    let total = adapter_weights.entry(cn.if_idx).or_default();
                    *total = total.saturating_add(weight);
                }
                let total = route_weights.entry(candidate.route).or_default();
                *total = total.saturating_add(weight);

                match candidate.route {
                    TrafficRoute::Direct => direct_rate = direct_rate.saturating_add(r_sum),
                    TrafficRoute::TunProxy | TrafficRoute::LocalProxy => {
                        proxy_rate = proxy_rate.saturating_add(r_sum)
                    }
                    TrafficRoute::Lan => lan_rate = lan_rate.saturating_add(r_sum),
                    _ => {}
                }
            }

            let conns = top_connections(candidates, &self.adapters, estats);

            let mut adapter_list: Vec<(u32, u64)> = adapter_weights.into_iter().collect();
            adapter_list.sort_unstable_by_key(|&(index, weight)| (Reverse(weight), index));
            let primary_adapter_idx = adapter_list.first().map_or(0, |&(id, _)| id);
            let (primary_adapter_name, primary_adapter_kind) =
                self.adapters.adapter_name_and_kind(primary_adapter_idx);
            let adapters_used: Vec<u32> = adapter_list.into_iter().map(|(id, _)| id).collect();

            let mut route_list: Vec<(TrafficRoute, u64)> = route_weights.into_iter().collect();
            route_list.sort_unstable_by_key(|&(route, weight)| (Reverse(weight), route as u8));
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
                    if v.is_empty() {
                        None
                    } else {
                        Some(v.join(", "))
                    }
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
                    .then_with(|| a.pid.cmp(&b.pid))
            });

            let mut services: Vec<String> = service_set.into_iter().collect();
            services.sort();
            let command_line = children
                .iter()
                .find_map(|ch| ch.command_line.clone())
                .or_else(|| self.pid_cmdlines.get(&c.pid).and_then(|o| o.clone()));

            session_totals.insert(exe.to_string(), c.session_down.saturating_add(c.session_up));
            processes.insert(
                exe.to_string(),
                ProcessStats {
                    pid: c.pid,
                    exe_path: exe.to_string(),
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
