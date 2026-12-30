//! 零拷贝轻量数据包协议嗅探与域名解析缓存。
//!
//! 仅检查新连接的前几个首包及 DNS 响应，不扫描批量数据负载：
//! - TLS ClientHello SNI 扩展（覆盖 HTTPS / DoT / WSS 等加密流量）
//! - HTTP `CONNECT` 代理隧道、绝对 URI 代理请求与明文 `Host` 头
//! - SOCKS5 握手与域名目标请求（`ATYP = 0x03`）
//! - 标准 DNS 响应（A / AAAA / CNAME 压缩指针安全解码）

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::Arc;

mod dns;
pub(super) use dns::extract_dns_answers;

pub(super) const DNS_PORT: u16 = 53;
const HTTP_HEADER_BUDGET: usize = 1024;

/// 单包协议嗅探结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    let declared = u32::from_be_bytes([0, hs[1], hs[2], hs[3]]) as usize;
    let hs = &hs[..hs.len().min(4 + declared)];
    let mut pos = 4 + 2 + 32; // 跳过握手头、版本与随机字段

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
                let list_len = u16::from_be_bytes([ext[0], ext[1]]) as usize;
                if list_len + 2 == ext.len() && 5 + name_len <= ext.len() {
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
    if !data.first()?.is_ascii_uppercase() {
        return None;
    }
    // 按字节逐行读取完整请求头，避免把二进制请求体当成 UTF-8 或把截断的 Host 当作域名。
    let sample = &data[..data.len().min(HTTP_HEADER_BUDGET)];
    let mut lines = sample
        .split_inclusive(|&b| b == b'\n')
        .take_while(|line| line.ends_with(b"\n"));
    let first_line = std::str::from_utf8(lines.next()?).ok()?.trim();

    // 1. HTTP 隧道代理：CONNECT github.com:443 HTTP/1.1
    if let Some(rest) = first_line.strip_prefix("CONNECT ") {
        let mut parts = rest.split_whitespace();
        let target = parts.next()?;
        if !parts.next()?.starts_with("HTTP/") {
            return None;
        }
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
        let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        domain = sanitize_domain(strip_host_port(authority));
    }

    if domain.is_none() {
        for raw in lines {
            let Ok(line) = std::str::from_utf8(raw) else {
                continue;
            };
            if line.trim().is_empty() {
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
        if n >= 1 && data.len() == 2 + n && data[2..].iter().all(|&m| m <= 0x09 || m == 0x80) {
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
    let trimmed = raw.trim();
    let name = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if name.len() > 253 || !name.contains('.') || name.parse::<IpAddr>().is_ok() {
        return None;
    }
    name.split('.')
        .all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .then(|| name.to_ascii_lowercase())
}

const MAX_DOMAIN_ENTRIES: usize = 8192;
const DOMAIN_TTL_SECS: i64 = 1800;

/// 使用过期时间索引优先淘汰即将失效的记录，刷新同一键时同步替换索引，避免满载后每次插入都全表扫描。
struct DomainIndex<K> {
    entries: HashMap<K, (Arc<str>, i64)>,
    by_time: BTreeSet<(i64, K)>,
}

impl<K> Default for DomainIndex<K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            by_time: BTreeSet::new(),
        }
    }
}

impl<K: Copy + Ord + Hash> DomainIndex<K> {
    fn insert(&mut self, key: K, name: Arc<str>, expires: i64) {
        if let Some((_, previous)) = self.entries.get(&key) {
            self.by_time.remove(&(*previous, key));
        } else if self.entries.len() >= MAX_DOMAIN_ENTRIES
            && let Some((_, oldest)) = self.by_time.pop_first()
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, (name, expires));
        self.by_time.insert((expires, key));
    }

    fn get(&self, key: K, now: i64) -> Option<&str> {
        let (name, expires) = self.entries.get(&key)?;
        (now < *expires).then_some(name)
    }

    fn prune(&mut self, now: i64) {
        while let Some(&(expires, key)) = self.by_time.first() {
            if now < expires {
                break;
            }
            self.by_time.pop_first();
            self.entries.remove(&key);
        }
    }
}

#[derive(Default)]
pub struct DomainCache {
    by_ip: DomainIndex<IpAddr>,
    by_pid_ip: DomainIndex<(u32, IpAddr)>,
}

impl DomainCache {
    pub fn insert_answers(&mut self, answers: Vec<dns::DnsAnswer>, now: i64) {
        for answer in answers {
            let ttl = i64::from(answer.ttl).min(DOMAIN_TTL_SECS);
            self.by_ip
                .insert(answer.ip, answer.name, now.saturating_add(ttl));
        }
    }

    pub fn insert(&mut self, pid: Option<u32>, ip: IpAddr, domain: String, now_ts: i64) {
        let Some(clean) = sanitize_domain(&domain) else {
            return;
        };
        let name = Arc::<str>::from(clean);
        let expires = now_ts.saturating_add(DOMAIN_TTL_SECS);
        if let Some(pid) = pid.filter(|&pid| pid != 0) {
            self.by_pid_ip.insert((pid, ip), name.clone(), expires);
        }
        self.by_ip.insert(ip, name, expires);
    }

    pub fn lookup(&self, pid: u32, ip: IpAddr, now: i64) -> Option<String> {
        self.by_pid_ip
            .get((pid, ip), now)
            .or_else(|| self.by_ip.get(ip, now))
            .map(str::to_owned)
    }

    pub fn prune(&mut self, now_ts: i64) {
        self.by_ip.prune(now_ts);
        self.by_pid_ip.prune(now_ts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn domain_cache_handles_many_distinct_answers() {
        let mut cache = DomainCache::default();
        let start = std::time::Instant::now();
        for index in 0..(MAX_DOMAIN_ENTRIES + 1024) {
            let ip = IpAddr::V4(Ipv4Addr::from(index as u32));
            cache.insert(Some(1), ip, "example.net".into(), 1);
            assert_eq!(cache.lookup(1, ip, 1).as_deref(), Some("example.net"));
        }
        eprintln!("domain_time={:?}", start.elapsed());
        assert_eq!(cache.by_ip.entries.len(), MAX_DOMAIN_ENTRIES);
        assert_eq!(cache.by_pid_ip.entries.len(), MAX_DOMAIN_ENTRIES);
        assert_eq!(cache.by_ip.by_time.len(), MAX_DOMAIN_ENTRIES);
        assert_eq!(cache.by_pid_ip.by_time.len(), MAX_DOMAIN_ENTRIES);
    }

    #[test]
    fn pid_names_expire_before_pruning_and_fall_back_to_current_ip_name() {
        let mut cache = DomainCache::default();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        cache.insert(Some(42), ip, "old.example".into(), 1);
        cache.insert(Some(42), ip, "new.example".into(), 2);
        cache.insert(Some(43), ip, "other.example".into(), 10);
        assert_eq!(cache.lookup(42, ip, 11).as_deref(), Some("new.example"));
        assert_eq!(
            cache.lookup(42, ip, DOMAIN_TTL_SECS + 3).as_deref(),
            Some("other.example")
        );
        assert!(cache.lookup(42, ip, DOMAIN_TTL_SECS + 11).is_none());
        cache.prune(DOMAIN_TTL_SECS + 11);
        assert!(cache.by_ip.entries.is_empty());
        assert!(cache.by_pid_ip.by_time.is_empty());
    }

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
    fn malformed_and_truncated_payloads_do_not_invent_hosts() {
        let hello = build_tls_client_hello("files.example");
        for end in 0..hello.len() {
            assert!(extract_tls_sni(&hello[..end]).is_none());
        }
        let mut invalid = hello;
        invalid[6..9].fill(0);
        assert!(inspect_tcp_payload(&invalid).is_none());
        for invalid in [
            "a..com",
            ".foo.com",
            "foo.com..",
            "a.-invalid.com",
            "127.0.0.1",
            "a.b:bad",
        ] {
            assert!(sanitize_domain(invalid).is_none(), "{invalid}");
        }
        assert!(sanitize_domain(&format!("{}.example", "x".repeat(64))).is_none());
        assert!(extract_http_inspect(b"GET / HTTP/1.1\r\nHost: file.example").is_none());
        let request = b"POST / HTTP/1.1\r\nHost: FILE.Example:80\r\n\r\n\xff\x80";
        assert_eq!(
            extract_http_inspect(request).unwrap().domain.as_deref(),
            Some("file.example")
        );
        assert!(extract_http_inspect(b"GET / HTTP/1.1\r\n\r\nHost: not.example\r\n").is_none());
    }

    #[test]
    fn packet_answers_follow_their_advertised_ttl() {
        let mut cache = DomainCache::default();
        let ip = "192.0.2.10".parse().unwrap();
        cache.insert_answers(
            vec![dns::DnsAnswer {
                ip,
                name: "cache.example".into(),
                ttl: 3,
            }],
            1,
        );
        assert_eq!(cache.lookup(0, ip, 3).as_deref(), Some("cache.example"));
        assert!(cache.lookup(0, ip, 4).is_none());
        cache.prune(4);
        assert!(cache.by_ip.entries.is_empty());
    }
}
