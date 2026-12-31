//! WinDivert 网络层抓包引擎、只读回环代理旁路、队列放行与 TCP RST 断连注入。
//!
//! 关键工程约束：
//! - 主管控句柄过滤 `!loopback`，绝不重注入回环包，避免破坏系统代理 / 安全软件 WFP 重定向。
//! - 另开独立只读 `WINDIVERT_FLAG_SNIFF` 句柄旁路嗅探 `loopback`，只读不拦截、不重注入，
//!   用于精准归因本地 HTTP/SOCKS5 代理流量与真实域名。
//! - 捕获与重注入共享同一 `WinDivert<NetworkLayer>` 句柄，仅构造新包时重算校验和。
//! - 严守单锁纪律：任何线程同一时刻最多持有一把锁，杜绝死锁。

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use chrono::Utc;
use windivert::address::WinDivertAddress;
use windivert::prelude::*;
use windivert_sys::ChecksumFlags;

use super::Shared;
use super::flows::{FlowKey, TcpPacketMeta, TcpResetContext};
use super::inspect::{DNS_PORT, extract_dns_answers, inspect_tcp_payload};
use super::packet::parse_ip_packet_detail;
use super::shaping::Captured;
use super::sockets::{IPPROTO_TCP, IPPROTO_UDP};

const RECV_BUFFER_LEN: usize = windivert_sys::WINDIVERT_MTU_MAX as usize;
const NETWORK_FILTER: &str = "!loopback";
const LOOPBACK_FILTER: &str = "loopback";
const LOOPBACK_PRIORITY: i16 = -10;

// 限制连续读取失败的重试次数。主接收线程离开后释放拦截句柄，防止无人接收。
#[derive(Default)]
pub(super) struct ReceiveRetries(u32);

impl ReceiveRetries {
    pub(super) fn reset(&mut self) {
        self.0 = 0;
    }

    pub(super) fn retry(&mut self, err: &WinDivertError) -> bool {
        const MAX_FAILURES: u32 = 4;
        if matches!(err, WinDivertError::Recv(WinDivertRecvError::NoData)) {
            return false;
        }
        self.0 += 1;
        if self.0 >= MAX_FAILURES {
            tracing::error!("驱动连续接收失败，停止接收: {err}");
            return false;
        }
        tracing::debug!("驱动接收重试: {err}");
        std::thread::sleep(Duration::from_millis(1 << self.0));
        true
    }
}

/// 供 engine、drainer 与连接强制断连共享的 WinDivert 网络层句柄。
pub struct EngineHandle(pub WinDivert<NetworkLayer>);
// WinDivert 的收发 API 支持多线程共用句柄，只有最后一个 Arc 释放时才能关闭。
impl Drop for EngineHandle {
    fn drop(&mut self) {
        if let Err(error) = self.0.close(CloseAction::Nothing) {
            tracing::warn!("关闭网络句柄失败: {error}");
        }
    }
}

pub fn open_network_handle() -> Result<EngineHandle, WinDivertError> {
    Ok(EngineHandle(WinDivert::network(
        NETWORK_FILTER,
        0,
        WinDivertFlags::new(),
    )?))
}

/// 主抓包与整形线程（`!loopback`）。
pub fn run_engine(shared: Arc<Shared>, handle: Arc<EngineHandle>) {
    let divert = &handle.0;
    tracing::info!("network engine thread started");
    let mut buf = vec![0u8; RECV_BUFFER_LEN];

    let mut retries = ReceiveRetries::default();
    while shared.running.load(Ordering::Acquire) {
        let packet = match divert.recv(Some(&mut buf)) {
            Ok(p) => {
                retries.reset();
                p
            }
            Err(err) if retries.retry(&err) => continue,
            Err(_) => break,
        };

        // WinDivert 官方保证：未修改的 WinDivertRecv 数据包可直接原样重注入，
        // 无需每包 into_owned() 堆拷贝与软件校验和重算；仅在限速排队时按需克隆。
        if !shared.running.load(Ordering::Acquire) || shared.paused.load(Ordering::Acquire) {
            let _ = divert.send(&packet);
            continue;
        }

        handle_packet(divert, &shared, packet);
    }

    tracing::info!("network engine thread exiting");
}

/// 只读旁路回环嗅探线程（`loopback` + `SNIFF`）：只读不拦截、不重注入，安全追踪本地代理流量。
pub fn run_loopback_sniffer(shared: Arc<Shared>) {
    let mut divert = match WinDivert::network(
        LOOPBACK_FILTER,
        LOOPBACK_PRIORITY,
        WinDivertFlags::new().set_sniff(),
    ) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("loopback sniffer unavailable: {e}");
            return;
        }
    };
    tracing::info!("loopback read-only sniffer started");
    let mut buf = vec![0u8; RECV_BUFFER_LEN];

    let mut retries = ReceiveRetries::default();
    while shared.running.load(Ordering::Acquire) {
        let packet = match divert.recv(Some(&mut buf)) {
            Ok(p) => {
                retries.reset();
                p
            }
            Err(err) if retries.retry(&err) => continue,
            Err(_) => break,
        };

        if !shared.running.load(Ordering::Acquire) || shared.paused.load(Ordering::Acquire) {
            continue;
        }

        let len = packet.data.len() as u64;
        let Some(parsed) = parse_ip_packet_detail(&packet.data) else {
            continue;
        };

        // 顺带旁路提取本机 DNS 代理（如 Clash 127.0.0.1:53）返回的域名映射（含 Fake-IP）
        if parsed.proto == IPPROTO_UDP
            && parsed.src.port() == DNS_PORT
            && !parsed.payload.is_empty()
        {
            let answers = extract_dns_answers(parsed.payload);
            if !answers.is_empty() {
                let now_ts = Utc::now().timestamp();
                let mut domains = shared.domains.lock().unwrap();
                domains.insert_answers(answers, now_ts);
            }
        }

        let inspect = if parsed.proto == IPPROTO_TCP && !parsed.payload.is_empty() {
            let need = shared.flows.lock().unwrap().should_inspect_flow(
                parsed.proto,
                parsed.src,
                parsed.dst,
            );
            if need {
                Some(inspect_tcp_payload(parsed.payload).unwrap_or_default())
            } else {
                None
            }
        } else {
            None
        };

        shared.flows.lock().unwrap().record_loopback_packet(
            parsed.proto,
            parsed.src,
            parsed.dst,
            len,
            inspect,
        );
    }

    let _ = divert.close(CloseAction::Nothing);
    tracing::info!("loopback read-only sniffer exiting");
}

fn handle_packet<'a>(
    divert: &WinDivert<NetworkLayer>,
    shared: &Shared,
    packet: WinDivertPacket<'a, NetworkLayer>,
) {
    let outbound = packet.address.outbound();
    let qpc_ts = packet.address.event_timestamp();
    let (flow_tuple, tcp_meta, dns_answers, maybe_payload_inspect) =
        if let Some(p) = parse_ip_packet_detail(&packet.data) {
            let (local, remote) = if outbound {
                (p.src, p.dst)
            } else {
                (p.dst, p.src)
            };
            let tcp_meta = p.tcp_flags.map(|flags| TcpPacketMeta {
                flags,
                seq: p.tcp_seq,
                ack: p.tcp_ack,
                timestamp_qpc: qpc_ts,
            });
            let dns = if !outbound
                && p.proto == IPPROTO_UDP
                && p.src.port() == DNS_PORT
                && !p.payload.is_empty()
            {
                extract_dns_answers(p.payload)
            } else {
                Vec::new()
            };
            let payload_slice = if outbound && p.proto == IPPROTO_TCP && !p.payload.is_empty() {
                Some((p.proto, local, remote, p.payload))
            } else {
                None
            };
            (Some((p.proto, local, remote)), tcp_meta, dns, payload_slice)
        } else {
            (None, None, Vec::new(), None)
        };

    if is_disconnected(shared, flow_tuple) {
        return;
    }

    if !dns_answers.is_empty() {
        let now_ts = Utc::now().timestamp();
        let mut domains = shared.domains.lock().unwrap();
        domains.insert_answers(dns_answers, now_ts);
    }

    let (owner, need_inspect) = if let Some((proto, local, remote)) = flow_tuple {
        let flows = shared.flows.lock().unwrap();
        let opening = outbound && tcp_meta.is_some_and(TcpPacketMeta::initial_syn);
        let owner = flows.packet_owner(FlowKey::new(proto, local, remote), opening);
        let need =
            maybe_payload_inspect.is_some() && flows.should_inspect_flow(proto, local, remote);
        (owner, need)
    } else {
        (None, false)
    };

    let inspect = if need_inspect {
        maybe_payload_inspect
            .map(|(_, _, _, payload)| inspect_tcp_payload(payload).unwrap_or_default())
    } else {
        None
    };

    let (pid, exe_opt) = match owner {
        Some((pid, exe)) => (pid, Some(exe)),
        None => (0, None),
    };

    let captured = Captured {
        packet,
        exe: exe_opt,
        pid,
        flow_tuple,
        tcp_meta,
        inspect,
    };
    let captured = if shared.has_active_controls.load(Ordering::Acquire) {
        let (send, wake) = shared
            .shaper
            .lock()
            .unwrap()
            .schedule(captured, Instant::now());
        if wake {
            shared.notify_drainer();
        }
        let Some(send) = send else { return };
        send
    } else {
        captured
    };
    send_and_record(shared, captured, |packet| divert.send(packet).ok());
}

fn is_disconnected(shared: &Shared, tuple: Option<(u8, SocketAddr, SocketAddr)>) -> bool {
    if !shared.has_killed_flows.load(Ordering::Acquire) {
        return false;
    }
    let Some((protocol, local, remote)) = tuple else {
        return false;
    };
    let now = Instant::now();
    let mut killed = shared.killed_flows.lock().unwrap();
    killed.retain(|_, expires| *expires > now);
    shared
        .has_killed_flows
        .store(!killed.is_empty(), Ordering::Release);
    killed.contains_key(&FlowKey::new(protocol, local, remote))
}

/// 直通与排队共用同一条计量路径，失败和短写均不能算作已通过的流量。
fn send_and_record(
    shared: &Shared,
    captured: Captured<'_>,
    send: impl FnOnce(&WinDivertPacket<NetworkLayer>) -> Option<u32>,
) {
    let len = captured.packet.data.len() as u64;
    if send(&captured.packet).map(u64::from) != Some(len) {
        return;
    }
    let address = &captured.packet.address;
    let (down, up) = if address.outbound() {
        (0, len)
    } else {
        (len, 0)
    };
    shared.flows.lock().unwrap().record_packet(
        captured.exe.as_deref(),
        captured.pid,
        captured.flow_tuple,
        address.interface_index(),
        down,
        up,
        captured.tcp_meta,
        captured.inspect,
    );
}

/// 只在有新队首、规则变化或令牌补足时唤醒。每批发送后重新检查排队期间的变化。
pub fn run_drainer(shared: Arc<Shared>, receiver: Weak<EngineHandle>) {
    let mut ready = Vec::new();
    while shared.running.load(Ordering::Acquire) && receiver.strong_count() != 0 {
        let paused = shared.paused.load(Ordering::Acquire);
        let wait = {
            let mut shaper = shared.shaper.lock().unwrap();
            let wait = shaper.drain(Instant::now(), paused, &mut ready);
            shared
                .has_active_controls
                .store(shaper.active(), Ordering::Release);
            wait
        };
        if ready.is_empty() {
            shared.wait_drainer(wait);
            continue;
        }
        let Some(handle) = receiver.upgrade() else {
            break;
        };
        for captured in ready.drain(..) {
            if paused {
                let _ = handle.0.send(&captured.packet);
            } else if !is_disconnected(&shared, captured.flow_tuple) {
                send_and_record(&shared, captured, |packet| handle.0.send(packet).ok());
            }
        }
    }
}

/// 构造并双向注入 TCP RST 包以立即终止指定 IPv4/IPv6 连接（同时通知本地内核与远端对等方）。
pub fn inject_tcp_rst(
    handle: &EngineHandle,
    local: SocketAddr,
    remote: SocketAddr,
    ctx: TcpResetContext,
) {
    // 1. 发给远端（Outbound: local -> remote）
    if ctx.out_seq != 0 || ctx.in_ack != 0 {
        let seq = if ctx.in_ack != 0 {
            ctx.in_ack
        } else {
            ctx.out_seq
        };
        if let Some(raw) = build_tcp_rst_bytes(local, remote, seq) {
            send_crafted_rst(&handle.0, raw, true, ctx.if_idx);
        }
    }
    // 2. 发给本机协议栈（Inbound: remote -> local）
    if ctx.in_seq != 0 || ctx.out_ack != 0 {
        let seq = if ctx.out_ack != 0 {
            ctx.out_ack
        } else {
            ctx.in_seq
        };
        if let Some(raw) = build_tcp_rst_bytes(remote, local, seq) {
            send_crafted_rst(&handle.0, raw, false, ctx.if_idx);
        }
    }
}

fn send_crafted_rst(divert: &WinDivert<NetworkLayer>, raw: Vec<u8>, outbound: bool, if_idx: u32) {
    let mut addr = unsafe { WinDivertAddress::<NetworkLayer>::new() };
    addr.set_outbound(outbound);
    if if_idx != 0 {
        addr.set_interface_index(if_idx);
    }
    let mut pkt = WinDivertPacket::<NetworkLayer> {
        address: addr,
        data: std::borrow::Cow::Owned(raw),
    };
    let _ = pkt.recalculate_checksums(ChecksumFlags::new());
    let _ = divert.send(&pkt);
}

fn build_tcp_rst_bytes(src: SocketAddr, dst: SocketAddr, seq: u32) -> Option<Vec<u8>> {
    match (src.ip(), dst.ip()) {
        (IpAddr::V4(s4), IpAddr::V4(d4)) => {
            let mut pkt = vec![0u8; 40];
            // IPv4 header (20 bytes)
            pkt[0] = 0x45;
            pkt[2..4].copy_from_slice(&40u16.to_be_bytes());
            pkt[8] = 64; // TTL
            pkt[9] = IPPROTO_TCP;
            pkt[12..16].copy_from_slice(&s4.octets());
            pkt[16..20].copy_from_slice(&d4.octets());
            // TCP header (20 bytes)
            pkt[20..22].copy_from_slice(&src.port().to_be_bytes());
            pkt[22..24].copy_from_slice(&dst.port().to_be_bytes());
            pkt[24..28].copy_from_slice(&seq.to_be_bytes());
            pkt[32] = 0x50; // data offset = 5 (20 bytes)
            pkt[33] = 0x04; // RST
            Some(pkt)
        }
        (IpAddr::V6(s6), IpAddr::V6(d6)) => {
            let mut pkt = vec![0u8; 60];
            // IPv6 header (40 bytes)
            pkt[0] = 0x60;
            pkt[4..6].copy_from_slice(&20u16.to_be_bytes()); // payload len
            pkt[6] = IPPROTO_TCP;
            pkt[7] = 64; // hop limit
            pkt[8..24].copy_from_slice(&s6.octets());
            pkt[24..40].copy_from_slice(&d6.octets());
            // TCP header (20 bytes)
            pkt[40..42].copy_from_slice(&src.port().to_be_bytes());
            pkt[42..44].copy_from_slice(&dst.port().to_be_bytes());
            pkt[44..48].copy_from_slice(&seq.to_be_bytes());
            pkt[52] = 0x50;
            pkt[53] = 0x04; // RST
            Some(pkt)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_retry_stops_on_shutdown_and_repeated_errors() {
        let mut retries = ReceiveRetries::default();
        assert!(!retries.retry(&WinDivertError::Recv(WinDivertRecvError::NoData)));
        let err = WinDivertError::Recv(WinDivertRecvError::InsufficientBuffer);
        assert!(retries.retry(&err));
        retries.reset();
        assert!((0..8).any(|_| !retries.retry(&err)));
    }

    #[test]
    fn only_complete_sends_reach_the_ledger() {
        let shared = Shared::new();
        for result in [None, Some(1), Some(48)] {
            let captured = Captured {
                // 仅模拟底层返回值，测试不打开驱动也不发包。
                packet: unsafe { WinDivertPacket::<NetworkLayer>::new(vec![0; 48]) },
                exe: Some("app".into()),
                pid: 1,
                flow_tuple: None,
                tcp_meta: None,
                inspect: None,
            };
            send_and_record(&shared, captured, |_| result);
        }
        let out = shared.flows.lock().unwrap().snapshot(&Default::default());
        assert_eq!(out.session_total_down, 48);
        assert_eq!(out.deltas[0].2, 48);
    }

    #[test]
    fn parses_ipv4_tcp_header_and_payload() {
        let mut pkt = vec![0u8; 44];
        pkt[0] = 0x45; // IPv4, IHL=20
        pkt[2..4].copy_from_slice(&44u16.to_be_bytes());
        pkt[9] = 6; // TCP
        pkt[12..16].copy_from_slice(&[192, 168, 1, 2]);
        pkt[16..20].copy_from_slice(&[1, 1, 1, 1]);
        pkt[20..22].copy_from_slice(&50000u16.to_be_bytes());
        pkt[22..24].copy_from_slice(&443u16.to_be_bytes());
        pkt[32] = 0x50; // TCP header 20 bytes
        pkt[33] = 0x18; // PSH+ACK
        pkt[40..44].copy_from_slice(b"TEST");

        let p = parse_ip_packet_detail(&pkt).unwrap();
        assert_eq!(p.proto, 6);
        assert_eq!(p.src.port(), 50000);
        assert_eq!(p.dst.port(), 443);
        assert_eq!(p.tcp_flags, Some(0x18));
        assert_eq!(p.payload, b"TEST");
    }

    #[test]
    fn builds_valid_ipv4_and_ipv6_rst_packets() {
        let v4 = build_tcp_rst_bytes(
            "192.168.1.2:50000".parse().unwrap(),
            "1.1.1.1:443".parse().unwrap(),
            12345,
        )
        .unwrap();
        assert_eq!(v4.len(), 40);
        assert_eq!(v4[33], 0x04);

        let v6 = build_tcp_rst_bytes(
            "[2001:db8::1]:50000".parse().unwrap(),
            "[2001:db8::2]:443".parse().unwrap(),
            67890,
        )
        .unwrap();
        assert_eq!(v6.len(), 60);
        assert_eq!(v6[53], 0x04);
    }
}
