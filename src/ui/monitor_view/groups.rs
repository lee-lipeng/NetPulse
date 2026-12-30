//! 监控快照的检索、分组、稳定排序和虚拟行布局。

use crate::backend::sockets::UNKNOWN_EXE;
use crate::i18n::{Lang, tr, trf};
use crate::types::{AdapterKind, AppRule, ProcessStats, QuotaAction, Snapshot, TrafficRoute};
use std::collections::{HashMap, HashSet};

use super::{
    AdapterFilter, DisplayGroup, EXE_HEIGHT, FilterMode, GROUP_HEIGHT, HAIRLINE_HEIGHT,
    MonitorCacheKey, MonitorGroupCache, MonitorViewState, PID_HEIGHT, PINNED_BAND_HEIGHT,
    SortField, VirtualRow, VirtualRowKind,
};

impl MonitorViewState {
    /// 快照或检索条件变化时一起更新分组、置顶和可变高度行布局。
    pub(super) fn refresh_groups(
        &mut self,
        snap: &Snapshot,
        snapshot_gen: u64,
        pinned_apps: &[String],
        show_unattributed: bool,
    ) {
        let cache_hit = self.group_cache.as_ref().is_some_and(|c| {
            c.key.snapshot_gen == snapshot_gen
                && c.key.search == self.search
                && c.key.filter == self.filter
                && c.key.adapter_filter == self.adapter_filter
                && c.key.sort_by == self.sort_by
                && c.key.sort_desc == self.sort_desc
                && c.key.group_by_app == self.group_by_app
                && c.key.show_unattributed == show_unattributed
                && c.key.pinned_apps.as_slice() == pinned_apps
                && c.key.lang_id == Lang::current().id()
        });
        if cache_hit {
            return;
        }
        let query = self.search.trim().to_lowercase();
        let mut groups = build_groups(
            snap,
            self.group_by_app,
            show_unattributed,
            &query,
            self.filter,
            self.adapter_filter,
        );
        sort_groups_with_pins(&mut groups, pinned_apps, self.sort_by, self.sort_desc);

        let all_groups_count = if query.is_empty()
            && self.filter == FilterMode::All
            && self.adapter_filter == AdapterFilter::All
        {
            groups.len()
        } else {
            count_unfiltered_groups(snap, self.group_by_app, show_unattributed)
        };
        let pinned_visible_count = groups.partition_point(|g| g.is_pinned);
        let rows = build_rows(&groups, &self.expanded_groups, pinned_visible_count);
        if self
            .selected_exe
            .as_ref()
            .is_none_or(|exe| !groups.iter().any(|g| g.member_exes.contains(exe)))
        {
            self.selected_exe = groups.first().map(|g| g.primary_exe.clone());
        }
        self.group_cache = Some(MonitorGroupCache {
            key: MonitorCacheKey {
                snapshot_gen,
                search: self.search.clone(),
                filter: self.filter,
                adapter_filter: self.adapter_filter,
                sort_by: self.sort_by,
                sort_desc: self.sort_desc,
                group_by_app: self.group_by_app,
                show_unattributed,
                pinned_apps: pinned_apps.to_vec(),
                lang_id: Lang::current().id(),
            },
            all_groups_count,
            pinned_visible_count,
            groups,
            rows,
        });
    }
}

fn build_rows(
    groups: &[DisplayGroup],
    expanded: &HashSet<String>,
    pinned_visible_count: usize,
) -> Vec<VirtualRow> {
    let mut rows = Vec::with_capacity(groups.len() * 2);
    let mut y = 0.0;
    let mut push = |height, kind| {
        rows.push(VirtualRow { y, height, kind });
        y += height;
    };
    for (group_idx, group) in groups.iter().enumerate() {
        push(GROUP_HEIGHT, VirtualRowKind::Group(group_idx));
        if group.is_expandable() && expanded.contains(&group.group_key) {
            if group.member_exes.len() > 1 {
                for member_idx in 0..group.member_exes.len() {
                    push(
                        EXE_HEIGHT,
                        VirtualRowKind::SubExe {
                            group_idx,
                            member_idx,
                        },
                    );
                }
            } else {
                for child_idx in 0..group.child_count {
                    push(
                        PID_HEIGHT,
                        VirtualRowKind::SubPid {
                            group_idx,
                            child_idx,
                        },
                    );
                }
            }
        }
        if group_idx + 1 == pinned_visible_count && pinned_visible_count < groups.len() {
            push(PINNED_BAND_HEIGHT, VirtualRowKind::PinnedBand);
        } else {
            push(HAIRLINE_HEIGHT, VirtualRowKind::Hairline);
        }
    }
    rows
}

fn build_groups(
    snap: &Snapshot,
    group_by_app: bool,
    show_unattributed: bool,
    query: &str,
    filter: FilterMode,
    adapter_filter: AdapterFilter,
) -> Vec<DisplayGroup> {
    let hw_indices: HashSet<u32> = snap
        .adapters
        .iter()
        .filter(|a| a.is_hardware && a.kind.is_physical())
        .map(|a| a.if_idx)
        .collect();

    let filtered: Vec<&ProcessStats> = snap
        .processes
        .values()
        .filter(|ps| {
            if !show_unattributed && ps.exe_path == UNKNOWN_EXE {
                return false;
            }
            if !query.is_empty() {
                let matches_name = ps.display_title.to_lowercase().contains(query)
                    || ps.name.to_lowercase().contains(query)
                    || ps.exe_path.to_lowercase().contains(query)
                    || ps.services.iter().any(|s| s.to_lowercase().contains(query))
                    || ps.connections.iter().any(|c| {
                        c.domain
                            .as_deref()
                            .is_some_and(|d| d.to_lowercase().contains(query))
                    });
                if !matches_name {
                    return false;
                }
            }
            let pass_mode = match filter {
                FilterMode::All => true,
                FilterMode::ActiveOnly => ps.total_rate() > 0 || ps.connection_count > 0,
                FilterMode::ProxyOnly => ps.routes_used.iter().any(|r| r.is_proxy()),
                FilterMode::ControlledOnly => snap
                    .rules
                    .get(&ps.exe_path)
                    .is_some_and(|r| r.has_any_control()),
            };
            if !pass_mode {
                return false;
            }
            match adapter_filter {
                AdapterFilter::All => true,
                AdapterFilter::PhysicalOnly => {
                    ps.adapters_used.iter().any(|id| hw_indices.contains(id))
                        || hw_indices.contains(&ps.primary_adapter_idx)
                }
                AdapterFilter::ByIndex(idx) => {
                    ps.primary_adapter_idx == idx || ps.adapters_used.contains(&idx)
                }
            }
        })
        .collect();

    let format_single_sub = |ps: &ProcessStats| -> String {
        let base = if ps.name.eq_ignore_ascii_case(&ps.display_title) {
            format!("{} {}", ps.connection_count, tr!(ColConnections))
        } else {
            format!(
                "{} · {} {}",
                ps.name,
                ps.connection_count,
                tr!(ColConnections)
            )
        };
        if !ps.services.is_empty() {
            let svcs = ps
                .services
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            format!("{base} · {svcs}")
        } else {
            base
        }
    };

    if !group_by_app {
        return filtered
            .into_iter()
            .map(|ps| {
                let policy_rank = compute_policy_rank(ps, snap.rules.get(&ps.exe_path));
                let (primary_route, primary_adapter_name, primary_adapter_kind) =
                    pick_dominant_route_adapter(&[ps]);
                let title_lower = ps.display_title.to_lowercase();
                DisplayGroup {
                    group_key: ps.exe_path.clone(),
                    pin_key: ps.display_title.trim().to_lowercase(),
                    title: ps.display_title.clone(),
                    title_lower,
                    subtitle: format_single_sub(ps),
                    primary_exe: ps.exe_path.clone(),
                    primary_adapter_name,
                    primary_adapter_kind,
                    primary_route,
                    down_rate: ps.down_rate,
                    up_rate: ps.up_rate,
                    session_down: ps.session_down,
                    session_up: ps.session_up,
                    child_count: ps.children.len().max(1),
                    policy_rank,
                    expandable: ps.children.len() > 1,
                    is_pinned: false,
                    member_exes: vec![ps.exe_path.clone()],
                }
            })
            .collect();
    }

    let mut grouped: HashMap<String, Vec<&ProcessStats>> = HashMap::new();
    for ps in filtered {
        let key = ps.display_title.trim().to_lowercase();
        grouped.entry(key).or_default().push(ps);
    }

    grouped
        .into_iter()
        .map(|(group_key, mut members)| {
            members.sort_by(|a, b| {
                b.total_rate()
                    .cmp(&a.total_rate())
                    .then_with(|| b.session_total().cmp(&a.session_total()))
                    .then_with(|| a.exe_path.cmp(&b.exe_path))
            });
            let primary = members[0];
            let down_rate: u64 = members
                .iter()
                .map(|m| m.down_rate)
                .fold(0, u64::saturating_add);
            let up_rate: u64 = members
                .iter()
                .map(|m| m.up_rate)
                .fold(0, u64::saturating_add);
            let session_down: u64 = members
                .iter()
                .map(|m| m.session_down)
                .fold(0, u64::saturating_add);
            let session_up: u64 = members
                .iter()
                .map(|m| m.session_up)
                .fold(0, u64::saturating_add);
            let connection_count: usize = members.iter().map(|m| m.connection_count).sum();

            let child_count = if members.len() > 1 {
                members.len()
            } else {
                primary.children.len().max(1)
            };
            let expandable = members.len() > 1 || primary.children.len() > 1;
            let subtitle = if members.len() > 1 {
                format!(
                    "{} · {} {}",
                    trf!(SubAppsSummary, count = members.len()),
                    connection_count,
                    tr!(ColConnections)
                )
            } else {
                format_single_sub(primary)
            };

            let policy_rank = members
                .iter()
                .map(|m| compute_policy_rank(m, snap.rules.get(&m.exe_path)))
                .max()
                .unwrap_or(0);
            let (primary_route, primary_adapter_name, primary_adapter_kind) =
                pick_dominant_route_adapter(&members);
            let title_lower = primary.display_title.to_lowercase();
            let member_exes = members.iter().map(|m| m.exe_path.clone()).collect();

            DisplayGroup {
                pin_key: group_key.clone(),
                group_key,
                title: primary.display_title.clone(),
                title_lower,
                subtitle,
                primary_exe: primary.exe_path.clone(),
                primary_adapter_name,
                primary_adapter_kind,
                primary_route,
                member_exes,
                down_rate,
                up_rate,
                session_down,
                session_up,
                child_count,
                policy_rank,
                expandable,
                is_pinned: false,
            }
        })
        .collect()
}

fn sort_groups_with_pins(
    groups: &mut [DisplayGroup],
    pinned_apps: &[String],
    sort_by: SortField,
    sort_desc: bool,
) {
    let pin_order: HashMap<&str, usize> = pinned_apps
        .iter()
        .enumerate()
        .map(|(idx, k)| (k.as_str(), idx))
        .collect();
    for group in groups.iter_mut() {
        group.is_pinned = pin_order.contains_key(group.pin_key.as_str());
    }
    groups.sort_by(|a, b| {
        let pa = pin_order.get(a.pin_key.as_str()).copied();
        let pb = pin_order.get(b.pin_key.as_str()).copied();
        match (pa, pb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib).then_with(|| a.primary_exe.cmp(&b.primary_exe)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => {
                let ord = match sort_by {
                    SortField::Route => route_sort_rank(a.primary_route)
                        .cmp(&route_sort_rank(b.primary_route))
                        .then_with(|| a.primary_adapter_name.cmp(&b.primary_adapter_name))
                        .then_with(|| b.total_rate().cmp(&a.total_rate())),
                    SortField::DownRate => a
                        .down_rate
                        .cmp(&b.down_rate)
                        .then_with(|| a.up_rate.cmp(&b.up_rate))
                        .then_with(|| a.session_total().cmp(&b.session_total())),
                    SortField::UpRate => a
                        .up_rate
                        .cmp(&b.up_rate)
                        .then_with(|| a.down_rate.cmp(&b.down_rate))
                        .then_with(|| a.session_up.cmp(&b.session_up)),
                    SortField::SessionTotal => a.session_total().cmp(&b.session_total()),
                    SortField::Policy => a
                        .policy_rank
                        .cmp(&b.policy_rank)
                        .then_with(|| a.total_rate().cmp(&b.total_rate())),
                    SortField::Name => a.title_lower.cmp(&b.title_lower),
                };
                let directed = if sort_desc { ord.reverse() } else { ord };
                directed
                    .then_with(|| a.title_lower.cmp(&b.title_lower))
                    .then_with(|| a.primary_exe.cmp(&b.primary_exe))
            }
        }
    });
}

fn compute_policy_rank(ps: &ProcessStats, rule: Option<&AppRule>) -> u8 {
    if let Some(q) = &ps.quota_status
        && q.exceeded
    {
        return match q.action {
            QuotaAction::Block => 4,
            _ => 3,
        };
    }
    match rule {
        Some(r) if r.enabled && r.blocked => 4,
        Some(r) if r.enabled && r.has_any_control() => 2,
        Some(r) if r.has_any_control() => 1,
        _ => 0,
    }
}

fn count_unfiltered_groups(snap: &Snapshot, group_by_app: bool, show_unattributed: bool) -> usize {
    let iter = snap
        .processes
        .values()
        .filter(|ps| show_unattributed || ps.exe_path != UNKNOWN_EXE);
    if !group_by_app {
        return iter.count();
    }
    let unique: HashSet<String> = iter
        .map(|ps| ps.display_title.trim().to_lowercase())
        .collect();
    unique.len()
}

fn route_sort_rank(route: Option<TrafficRoute>) -> u8 {
    match route {
        Some(TrafficRoute::LocalProxy) => 0,
        Some(TrafficRoute::TunProxy) => 1,
        Some(TrafficRoute::Direct) => 2,
        Some(TrafficRoute::Lan) => 3,
        Some(TrafficRoute::Multicast) => 4,
        Some(TrafficRoute::Loopback) => 5,
        None => 6,
    }
}

/// 从同组进程中选出流量权重最高的**同一条主连接**的 `(route, adapter_name, adapter_kind)`，
/// 杜绝把连接 A 的 `TUN` 路由与连接 B 的 `WLAN` 网卡错配成 `TUN · WLAN` 的矛盾展示。
pub(super) fn pick_dominant_route_adapter(
    members: &[&ProcessStats],
) -> (Option<TrafficRoute>, String, AdapterKind) {
    let best_conn = members
        .iter()
        .flat_map(|m| m.connections.iter())
        .filter(|c| c.route != TrafficRoute::Loopback)
        .max_by_key(|c| {
            let rate = c.down_rate.saturating_add(c.up_rate);
            let total = c.down_total.saturating_add(c.up_total);
            // 相同流量时优先使用最近活跃的非多播连接，按网卡索引稳定打破平局。
            let non_mcast = if c.route == TrafficRoute::Multicast {
                0u64
            } else {
                1
            };
            (
                rate,
                total,
                non_mcast,
                c.last_active_ts,
                std::cmp::Reverse(c.if_idx),
            )
        });

    if let Some(cn) = best_conn {
        let nic = if cn.route == TrafficRoute::LocalProxy {
            // 本地代理连接优先显示对端代理内核名（如 verge-mihomo），无则留空，不误标物理网卡
            cn.proxy_peer
                .as_deref()
                .map(|s| s.strip_suffix(".exe").unwrap_or(s).to_string())
                .unwrap_or_default()
        } else {
            cn.adapter_name.clone()
        };
        return (Some(cn.route), nic, cn.adapter_kind);
    }

    let fallback = members.first().copied();
    match fallback {
        Some(m) => (
            m.routes_used.first().copied(),
            m.primary_adapter_name.clone(),
            m.primary_adapter_kind,
        ),
        None => (None, String::new(), AdapterKind::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ConnectionInfo, TcpConnState};

    #[test]
    fn pinned_items_stay_locked_in_pin_order_above_live_sorted_rows() {
        let p_high = ProcessStats {
            exe_path: "c:\\high.exe".into(),
            display_title: "HighSpeed".into(),
            down_rate: 9_000_000,
            ..Default::default()
        };
        let p_pin1 = ProcessStats {
            exe_path: "c:\\a.exe".into(),
            display_title: "AppA".into(),
            down_rate: 0,
            ..Default::default()
        };
        let p_pin2 = ProcessStats {
            exe_path: "c:\\b.exe".into(),
            display_title: "AppB".into(),
            down_rate: 500_000,
            ..Default::default()
        };
        let mut snap = Snapshot::default();
        snap.processes.insert(p_high.exe_path.clone(), p_high);
        snap.processes.insert(p_pin1.exe_path.clone(), p_pin1);
        snap.processes.insert(p_pin2.exe_path.clone(), p_pin2);

        let mut groups = build_groups(&snap, true, true, "", FilterMode::All, AdapterFilter::All);
        let pins = vec!["appa".to_string(), "appb".to_string()];
        sort_groups_with_pins(&mut groups, &pins, SortField::DownRate, true);

        let titles: Vec<&str> = groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["AppA", "AppB", "HighSpeed"]);
    }

    #[test]
    fn pick_dominant_route_adapter_never_mixes_route_and_adapter_across_connections() {
        let mut ps = ProcessStats {
            exe_path: "c:\\app.exe".into(),
            display_title: "App".into(),
            primary_adapter_name: "WLAN".into(),
            primary_adapter_kind: AdapterKind::Wifi,
            routes_used: vec![TrafficRoute::TunProxy, TrafficRoute::Direct],
            ..Default::default()
        };
        ps.connections.push(ConnectionInfo {
            protocol: 6,
            local: "198.18.0.1:50000".parse().unwrap(),
            remote: Some("1.1.1.1:443".parse().unwrap()),
            pid: 100,
            if_idx: 22,
            adapter_name: "Meta".into(),
            adapter_kind: AdapterKind::TunVpn,
            route: TrafficRoute::TunProxy,
            domain: None,
            proxy_peer: None,
            tcp_state: TcpConnState::Established,
            service_name: None,
            rtt_ms: None,
            min_rtt_ms: None,
            retrans_pkts: 0,
            retrans_pct: None,
            down_rate: 1200,
            up_rate: 0,
            down_total: 4096,
            up_total: 0,
            last_active_ts: 1,
        });
        ps.connections.push(ConnectionInfo {
            protocol: 17,
            local: "192.168.1.5:5353".parse().unwrap(),
            remote: Some("224.0.0.251:5353".parse().unwrap()),
            pid: 100,
            if_idx: 5,
            adapter_name: "WLAN".into(),
            adapter_kind: AdapterKind::Wifi,
            route: TrafficRoute::Multicast,
            domain: None,
            proxy_peer: None,
            tcp_state: TcpConnState::Unknown,
            service_name: None,
            rtt_ms: None,
            min_rtt_ms: None,
            retrans_pkts: 0,
            retrans_pct: None,
            down_rate: 100,
            up_rate: 0,
            down_total: 512,
            up_total: 0,
            last_active_ts: 1,
        });

        let (route, nic, kind) = pick_dominant_route_adapter(&[&ps]);
        assert_eq!(route, Some(TrafficRoute::TunProxy));
        assert_eq!(nic, "Meta");
        assert_eq!(kind, AdapterKind::TunVpn);
    }
}
