//! 网络层与传输层的只读解析。遇到截断、非首片或未知传输协议时不猜测端口归属。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use windows::Win32::Networking::WinSock::{
    IPPROTO, IPPROTO_AH, IPPROTO_DSTOPTS, IPPROTO_FRAGMENT, IPPROTO_HOPOPTS, IPPROTO_ROUTING,
};

use super::sockets::{IPPROTO_TCP, IPPROTO_UDP};

const IPV4_MIN_HEADER: usize = 20;
const IPV6_HEADER: usize = 40;
const TCP_MIN_HEADER: usize = 20;
const UDP_HEADER: usize = 8;

pub(super) struct ParsedPacket<'a> {
    pub proto: u8,
    pub src: SocketAddr,
    pub dst: SocketAddr,
    pub tcp_flags: Option<u8>,
    pub tcp_seq: u32,
    pub tcp_ack: u32,
    pub payload: &'a [u8],
}

pub(super) fn parse_ip_packet_detail(data: &[u8]) -> Option<ParsedPacket<'_>> {
    let (proto, src, dst, transport, more_fragments) = match data.first()? >> 4 {
        4 if data.len() >= IPV4_MIN_HEADER => {
            let header = usize::from(data[0] & 0x0f) * 4;
            let length = usize::from(u16::from_be_bytes([data[2], data[3]]));
            let fragment = u16::from_be_bytes([data[6], data[7]]);
            if header < IPV4_MIN_HEADER || fragment & 0x1fff != 0 {
                return None;
            }
            (
                data[9],
                IpAddr::V4(Ipv4Addr::new(data[12], data[13], data[14], data[15])),
                IpAddr::V4(Ipv4Addr::new(data[16], data[17], data[18], data[19])),
                data.get(header..length)?,
                fragment & 0x2000 != 0,
            )
        }
        6 if data.len() >= IPV6_HEADER => {
            let length = usize::from(u16::from_be_bytes([data[4], data[5]]));
            let payload = data.get(IPV6_HEADER..IPV6_HEADER + length)?;
            let (proto, transport, more) = ipv6_transport(data[6], payload)?;
            (
                proto,
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[8..24]).ok()?)),
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&data[24..40]).ok()?)),
                transport,
                more,
            )
        }
        _ => return None,
    };
    let (tcp_flags, tcp_seq, tcp_ack, payload) = match proto {
        IPPROTO_TCP if transport.len() >= TCP_MIN_HEADER => {
            let offset = usize::from(transport[12] >> 4) * 4;
            if offset < TCP_MIN_HEADER {
                return None;
            }
            (
                Some(transport[13]),
                u32::from_be_bytes(transport[4..8].try_into().ok()?),
                u32::from_be_bytes(transport[8..12].try_into().ok()?),
                transport.get(offset..)?,
            )
        }
        IPPROTO_UDP if transport.len() >= UDP_HEADER => {
            let length = usize::from(u16::from_be_bytes([transport[4], transport[5]]));
            if length < UDP_HEADER {
                return None;
            }
            // 首片可以提供端口；DNS 解析只接受完整数据报。
            let payload = if more_fragments {
                &[][..]
            } else {
                transport.get(UDP_HEADER..length)?
            };
            (None, 0, 0, payload)
        }
        _ => return None,
    };
    let source_port = u16::from_be_bytes([transport[0], transport[1]]);
    let destination_port = u16::from_be_bytes([transport[2], transport[3]]);
    Some(ParsedPacket {
        proto,
        src: SocketAddr::new(src, source_port),
        dst: SocketAddr::new(dst, destination_port),
        tcp_flags,
        tcp_seq,
        tcp_ack,
        payload,
    })
}

/// RFC 8200 扩展头长度以 8 字节为单位，AH 以 4 字节为单位。每轮都消耗至少 8 字节。
fn ipv6_transport(mut proto: u8, mut data: &[u8]) -> Option<(u8, &[u8], bool)> {
    let mut more = false;
    loop {
        let length = match IPPROTO(i32::from(proto)) {
            IPPROTO_HOPOPTS | IPPROTO_ROUTING | IPPROTO_DSTOPTS => {
                (usize::from(*data.get(1)?) + 1) * 8
            }
            IPPROTO_AH => (usize::from(*data.get(1)?) + 2) * 4,
            IPPROTO_FRAGMENT => {
                let fragment = u16::from_be_bytes([*data.get(2)?, *data.get(3)?]);
                if fragment & 0xfff8 != 0 {
                    return None;
                }
                more = fragment & 1 != 0;
                8
            }
            _ => return Some((proto, data, more)),
        };
        proto = *data.first()?;
        data = data.get(length..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_options_fragment_and_udp_length_are_respected() {
        let mut data = [0; IPV6_HEADER + 8 + 8 + 12];
        data[0] = 0x60;
        data[5] = 28;
        data[6] = IPPROTO_HOPOPTS.0 as u8;
        data[40] = IPPROTO_FRAGMENT.0 as u8;
        data[48] = IPPROTO_UDP;
        data[56..58].copy_from_slice(&53u16.to_be_bytes());
        data[60..62].copy_from_slice(&10u16.to_be_bytes());
        data[64..].copy_from_slice(b"test");
        let parsed = parse_ip_packet_detail(&data).unwrap();
        assert_eq!(parsed.src.port(), 53);
        assert_eq!(parsed.payload, b"te");
        data[51] = 8;
        assert!(parse_ip_packet_detail(&data).is_none());
        data[51] = 0;
        data[41] = 128;
        assert!(parse_ip_packet_detail(&data).is_none());
    }

    #[test]
    fn truncated_headers_and_non_initial_ipv4_fragments_have_no_owner() {
        let mut data = [0; IPV4_MIN_HEADER + TCP_MIN_HEADER];
        data[0] = 0x45;
        data[3] = data.len() as u8;
        data[9] = IPPROTO_TCP;
        data[32] = 0x50;
        assert!(parse_ip_packet_detail(&data).is_some());
        for n in 0..data.len() {
            assert!(parse_ip_packet_detail(&data[..n]).is_none());
        }
        data[7] = 1;
        assert!(parse_ip_packet_detail(&data).is_none());
        data[7] = 0;
        data[32] = 0x40;
        assert!(parse_ip_packet_detail(&data).is_none());
        data[9] = IPPROTO_UDP;
        data[25] = 21;
        assert!(parse_ip_packet_detail(&data).is_none());
        data[6] = 0x20;
        assert!(parse_ip_packet_detail(&data).unwrap().payload.is_empty());
    }
}
