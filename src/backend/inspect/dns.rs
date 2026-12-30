//! 解析单个标准 DNS 响应，只接受原问题和其 CNAME 链内的有效地址。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use super::sanitize_domain;

const HEADER_LEN: usize = 12;
const CLASS_IN: u16 = 1;
const RECORD_A: u16 = 1;
const RECORD_CNAME: u16 = 5;
const RECORD_AAAA: u16 = 28;
const MAX_ANSWERS: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub struct DnsAnswer {
    pub ip: IpAddr,
    pub name: Arc<str>,
    pub ttl: u32,
}

pub fn extract_dns_answers(msg: &[u8]) -> Vec<DnsAnswer> {
    parse_answers(msg).unwrap_or_default()
}

fn parse_answers(msg: &[u8]) -> Option<Vec<DnsAnswer>> {
    let short = |pos: usize| -> Option<u16> {
        Some(u16::from_be_bytes(msg.get(pos..pos + 2)?.try_into().ok()?))
    };
    let flags = short(2)?;
    let count = usize::from(short(6)?);
    // 响应位、操作码、截断位和返回码。多问题时无法唯一归属，留待 ETW 补全。
    if flags & 0xfa0f != 0x8000 || short(4)? != 1 || !(1..=MAX_ANSWERS).contains(&count) {
        return None;
    }
    let (query, next) = decode_dns_name(msg, HEADER_LEN)?;
    let query = sanitize_domain(&query)?;
    if short(next + 2)? != CLASS_IN {
        return None;
    }
    let mut pos = next + 4;
    let mut aliases = Vec::new();
    let mut addresses = Vec::new();
    for _ in 0..count {
        let (owner, next) = decode_dns_name(msg, pos)?;
        let kind = short(next)?;
        let class = short(next + 2)?;
        let ttl = u32::from_be_bytes(msg.get(next + 4..next + 8)?.try_into().ok()?);
        let len = usize::from(short(next + 8)?);
        pos = next + 10;
        let data = msg.get(pos..pos + len)?;
        if class == CLASS_IN {
            match kind {
                RECORD_CNAME => {
                    let (alias, end) = decode_dns_name(msg, pos)?;
                    if end != pos + len {
                        return None;
                    }
                    aliases.push((owner, alias, ttl));
                }
                RECORD_A => addresses.push((
                    owner,
                    IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?)),
                    ttl,
                )),
                RECORD_AAAA => addresses.push((
                    owner,
                    IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?)),
                    ttl,
                )),
                _ => {}
            }
        }
        pos += len;
    }

    let name = Arc::<str>::from(query);
    let mut current = name.as_ref();
    let mut ttl_limit = u32::MAX;
    // 先收集再解析，允许地址记录出现在别名记录前。跳数受回答数量约束。
    for _ in 0..=aliases.len() {
        let Some((_, alias, ttl)) = aliases
            .iter()
            .find(|(owner, _, _)| owner.eq_ignore_ascii_case(current))
        else {
            return Some(
                addresses
                    .into_iter()
                    .filter(|(owner, _, _)| owner.eq_ignore_ascii_case(current))
                    .map(|(_, ip, ttl)| DnsAnswer {
                        ip,
                        name: name.clone(),
                        ttl: ttl.min(ttl_limit),
                    })
                    .collect(),
            );
        };
        ttl_limit = ttl_limit.min(*ttl);
        current = alias;
    }
    None
}

fn decode_dns_name(msg: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut pointers = 0;
    let mut expanded_len = 0;

    loop {
        if pos >= msg.len() || pointers > MAX_ANSWERS {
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
            if ptr < HEADER_LEN || ptr >= pos {
                return None;
            }
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = ptr;
            pointers += 1;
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
        expanded_len += l + 1;
        if expanded_len > 254 || seg.contains('.') {
            return None;
        }
        labels.push(seg);
        pos += l;
    }

    Some((labels.join("."), end_pos))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for end in 0..dns.len() {
            assert!(
                extract_dns_answers(&dns[..end]).is_empty(),
                "partial DNS at {end}"
            );
        }
        let ans = extract_dns_answers(&dns);

        assert_eq!(
            ans,
            vec![DnsAnswer {
                ip: IpAddr::V4(Ipv4Addr::new(140, 82, 114, 4)),
                name: "github.com".into(),
                ttl: 60
            }]
        );
        let mut truncated = dns.clone();
        truncated[2] |= 0x02;
        assert!(extract_dns_answers(&truncated).is_empty());
        let mut looping = dns;
        looping[12..14].copy_from_slice(&[0xc0, 12]);
        assert!(extract_dns_answers(&looping).is_empty());
    }

    #[test]
    fn cname_chain_caps_expiry_and_rejects_unrelated_answers() {
        let mut dns = vec![0, 1, 0x81, 0x80, 0, 1, 0, 3, 0, 0, 0, 0];
        dns.extend_from_slice(b"\x03www\x07example\0\0\x01\0\x01");
        dns.extend_from_slice(b"\xc0\x0c\0\x05\0\x01\0\0\0\x05\0\x06\x03cdn\xc0\x10");
        dns.extend_from_slice(b"\x03cdn\xc0\x10\0\x01\0\x01\0\0\0\x3c\0\x04\xc0\0\x02\x02");
        dns.extend_from_slice(b"\x03alt\xc0\x10\0\x01\0\x01\0\0\0\x3c\0\x04\xc0\0\x02\x03");
        assert_eq!(
            extract_dns_answers(&dns),
            vec![DnsAnswer {
                name: "www.example".into(),
                ip: "192.0.2.2".parse().unwrap(),
                ttl: 5,
            }]
        );
    }
}
