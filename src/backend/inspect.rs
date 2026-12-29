//! 零拷贝轻量数据包协议嗅探与域名解析缓存。
//!
//! 仅检查新连接的前几个首包及 DNS 响应，不扫描批量数据负载：
//! - TLS ClientHello SNI 扩展（覆盖 HTTPS / DoT / WSS 等加密流量）
//! - HTTP `CONNECT` 代理隧道、绝对 URI 代理请求与明文 `Host` 头
//! - SOCKS5 握手与域名目标请求（`ATYP = 0x03`）
//! - 标准 DNS 响应（A / AAAA / CNAME 压缩指针安全解码）

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 单包协议嗅探结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketInspect {
    /// 提取到的目标域名（SNI / HTTP Host / CONNECT / SOCKS5 域名）。
    pub domain: Option<String>,
    /// 是否检测到明确的代理协议握手特征（HTTP CONNECT / 代理绝对 URI / SOCKS5）。
    pub is_proxy_protocol: bool,
}

/// 对 TCP 首包负载执行轻量协议嗅探（TLS SNI → HTTP / 代理 → SOCKS5）。
pub fn inspect_tcp_payload(payload: &[u8]) -> Option<PacketInspect> {
    if payload.len() < 3 {
        return None;
    }
    if let Some(sni) = extract_tls_sni(payload) {
        return Some(PacketInspect {
            domain: Some(sni),
            is_proxy_protocol: false,
        });
    }
    if let Some(http) = extract_http_inspect(payload) {
        return Some(http);
    }
    if let Some(socks) = extract_socks5_inspect(payload) {
        return Some(socks);
    }
    None
}

/// 从 TLS ClientHello 记录中提取 SNI（Server Name Indication）域名。
pub fn extract_tls_sni(data: &[u8]) -> Option<String> {
    // TLS Record Header: type=0x16 (Handshake), version=0x0300..=0x0304, len(2)
    if data.len() < 5 || data[0] != 0x16 || data[1] != 0x03 || data[2] > 0x04 {
        return None;
    }
    let rec_len = u16::from_be_bytes([data[3], data[4]]) as usize;
    let rec_end = (5 + rec_len).min(data.len());
    let hs = &data[5..rec_end];

    // Handshake Header: msg_type=0x01 (ClientHello), len(3)
    if hs.len() < 4 + 2 + 32 + 1 || hs[0] != 0x01 {
        return None;
    }
    let mut pos = 4 + 2 + 32; // skip header + client_version + random

    // Session ID
    let sid_len = *hs.get(pos)? as usize;
    pos += 1 + sid_len;

    // Cipher Suites
    let cs_len = u16::from_be_bytes([*hs.get(pos)?, *hs.get(pos + 1)?]) as usize;
    pos += 2 + cs_len;

    // Compression Methods
    let comp_len = *hs.get(pos)? as usize;
    pos += 1 + comp_len;

    // Extensions length
    if pos + 2 > hs.len() {
        return None;
    }
    let ext_total = u16::from_be_bytes([hs[pos], hs[pos + 1]]) as usize;
    pos += 2;
    let ext_end = (pos + ext_total).min(hs.len());

    while pos + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([hs[pos], hs[pos + 1]]);
        let ext_len = u16::from_be_bytes([hs[pos + 2], hs[pos + 3]]) as usize;
        pos += 4;
        if pos + ext_len > ext_end {
            break;
        }
        if ext_type == 0x0000 {
            // server_name extension: list_len(2) + name_type(1=host_name) + name_len(2) + name
            let ext = &hs[pos..pos + ext_len];
            if ext.len() >= 5 && ext[2] == 0x00 {
                let name_len = u16::from_be_bytes([ext[3], ext[4]]) as usize;
                if 5 + name_len <= ext.len() {
                    let raw = std::str::from_utf8(&ext[5..5 + name_len]).ok()?;
                    return sanitize_domain(raw);
                }
            }
            return None;
        }
        pos += ext_len;
    }
    None
}

/// 嗅探 HTTP 代理请求（`CONNECT` / 绝对 URL）或标准明文 HTTP `Host` 请求头。
pub fn extract_http_inspect(data: &[u8]) -> Option<PacketInspect> {
    let sample = &data[..data.len().min(1024)];
    let text = std::str::from_utf8(sample).ok()?;
    let first_line = text.lines().next()?.trim();

    // 1. HTTP 隧道代理：CONNECT github.com:443 HTTP/1.1
    if let Some(rest) = first_line.strip_prefix("CONNECT ") {
        let target = rest.split_whitespace().next()?;
        let host = strip_host_port(target);
        return Some(PacketInspect {
            domain: sanitize_domain(host),
            is_proxy_protocol: true,
        });
    }

    // 2. 标准 HTTP 方法
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?;
    let uri = parts.next()?;
    let version = parts.next()?;
    if !matches!(
        method,
        "GET" | "POST" | "PUT" | "DELETE" | "HEAD" | "OPTIONS" | "PATCH"
    ) || !version.starts_with("HTTP/")
    {
        return None;
    }

    let mut is_proxy = false;
    let mut domain = None;

    // HTTP 代理绝对 URI：GET http://example.com/path HTTP/1.1
    if let Some(after_scheme) = uri
        .strip_prefix("http://")
        .or_else(|| uri.strip_prefix("https://"))
    {
        is_proxy = true;
        let authority = after_scheme.split('/').next().unwrap_or("");
        domain = sanitize_domain(strip_host_port(authority));
    }

    if domain.is_none() {
        for line in text.lines().skip(1) {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("host")
            {
                domain = sanitize_domain(strip_host_port(v.trim()));
                break;
            }
        }
    }

    if is_proxy || domain.is_some() {
        Some(PacketInspect {
            domain,
            is_proxy_protocol: is_proxy,
        })
    } else {
        None
    }
}

/// 嗅探 SOCKS5 客户端握手或目标域名连接请求（RFC 1928）。
pub fn extract_socks5_inspect(data: &[u8]) -> Option<PacketInspect> {
    if data.first().copied() != Some(0x05) {
        return None;
    }

    // 1. SOCKS5 认证协商包：[0x05, NMETHODS, METHODS...]
    if data.len() >= 3 && data.len() <= 18 {
        let n = data[1] as usize;
        if n >= 1
            && data.len() == 2 + n
            && data[2..].iter().all(|&m| m <= 0x09 || m == 0x80)
        {
            return Some(PacketInspect {
                domain: None,
                is_proxy_protocol: true,
            });
        }
    }

    // 2. SOCKS5 连接请求包：[0x05, CMD(1..=3), RSV(0x00), ATYP, DST.ADDR, DST.PORT(2)]
    if data.len() >= 7 && matches!(data[1], 0x01..=0x03) && data[2] == 0x00 {
        match data[3] {
            0x03 => {
                // 域名类型
                let dlen = data[4] as usize;
                if dlen >= 1 && data.len() == 5 + dlen + 2 {
                    let raw = std::str::from_utf8(&data[5..5 + dlen]).ok()?;
                    return Some(PacketInspect {
                        domain: sanitize_domain(raw),
                        is_proxy_protocol: true,
                    });
                }
            }
            0x01 if data.len() == 10 => {
                return Some(PacketInspect {
                    domain: None,
                    is_proxy_protocol: true,
                });
            }
            0x04 if data.len() == 22 => {
                return Some(PacketInspect {
                    domain: None,
                    is_proxy_protocol: true,
                });
            }
            _ => {}
        }
    }
    None
}

/// 解析标准 DNS 响应包（UDP 负载），返回 `(IP, 查询域名)` 列表。
pub fn extract_dns_answers(msg: &[u8]) -> Vec<(IpAddr, String)> {
    let mut out = Vec::new();
    if msg.len() < 12 {
        return out;
    }
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    let is_response = (flags & 0x8000) != 0;
    let rcode = flags & 0x000F;
    if !is_response || rcode != 0 {
        return out;
    }
    let qdcount = u16::from_be_bytes([msg[4], msg[5]]) as usize;
    let ancount = u16::from_be_bytes([msg[6], msg[7]]) as usize;
    if qdcount == 0 || ancount == 0 || qdcount > 8 || ancount > 64 {
        return out;
    }

    let mut pos = 12usize;
    let mut primary_query: Option<String> = None;

    for _ in 0..qdcount {
        let Some((name, next)) = decode_dns_name(msg, pos) else {
            return out;
        };
        if primary_query.is_none() {
            primary_query = sanitize_domain(&name);
        }
        pos = next + 4; // QTYPE(2) + QCLASS(2)
        if pos > msg.len() {
            return out;
        }
    }

    let Some(qdomain) = primary_query else {
        return out;
    };

    for _ in 0..ancount {
        let Some((_, next)) = decode_dns_name(msg, pos) else {
            break;
        };
        pos = next;
        if pos + 10 > msg.len() {
            break;
        }
        let rtype = u16::from_be_bytes([msg[pos], msg[pos + 1]]);
        let rdlen = u16::from_be_bytes([msg[pos + 8], msg[pos + 9]]) as usize;
        pos += 10;
        if pos + rdlen > msg.len() {
            break;
        }
        match (rtype, rdlen) {
            (1, 4) => {
                let ip = Ipv4Addr::new(msg[pos], msg[pos + 1], msg[pos + 2], msg[pos + 3]);
                out.push((IpAddr::V4(ip), qdomain.clone()));
            }
            (28, 16) => {
                if let Ok(octets) = <[u8; 16]>::try_from(&msg[pos..pos + 16]) {
                    out.push((IpAddr::V6(Ipv6Addr::from(octets)), qdomain.clone()));
                }
            }
            _ => {}
        }
        pos += rdlen;
    }
    out
}

fn decode_dns_name(msg: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut hops = 0usize;

    loop {
        if pos >= msg.len() || hops > 32 {
            return None;
        }
        let len = msg[pos];
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= msg.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (msg[pos + 1] as usize);
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            hops += 1;
            continue;
        }
        if (len & 0xC0) != 0 {
            return None;
        }
        let l = len as usize;
        pos += 1;
        if pos + l > msg.len() {
            return None;
        }
        let seg = std::str::from_utf8(&msg[pos..pos + l]).ok()?;
        labels.push(seg);
        pos += l;
        hops += 1;
    }

    Some((labels.join("."), end_pos))
}

fn strip_host_port(s: &str) -> &str {
    if s.starts_with('[') {
        s.split(']').next().unwrap_or(s).trim_start_matches('[')
    } else if let Some((h, p)) = s.rsplit_once(':') {
        if p.chars().all(|c| c.is_ascii_digit()) {
            h
        } else {
            s
        }
    } else {
        s
    }
}

/// 清洗并校验域名，过滤非法字符与裸 IP 地址。
pub fn sanitize_domain(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if s.is_empty() || s.len() > 253 || !s.contains('.') {
        return None;
    }
    if s.parse::<IpAddr>().is_ok() {
        return None;
    }
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        Some(s)
    } else {
        None
    }
}

const MAX_DOMAIN_ENTRIES: usize = 8192;
const DOMAIN_TTL_SECS: i64 = 1800;

/// IP -> 域名双向缓存（支持按 PID 优先命中，区分同 CDN IP 下不同程序的访问域名）。
#[derive(Default)]
pub struct DomainCache {
    by_ip: HashMap<IpAddr, (String, i64)>,
    by_pid_ip: HashMap<(u32, IpAddr), (String, i64)>,
}

impl DomainCache {
    pub fn insert(&mut self, pid: Option<u32>, ip: IpAddr, domain: String, now_ts: i64) {
        let Some(clean) = sanitize_domain(&domain) else {
            return;
        };
        if self.by_ip.len() >= MAX_DOMAIN_ENTRIES {
            self.prune(now_ts);
        }
        self.by_ip.insert(ip, (clean.clone(), now_ts));
        if let Some(p) = pid.filter(|&p| p != 0) {
            if self.by_pid_ip.len() >= MAX_DOMAIN_ENTRIES {
                self.by_pid_ip
                    .retain(|_, (_, ts)| now_ts - *ts <= DOMAIN_TTL_SECS);
            }
            self.by_pid_ip.insert((p, ip), (clean, now_ts));
        }
    }

    pub fn lookup(&self, pid: u32, ip: IpAddr) -> Option<String> {
        if pid != 0
            && let Some((d, _)) = self.by_pid_ip.get(&(pid, ip))
        {
            return Some(d.clone());
        }
        self.by_ip.get(&ip).map(|(d, _)| d.clone())
    }

    pub fn prune(&mut self, now_ts: i64) {
        self.by_ip
            .retain(|_, (_, ts)| now_ts - *ts <= DOMAIN_TTL_SECS);
        self.by_pid_ip
            .retain(|_, (_, ts)| now_ts - *ts <= DOMAIN_TTL_SECS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_tls_client_hello(sni: &str) -> Vec<u8> {
        let name = sni.as_bytes();
        let mut sni_ext = Vec::new();
        let list_len = (1 + 2 + name.len()) as u16;
        sni_ext.extend_from_slice(&list_len.to_be_bytes());
        sni_ext.push(0x00); // host_name
        sni_ext.extend_from_slice(&(name.len() as u16).to_be_bytes());
        sni_ext.extend_from_slice(name);

        let mut exts = Vec::new();
        exts.extend_from_slice(&0x0000u16.to_be_bytes()); // SNI ext type
        exts.extend_from_slice(&(sni_ext.len() as u16).to_be_bytes());
        exts.extend_from_slice(&sni_ext);

        let mut body = Vec::new();
        body.extend_from_slice(&[0x03, 0x03]); // TLS 1.2
        body.extend_from_slice(&[0u8; 32]); // random
        body.push(0); // session_id len
        body.extend_from_slice(&2u16.to_be_bytes()); // cipher suites len
        body.extend_from_slice(&[0x13, 0x01]); // TLS_AES_128_GCM_SHA256
        body.push(1); // compression len
        body.push(0); // null compression
        body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        body.extend_from_slice(&exts);

        let mut hs = Vec::new();
        hs.push(0x01); // ClientHello
        let b_len = body.len() as u32;
        hs.extend_from_slice(&[(b_len >> 16) as u8, (b_len >> 8) as u8, b_len as u8]);
        hs.extend_from_slice(&body);

        let mut rec = Vec::new();
        rec.extend_from_slice(&[0x16, 0x03, 0x01]);
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        rec
    }

    #[test]
    fn extracts_tls_sni() {
        let pkt = build_tls_client_hello("api.github.com");
        assert_eq!(extract_tls_sni(&pkt), Some("api.github.com".into()));
    }

    #[test]
    fn extracts_http_connect_and_host() {
        let connect = b"CONNECT github.com:443 HTTP/1.1\r\nHost: github.com:443\r\n\r\n";
        let got = inspect_tcp_payload(connect).unwrap();
        assert!(got.is_proxy_protocol);
        assert_eq!(got.domain.as_deref(), Some("github.com"));

        let get_plain = b"GET /index.html HTTP/1.1\r\nHost: example.org:80\r\n\r\n";
        let got2 = inspect_tcp_payload(get_plain).unwrap();
        assert!(!got2.is_proxy_protocol);
        assert_eq!(got2.domain.as_deref(), Some("example.org"));
    }

    #[test]
    fn extracts_socks5_domain_request() {
        let greeting = [0x05, 0x01, 0x00];
        let g = inspect_tcp_payload(&greeting).unwrap();
        assert!(g.is_proxy_protocol);
        assert_eq!(g.domain, None);

        let domain = b"openai.com";
        let mut req = vec![0x05, 0x01, 0x00, 0x03, domain.len() as u8];
        req.extend_from_slice(domain);
        req.extend_from_slice(&443u16.to_be_bytes());
        let r = inspect_tcp_payload(&req).unwrap();
        assert!(r.is_proxy_protocol);
        assert_eq!(r.domain.as_deref(), Some("openai.com"));
    }

    #[test]
    fn decodes_dns_a_response_with_compression_pointer() {
        #[rustfmt::skip]
        let dns = vec![
            0x12, 0x34, 0x81, 0x80, // id + response flags
            0x00, 0x01, 0x00, 0x01, // 1 question, 1 answer
            0x00, 0x00, 0x00, 0x00,
            // Question: github.com A IN
            6, b'g', b'i', b't', b'h', b'u', b'b', 3, b'c', b'o', b'm', 0,
            0x00, 0x01, 0x00, 0x01,
            // Answer: pointer to offset 12, A, IN, TTL, len 4, 140.82.114.4
            0xC0, 0x0C, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3C,
            0x00, 0x04, 140, 82, 114, 4,
        ];
        let ans = extract_dns_answers(&dns);
        assert_eq!(
            ans,
            vec![(
                IpAddr::V4(Ipv4Addr::new(140, 82, 114, 4)),
                "github.com".into()
            )]
        );
    }
}
