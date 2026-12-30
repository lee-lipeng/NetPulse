//! 归属切换、流量结算、代理去重与高连接数回归测试。
use super::*;
use crate::backend::sockets::SocketSnapshot;
use std::net::{IpAddr, Ipv4Addr};

fn sa(ip: [u8; 4], port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port)
}

#[test]
fn socket_refresh_and_port_reuse_preserve_only_the_right_owner() {
    let mut table = FlowTable::new();
    let local = sa([192, 0, 2, 1], 40_000);
    let remote = sa([192, 0, 2, 2], 443);
    let key = FlowKey::new(IPPROTO_TCP, local, remote);
    table.remember_pid(10, Some("old.exe".into()));
    table.remember_pid(11, Some("new.exe".into()));
    table.insert_flow(IPPROTO_TCP, local, remote, 10);
    let entry = table.flows.get_mut(&key).unwrap();
    entry.domain = Some("old.example".into());
    entry.last_active_ts = 11;
    entry.down_total = 100;
    table.insert_flow_inner(
        IPPROTO_TCP,
        local,
        remote,
        10,
        TcpConnState::Established,
        None,
        false,
    );
    assert_eq!(table.flows[&key].last_active_ts, 11);
    table.insert_flow_inner(
        IPPROTO_TCP,
        local,
        remote,
        0,
        TcpConnState::TimeWait,
        None,
        false,
    );
    assert_eq!(table.flows[&key].pid, 10);
    table.insert_flow(IPPROTO_TCP, local, remote, 11);
    table.remove_owned_flow(IPPROTO_TCP, local, remote, 10);
    table.record_packet(
        Some("old.exe"),
        10,
        Some((IPPROTO_TCP, local, remote)),
        1,
        500,
        0,
        None,
        None,
    );
    let snapshot = table.snapshot(&HashMap::new());
    assert_eq!(snapshot.processes["old.exe"].session_down, 500);
    assert_eq!(snapshot.processes["new.exe"].session_down, 0);
    let new = &table.flows[&key];
    assert_eq!(new.pid, 11);
    assert_eq!(new.down_total, 0);
    assert!(new.domain.is_none());
    table.remove_owned_flow(IPPROTO_TCP, local, remote, 11);
    assert!(!table.flows.contains_key(&key));
}

#[test]
fn complete_scan_reclaims_exited_pids_but_not_application_totals() {
    let mut table = FlowTable::new();
    for pid in 1..=1000 {
        table.remember_pid(pid, Some("test.exe".into()));
        table.record_packet(Some("test.exe"), pid, None, 1, 3, 5, None, None);
    }
    table.snapshot(&HashMap::new());
    let mut snap = SocketSnapshot::default();
    table.apply_socket_snapshot(snap);
    assert_eq!(table.counters["test.exe"].pid_counters.len(), 1000);
    snap = SocketSnapshot {
        complete: true,
        ..Default::default()
    };
    table.apply_socket_snapshot(snap);
    let view = table.build_ui_view(&HashMap::new());
    let app = &view.processes["test.exe"];
    assert_eq!(app.pid, 0);
    assert!(app.children.is_empty());
    assert_eq!(app.session_total(), 8000);
}

#[test]
fn checkpoint_does_not_double_count_or_distort_rates_after_a_delayed_tick() {
    let mut ft = FlowTable::new();
    let local = sa([192, 0, 2, 1], 12345);
    let remote = sa([192, 0, 2, 2], 443);
    let tuple = Some((IPPROTO_TCP, local, remote));
    ft.record_packet(Some("app"), 1, tuple, 1, 1000, 0, None, None);
    assert_eq!(ft.take_history_deltas()[0].2, 1000);
    assert!(ft.take_history_deltas().is_empty());
    ft.record_packet(Some("app"), 1, tuple, 1, 500, 0, None, None);
    let out = ft.sample(&HashMap::new(), true, Duration::from_secs(3));
    let app = &out.processes["app"];
    assert_eq!(out.deltas[0].2, 500);
    assert_eq!(out.total_down_rate, 500);
    assert_eq!(app.down_rate, 500);
    assert_eq!(app.connections[0].down_rate, 500);
    assert_eq!(app.children[0].down_rate, 500);
    assert_eq!(out.session_total_down, 1500);
    assert_eq!(out.session_totals["app"], 1500);
    ft.record_packet(Some("app"), 1, tuple, 1, 0, 55, None, None);
    assert_eq!(ft.reset_session()[0].3, 55);
    let after = ft.snapshot(&HashMap::new());
    assert_eq!(after.session_totals["app"], 0);
    assert!(after.deltas.is_empty());
    assert_eq!(after.processes["app"].connections[0].up_total, 0);
}

#[test]
fn busy_flow_table_preserves_bytes_across_visibility_changes() {
    const CONNECTIONS: u16 = 2048;
    const ROUNDS: u64 = 32;
    const PACKET_BYTES: u64 = 1400;
    let mut table = FlowTable::new();
    let exe = r"c:\test\traffic.exe";
    table.pid_cache.insert(42, Some(exe.into()));
    let remote = sa([192, 0, 2, 1], 443);
    let endpoints: Vec<_> = (0..CONNECTIONS)
        .map(|index| sa([192, 0, 2, 2], 10_000 + index))
        .collect();
    for &local in &endpoints {
        table.insert_flow(IPPROTO_TCP, local, remote, 42);
    }
    let start = std::time::Instant::now();
    for _ in 0..ROUNDS {
        for &local in &endpoints {
            let (pid, path) = table.lookup_owner(IPPROTO_TCP, local, remote).unwrap();
            table.record_packet(
                Some(&path),
                pid,
                Some((IPPROTO_TCP, local, remote)),
                1,
                PACKET_BYTES,
                0,
                None,
                None,
            );
        }
    }
    let packet_time = start.elapsed();
    let snapshot_start = std::time::Instant::now();
    let hidden = table.snapshot_with_detail(&HashMap::new(), false);
    let expected = u64::from(CONNECTIONS) * ROUNDS * PACKET_BYTES;
    assert_eq!(hidden.session_total_down, expected);
    assert_eq!(hidden.deltas[0].2, expected);
    for _ in 0..8 {
        let view = table.build_ui_view(&HashMap::new());
        let app = &view.processes[exe];
        assert_eq!(app.session_down, expected);
        assert_eq!(app.connections.len(), MAX_CONNS_PER_APP);
        assert_eq!(app.connection_count, usize::from(CONNECTIONS));
        assert_eq!(app.children[0].connection_count, usize::from(CONNECTIONS));
        assert_eq!(app.direct_rate, expected);
        assert!(view.deltas.is_empty());
    }
    eprintln!(
        "packet_time={packet_time:?}, snapshot_time={:?}",
        snapshot_start.elapsed()
    );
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
            last_active_ts: Utc::now().timestamp(),
            ephemeral: false,
        },
    );
    ft.port_owners
        .insert((17, false, 54321), (42, "c:\\demo\\browser.exe".into()));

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
    ft.listeners
        .insert((6, 7890), (999, "c:\\proxy\\mihomo.exe".into()));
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
    use crate::backend::adapters::AdapterRecord;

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
    assert!(
        hidden.processes.is_empty(),
        "hidden snapshot should skip UI process tree"
    );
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

#[test]
fn incomplete_pid_identity_is_retried_until_the_path_is_known() {
    let mut table = FlowTable::new();
    table.remember_pid(10, Some("pid:10".to_owned()));
    table.pid_cmdlines.insert(10, None);
    assert!(!table.known_pid_paths().contains_key(&10));
    table.apply_socket_snapshot(SocketSnapshot {
        resolved: vec![(10, Some("example.exe".to_owned()))],
        ..Default::default()
    });
    assert_eq!(table.known_pid_paths()[&10].as_deref(), Some("example.exe"));
}
