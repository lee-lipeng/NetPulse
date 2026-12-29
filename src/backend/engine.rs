//! WinDivert 网络层抓包引擎、只读回环代理旁路、令牌桶整形、Drainer 放行与 TCP RST 断连注入。
//!
//! 关键工程约束：
//! - 主管控句柄过滤 `!loopback`，绝不重注入回环包，避免破坏系统代理 / 安全软件 WFP 重定向。
//! - 另开独立只读 `WINDIVERT_FLAG_SNIFF` 句柄旁路嗅探 `loopback`，只读不拦截、不重注入，
//!   用于精准归因本地 HTTP/SOCKS5 代理流量与真实域名。
//! - 捕获与重注入共享同一 `WinDivert<NetworkLayer>` 句柄，重注入前重算校验和。
//! - 严守单锁纪律：任何线程同一时刻最多持有一把锁，杜绝死锁。

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::Local;
use windivert::address::WinDivertAddress;
use windivert::prelude::*;
use windivert_sys::ChecksumFlags;

use super::Shared;
use super::flows::{FlowKey, TcpPacketMeta, TcpResetContext};
use super::inspect::{PacketInspect, extract_dns_answers, inspect_tcp_payload};
use super::sockets::{IPPROTO_TCP, IPPROTO_UDP, is_controllable};

const RECV_BUFFER_LEN: usize = 65_535;
const DRAIN_INTERVAL: Duration = Duration::from_millis(5);
const MAX_QUEUE_PKTS: usize = 256;
const MAX_QUEUE_BYTES: usize = 1024 * 1024;
const NETWORK_FILTER: &str = "!loopback";
const LOOPBACK_FILTER: &str = "loopback";

/// 供 engine、drainer 与连接强制断连共享的 WinDivert 网络层句柄。
pub struct EngineHandle(pub WinDivert<NetworkLayer>);
unsafe impl Send for EngineHandle {}
unsafe impl Sync for EngineHandle {}

pub fn open_network_handle() -> Result<EngineHandle, WinDivertError> {
    Ok(EngineHandle(WinDivert::network(
        NETWORK_FILTER,
        0,
        WinDivertFlags::new(),
    )?))
}

/// 流量方向。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Dir {
    Down,
    Up,
}

pub type BucketKey = (String, Dir);

/// 排队等待放行的捕获数据包及其归属元数据。
pub struct QueuedPacket {
    pub packet: WinDivertPacket<'static, NetworkLayer>,
    pub pid: u32,
    pub if_idx: u32,
    pub flow_tuple: Option<(u8, SocketAddr, SocketAddr)>,
    pub tcp_meta: Option<TcpPacketMeta>,
    pub inspect: Option<PacketInspect>,
}

/// 单个 `(exe_path, direction)` 的令牌桶与待发队列。
pub struct ShapedBucket {
    pub tb: TokenBucket,
    pub queue: VecDeque<QueuedPacket>,
    pub queued_bytes: usize,
}

impl ShapedBucket {
    pub fn new(rate: u64) -> Self {
        Self {
            tb: TokenBucket::new(rate),
            queue: VecDeque::new(),
            queued_bytes: 0,
        }
    }
}

/// 字节级令牌桶：支持 1 秒突发容量，持续按 `rate`（B/s）补充令牌。
#[derive(Debug)]
pub struct TokenBucket {
    rate: u64,
    capacity: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(rate: u64) -> Self {
        Self::new_at(rate, Instant::now())
    }

    pub fn new_at(rate: u64, now: Instant) -> Self {
        let capacity = rate as f64;
        Self {
            rate,
            capacity,
            tokens: capacity,
            last: now,
        }
    }

    pub fn set_rate(&mut self, rate: u64) {
        if rate != self.rate {
            self.rate = rate;
            self.capacity = rate as f64;
            if self.tokens > self.capacity {
                self.tokens = self.capacity;
            }
        }
    }

    pub fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        if dt > 0.0 {
            self.tokens = (self.tokens + dt * self.rate as f64).min(self.capacity);
            self.last = now;
        }
    }

    /// 尝试消耗 `n` 字节令牌。若单包尺寸大于整桶容量，则在满桶时允许通过一次防止永久卡死。
    pub fn try_take(&mut self, n: u64) -> bool {
        let need = n as f64;
        if need > self.capacity {
            if self.tokens >= self.capacity {
                self.tokens = 0.0;
                true
            } else {
                false
            }
        } else if self.tokens >= need {
            self.tokens -= need;
            true
        } else {
            false
        }
    }
}

/// 解析后的 IP + L4 头部信息（零拷贝切片引用）。
pub struct ParsedPacket<'a> {
    pub proto: u8,
    pub src: SocketAddr,
    pub dst: SocketAddr,
    pub tcp_flags: Option<u8>,
    pub tcp_seq: u32,
    pub tcp_ack: u32,
    pub payload: &'a [u8],
}

/// 主抓包与整形线程（`!loopback`）。
pub fn run_engine(shared: Arc<Shared>, handle: Arc<EngineHandle>) {
    let divert = &handle.0;
    tracing::info!("network engine thread started");
    let mut buf = vec![0u8; RECV_BUFFER_LEN];

    while shared.running.load(Ordering::Relaxed) {
        let packet = match divert.recv(Some(&mut buf)) {
            Ok(p) => p,
            Err(WinDivertError::Recv(WinDivertRecvError::NoData)) => break,
            Err(e) => {
                tracing::debug!("engine recv error: {e}");
                continue;
            }
        };

        // WinDivert 官方保证：未修改的 WinDivertRecv 数据包可直接原样重注入，
        // 无需每包 into_owned() 堆拷贝与软件校验和重算；仅在限速排队时按需克隆。
        if shared.paused.load(Ordering::Relaxed) {
            let _ = divert.send(&packet);
            continue;
        }

        handle_packet(divert, &shared, packet);
    }

    tracing::info!("network engine thread exiting");
}

/// 只读旁路回环嗅探线程（`loopback` + `SNIFF`）：只读不拦截、不重注入，安全追踪本地代理流量。
pub fn run_loopback_sniffer(shared: Arc<Shared>) {
    let divert = match WinDivert::network(
        LOOPBACK_FILTER,
        -10,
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

    while shared.running.load(Ordering::Relaxed) {
        let packet = match divert.recv(Some(&mut buf)) {
            Ok(p) => p,
            Err(WinDivertError::Recv(WinDivertRecvError::NoData)) => break,
            Err(e) => {
                tracing::debug!("loopback sniffer recv error: {e}");
                continue;
            }
        };

        if shared.paused.load(Ordering::Relaxed) {
            continue;
        }

        let len = packet.data.len() as u64;
        let Some(parsed) = parse_ip_packet_detail(&packet.data) else {
            continue;
        };

        // 顺带旁路提取本机 DNS 代理（如 Clash 127.0.0.1:53）返回的域名映射（含 Fake-IP）
        if parsed.proto == IPPROTO_UDP && parsed.src.port() == 53 && !parsed.payload.is_empty() {
            let answers = extract_dns_answers(parsed.payload);
            if !answers.is_empty() {
                let now_ts = Local::now().timestamp();
                let mut domains = shared.domains.lock().unwrap();
                for (ip, dom) in answers {
                    domains.insert(None, ip, dom, now_ts);
                }
            }
        }

        let inspect = if parsed.proto == IPPROTO_TCP && !parsed.payload.is_empty() {
            let need = shared
                .flows
                .lock()
                .unwrap()
                .should_inspect_flow(parsed.proto, parsed.src, parsed.dst);
            if need {
                inspect_tcp_payload(parsed.payload)
            } else {
                None
            }
        } else {
            None
        };

        shared
            .flows
            .lock()
            .unwrap()
            .record_loopback_packet(parsed.proto, parsed.src, parsed.dst, len, inspect);
    }

    tracing::info!("loopback read-only sniffer exiting");
}

fn handle_packet<'a>(
    divert: &WinDivert<NetworkLayer>,
    shared: &Shared,
    packet: WinDivertPacket<'a, NetworkLayer>,
) {
    let outbound = packet.address.outbound();
    let if_idx = packet.address.interface_index();
    let qpc_ts = packet.address.event_timestamp();
    let len = packet.data.len() as u64;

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
            let dns = if !outbound && p.proto == IPPROTO_UDP && p.src.port() == 53 && !p.payload.is_empty() {
                extract_dns_answers(p.payload)
            } else {
                Vec::new()
            };
            let payload_slice = if outbound && p.proto == IPPROTO_TCP && !p.payload.is_empty() {
                Some((p.proto, local, remote, p.payload))
            } else {
                None
            };
            (
                Some((p.proto, local, remote)),
                tcp_meta,
                dns,
                payload_slice,
            )
        } else {
            (None, None, Vec::new(), None)
        };

    // 单连接强制断连短时黑名单：快路径原子判空，常规流量零锁开销
    if shared.has_killed_flows.load(Ordering::Acquire)
        && let Some((proto, local, remote)) = flow_tuple
    {
        let mut killed = shared.killed_flows.lock().unwrap();
        if !killed.is_empty() {
            let now = Instant::now();
            killed.retain(|_, exp| *exp > now);
            if killed.is_empty() {
                shared.has_killed_flows.store(false, Ordering::Release);
            } else if killed.contains_key(&FlowKey::new(proto, local, remote)) {
                return;
            }
        } else {
            shared.has_killed_flows.store(false, Ordering::Release);
        }
    }

    if !dns_answers.is_empty() {
        let now_ts = Local::now().timestamp();
        let mut domains = shared.domains.lock().unwrap();
        for (ip, dom) in dns_answers {
            domains.insert(None, ip, dom, now_ts);
        }
    }

    let (owner, need_inspect) = if let Some((proto, local, remote)) = flow_tuple {
        let flows = shared.flows.lock().unwrap();
        let owner = flows.lookup_owner(proto, local, remote);
        let need = maybe_payload_inspect.is_some() && flows.should_inspect_flow(proto, local, remote);
        (owner, need)
    } else {
        (None, false)
    };

    let inspect = if need_inspect {
        maybe_payload_inspect.and_then(|(_, _, _, payload)| inspect_tcp_payload(payload))
    } else {
        None
    };

    let (pid, exe_opt) = match owner {
        Some((pid, exe)) => (pid, Some(exe)),
        None => (0, None),
    };

    let control = if shared.has_active_controls.load(Ordering::Acquire) {
        exe_opt
            .as_deref()
            .filter(|e| is_controllable(e))
            .and_then(|e| shared.effective_controls.lock().unwrap().get(e).copied())
    } else {
        None
    };

    match control {
        None => send_and_record(
            divert,
            shared,
            &packet,
            exe_opt.as_deref(),
            pid,
            if_idx,
            flow_tuple,
            outbound,
            len,
            tcp_meta,
            inspect,
        ),
        Some(ctrl) if ctrl.blocked => {
            // 已断网：直接丢弃数据包且不计入通过流量
        }
        Some(ctrl) => {
            let limit = if outbound {
                ctrl.up_limit
            } else {
                ctrl.down_limit
            };
            match limit {
                None => send_and_record(
                    divert,
                    shared,
                    &packet,
                    exe_opt.as_deref(),
                    pid,
                    if_idx,
                    flow_tuple,
                    outbound,
                    len,
                    tcp_meta,
                    inspect,
                ),
                Some(0) => {
                    // 显式 0 B/s：阻断该方向
                }
                Some(rate) => {
                    let exe = exe_opt.expect("controllable rule always has exe path");
                    let dir = if outbound { Dir::Up } else { Dir::Down };
                    let plen = packet.data.len();

                    let mut buckets = shared.buckets.lock().unwrap();
                    let bucket = buckets
                        .entry((exe.clone(), dir))
                        .or_insert_with(|| ShapedBucket::new(rate));
                    bucket.tb.set_rate(rate);
                    bucket.tb.refill(Instant::now());

                    if bucket.tb.try_take(len) {
                        drop(buckets);
                        send_and_record(
                            divert,
                            shared,
                            &packet,
                            Some(&exe),
                            pid,
                            if_idx,
                            flow_tuple,
                            outbound,
                            len,
                            tcp_meta,
                            inspect,
                        );
                    } else if bucket.queue.len() < MAX_QUEUE_PKTS
                        && bucket.queued_bytes + plen <= MAX_QUEUE_BYTES
                    {
                        bucket.queued_bytes += plen;
                        bucket.queue.push_back(QueuedPacket {
                            packet: packet.into_owned(),
                            pid,
                            if_idx,
                            flow_tuple,
                            tcp_meta,
                            inspect,
                        });
                        drop(buckets);
                        shared.notify_drainer();
                    } else {
                        // 队列已满：丢弃以触发 TCP 拥塞回退
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send_and_record(
    divert: &WinDivert<NetworkLayer>,
    shared: &Shared,
    packet: &WinDivertPacket<NetworkLayer>,
    exe: Option<&str>,
    pid: u32,
    if_idx: u32,
    flow_tuple: Option<(u8, SocketAddr, SocketAddr)>,
    outbound: bool,
    len: u64,
    tcp_meta: Option<TcpPacketMeta>,
    inspect: Option<PacketInspect>,
) {
    if divert.send(packet).is_err() {
        return;
    }
    let (down, up) = if outbound { (0, len) } else { (len, 0) };
    shared.flows.lock().unwrap().record_packet(
        exe, pid, flow_tuple, if_idx, down, up, tcp_meta, inspect,
    );
}

type DrainedPacketRecord = (
    String,
    u32,
    u32,
    Option<(u8, SocketAddr, SocketAddr)>,
    u64,
    u64,
    Option<TcpPacketMeta>,
    Option<PacketInspect>,
);

/// 定时补桶与排队包重注入线程（无排队包时彻底休眠于 Condvar，零 CPU 空转唤醒）。
pub fn run_drainer(shared: Arc<Shared>, handle: Arc<EngineHandle>) {
    let divert = &handle.0;
    tracing::info!("drainer thread started");

    while shared.running.load(Ordering::Relaxed) {
        let now = Instant::now();
        let paused = shared.paused.load(Ordering::Relaxed);
        let mut to_send: Vec<WinDivertPacket<'static, NetworkLayer>> = Vec::new();
        let mut to_record: Vec<DrainedPacketRecord> = Vec::new();
        let mut has_remaining = false;

        {
            let mut buckets = shared.buckets.lock().unwrap();
            if paused {
                for bucket in buckets.values_mut() {
                    while let Some(qp) = bucket.queue.pop_front() {
                        to_send.push(qp.packet);
                    }
                    bucket.queued_bytes = 0;
                }
            } else {
                for ((exe, dir), bucket) in buckets.iter_mut() {
                    if bucket.queue.is_empty() {
                        continue;
                    }
                    bucket.tb.refill(now);
                    while let Some(front) = bucket.queue.front() {
                        let plen = front.packet.data.len();
                        if bucket.tb.try_take(plen as u64) {
                            let qp = bucket.queue.pop_front().unwrap();
                            bucket.queued_bytes = bucket.queued_bytes.saturating_sub(plen);
                            let (down, up) = match dir {
                                Dir::Down => (plen as u64, 0),
                                Dir::Up => (0, plen as u64),
                            };
                            to_record.push((
                                exe.clone(),
                                qp.pid,
                                qp.if_idx,
                                qp.flow_tuple,
                                down,
                                up,
                                qp.tcp_meta,
                                qp.inspect,
                            ));
                            to_send.push(qp.packet);
                        } else {
                            break;
                        }
                    }
                    if !bucket.queue.is_empty() {
                        has_remaining = true;
                    }
                }
            }
        }

        for pkt in &to_send {
            let _ = divert.send(pkt);
        }
        if !to_record.is_empty() {
            let mut flows = shared.flows.lock().unwrap();
            for (exe, pid, if_idx, tuple, down, up, tcp_meta, inspect) in to_record {
                flows.record_packet(Some(&exe), pid, tuple, if_idx, down, up, tcp_meta, inspect);
            }
        }

        if has_remaining {
            std::thread::sleep(DRAIN_INTERVAL);
        } else {
            shared.wait_drainer();
        }
    }

    tracing::info!("drainer thread exiting");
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
        let seq = if ctx.in_ack != 0 { ctx.in_ack } else { ctx.out_seq };
        if let Some(raw) = build_tcp_rst_bytes(local, remote, seq) {
            send_crafted_rst(&handle.0, raw, true, ctx.if_idx);
        }
    }
    // 2. 发给本机协议栈（Inbound: remote -> local）
    if ctx.in_seq != 0 || ctx.out_ack != 0 {
        let seq = if ctx.out_ack != 0 { ctx.out_ack } else { ctx.in_seq };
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

/// 零拷贝解析 IPv4/IPv6 与 TCP/UDP 头部及有效负载切片。
pub fn parse_ip_packet_detail(data: &[u8]) -> Option<ParsedPacket<'_>> {
    let version = data.first()? >> 4;
    let (proto, src_ip, dst_ip, l4) = match version {
        4 => {
            if data.len() < 20 {
                return None;
            }
            let ihl = ((data[0] & 0x0f) as usize) * 4;
            if ihl < 20 || data.len() < ihl {
                return None;
            }
            let total_len = u16::from_be_bytes([data[2], data[3]]) as usize;
            let end = if total_len >= ihl && total_len <= data.len() {
                total_len
            } else {
                data.len()
            };
            (
                data[9],
                IpAddr::V4(Ipv4Addr::new(data[12], data[13], data[14], data[15])),
                IpAddr::V4(Ipv4Addr::new(data[16], data[17], data[18], data[19])),
                &data[ihl..end],
            )
        }
        6 => {
            if data.len() < 40 {
                return None;
            }
            let payload_len = u16::from_be_bytes([data[4], data[5]]) as usize;
            let end = (40 + payload_len).min(data.len());
            (
                data[6],
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[8..24]).ok()?)),
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[24..40]).ok()?)),
                &data[40..end],
            )
        }
        _ => return None,
    };

    match proto {
        IPPROTO_TCP if l4.len() >= 20 => {
            let sp = u16::from_be_bytes([l4[0], l4[1]]);
            let dp = u16::from_be_bytes([l4[2], l4[3]]);
            let seq = u32::from_be_bytes([l4[4], l4[5], l4[6], l4[7]]);
            let ack = u32::from_be_bytes([l4[8], l4[9], l4[10], l4[11]]);
            let data_off = ((l4[12] >> 4) as usize) * 4;
            let flags = l4[13];
            let payload = if data_off >= 20 && data_off <= l4.len() {
                &l4[data_off..]
            } else {
                &[]
            };
            Some(ParsedPacket {
                proto,
                src: SocketAddr::new(src_ip, sp),
                dst: SocketAddr::new(dst_ip, dp),
                tcp_flags: Some(flags),
                tcp_seq: seq,
                tcp_ack: ack,
                payload,
            })
        }
        IPPROTO_UDP if l4.len() >= 8 => {
            let sp = u16::from_be_bytes([l4[0], l4[1]]);
            let dp = u16::from_be_bytes([l4[2], l4[3]]);
            Some(ParsedPacket {
                proto,
                src: SocketAddr::new(src_ip, sp),
                dst: SocketAddr::new(dst_ip, dp),
                tcp_flags: None,
                tcp_seq: 0,
                tcp_ack: 0,
                payload: &l4[8..],
            })
        }
        _ => Some(ParsedPacket {
            proto,
            src: SocketAddr::new(src_ip, 0),
            dst: SocketAddr::new(dst_ip, 0),
            tcp_flags: None,
            tcp_seq: 0,
            tcp_ack: 0,
            payload: &[],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket_refills_and_caps_correctly() {
        let t0 = Instant::now();
        let mut tb = TokenBucket::new_at(1000, t0);
        assert!(tb.try_take(600));
        assert!(!tb.try_take(500));
        tb.refill(t0 + Duration::from_millis(500));
        assert!(tb.try_take(800));
        assert!(!tb.try_take(200));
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
