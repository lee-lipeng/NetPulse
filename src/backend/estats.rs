//! 按需采集 Windows 内核 TCP 扩展统计（`GetPerTcpConnectionEStats` / `GetPerTcp6ConnectionEStats`）
//! 与单连接 TCB 强制终止（`SetTcpEntry`）。
//!
//! 设计约束：
//! - 仅在用户展开底部详情面板时，对**当前选中程序的活跃 TCP 连接**按需开启并采样，
//!   平时后台保持零额外内核调用开销。

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};

use windows::Win32::NetworkManagement::IpHelper::{
    GetPerTcp6ConnectionEStats, GetPerTcpConnectionEStats, MIB_TCP_STATE_DELETE_TCB,
    MIB_TCP_STATE_ESTAB, MIB_TCP6ROW, MIB_TCPROW_LH, SetPerTcp6ConnectionEStats,
    SetPerTcpConnectionEStats, SetTcpEntry, TCP_ESTATS_DATA_ROD_v0, TCP_ESTATS_DATA_RW_v0,
    TCP_ESTATS_PATH_ROD_v0, TCP_ESTATS_PATH_RW_v0, TcpConnectionEstatsData,
    TcpConnectionEstatsPath,
};
use windows::Win32::Networking::WinSock::IN6_ADDR;

const MAX_ESTATS_CONNS_PER_TICK: usize = 64;
const MAX_ENABLED_CACHE: usize = 512;

/// 单条 TCP 连接的实时质量诊断结果。
#[derive(Debug, Clone, Copy, Default)]
pub struct TcpQuality {
    pub rtt_ms: Option<u32>,
    pub min_rtt_ms: Option<u32>,
    pub retrans_pkts: u32,
    pub retrans_pct: Option<f32>,
}

/// 按需管理的 TCP EStats 采集器（由 aggregator 单线程持有，无锁）。
#[derive(Default)]
pub struct EstatsTracker {
    enabled_v4: HashSet<(SocketAddr, SocketAddr)>,
    enabled_v6: HashSet<(SocketAddr, SocketAddr)>,
}

impl EstatsTracker {
    /// 对指定的一批 ESTABLISHED TCP 连接采样平滑 RTT、最小 RTT 与重传统计。
    pub fn sample_connections(
        &mut self,
        conns: &[(SocketAddr, SocketAddr)],
    ) -> HashMap<(SocketAddr, SocketAddr), TcpQuality> {
        let mut out = HashMap::new();
        if conns.is_empty() {
            return out;
        }
        if self.enabled_v4.len() > MAX_ENABLED_CACHE {
            self.enabled_v4.clear();
        }
        if self.enabled_v6.len() > MAX_ENABLED_CACHE {
            self.enabled_v6.clear();
        }

        for &(local, remote) in conns.iter().take(MAX_ESTATS_CONNS_PER_TICK) {
            let quality = match (local.ip(), remote.ip()) {
                (IpAddr::V4(_), IpAddr::V4(_)) => self.sample_v4(local, remote),
                (IpAddr::V6(_), IpAddr::V6(_)) => self.sample_v6(local, remote),
                _ => None,
            };
            if let Some(q) = quality {
                out.insert((local, remote), q);
            }
        }
        out
    }

    fn sample_v4(&mut self, local: SocketAddr, remote: SocketAddr) -> Option<TcpQuality> {
        let row = make_v4_row(local, remote, MIB_TCP_STATE_ESTAB.0 as u32)?;
        let key = (local, remote);

        unsafe {
            if !self.enabled_v4.contains(&key) {
                let path_rw = TCP_ESTATS_PATH_RW_v0 {
                    EnableCollection: true,
                };
                let data_rw = TCP_ESTATS_DATA_RW_v0 {
                    EnableCollection: true,
                };
                let r1 = SetPerTcpConnectionEStats(
                    &row,
                    TcpConnectionEstatsPath,
                    as_bytes(&path_rw),
                    0,
                    0,
                );
                let _ = SetPerTcpConnectionEStats(
                    &row,
                    TcpConnectionEstatsData,
                    as_bytes(&data_rw),
                    0,
                    0,
                );
                if r1 != 0 {
                    return None;
                }
                self.enabled_v4.insert(key);
            }

            let mut path_rod = TCP_ESTATS_PATH_ROD_v0::default();
            let r_path = GetPerTcpConnectionEStats(
                &row,
                TcpConnectionEstatsPath,
                None,
                0,
                None,
                0,
                Some(as_bytes_mut(&mut path_rod)),
                0,
            );
            if r_path != 0 {
                self.enabled_v4.remove(&key);
                return None;
            }

            let mut data_rod = TCP_ESTATS_DATA_ROD_v0::default();
            let r_data = GetPerTcpConnectionEStats(
                &row,
                TcpConnectionEstatsData,
                None,
                0,
                None,
                0,
                Some(as_bytes_mut(&mut data_rod)),
                0,
            );
            let segs_out = if r_data == 0 {
                data_rod.SegsOut.max(data_rod.DataSegsOut)
            } else {
                0
            };

            Some(build_quality(&path_rod, segs_out))
        }
    }

    fn sample_v6(&mut self, local: SocketAddr, remote: SocketAddr) -> Option<TcpQuality> {
        let row = make_v6_row(local, remote)?;
        let key = (local, remote);

        unsafe {
            if !self.enabled_v6.contains(&key) {
                let path_rw = TCP_ESTATS_PATH_RW_v0 {
                    EnableCollection: true,
                };
                let data_rw = TCP_ESTATS_DATA_RW_v0 {
                    EnableCollection: true,
                };
                let r1 = SetPerTcp6ConnectionEStats(
                    &row,
                    TcpConnectionEstatsPath,
                    as_bytes(&path_rw),
                    0,
                    0,
                );
                let _ = SetPerTcp6ConnectionEStats(
                    &row,
                    TcpConnectionEstatsData,
                    as_bytes(&data_rw),
                    0,
                    0,
                );
                if r1 != 0 {
                    return None;
                }
                self.enabled_v6.insert(key);
            }

            let mut path_rod = TCP_ESTATS_PATH_ROD_v0::default();
            let r_path = GetPerTcp6ConnectionEStats(
                &row,
                TcpConnectionEstatsPath,
                None,
                0,
                None,
                0,
                Some(as_bytes_mut(&mut path_rod)),
                0,
            );
            if r_path != 0 {
                self.enabled_v6.remove(&key);
                return None;
            }

            let mut data_rod = TCP_ESTATS_DATA_ROD_v0::default();
            let r_data = GetPerTcp6ConnectionEStats(
                &row,
                TcpConnectionEstatsData,
                None,
                0,
                None,
                0,
                Some(as_bytes_mut(&mut data_rod)),
                0,
            );
            let segs_out = if r_data == 0 {
                data_rod.SegsOut.max(data_rod.DataSegsOut)
            } else {
                0
            };

            Some(build_quality(&path_rod, segs_out))
        }
    }
}

/// 通过 Win32 `SetTcpEntry(MIB_TCP_STATE_DELETE_TCB)` 直接销毁本机 IPv4 TCP 连接控制块。
pub fn delete_tcp_v4_connection(local: SocketAddr, remote: SocketAddr) -> bool {
    let Some(row) = make_v4_row(local, remote, MIB_TCP_STATE_DELETE_TCB.0 as u32) else {
        return false;
    };
    unsafe { SetTcpEntry(&row) == 0 }
}

fn build_quality(path: &TCP_ESTATS_PATH_ROD_v0, segs_out: u64) -> TcpQuality {
    let valid_rtt = |v: u32| -> Option<u32> {
        if v > 0 && v < 60_000 { Some(v) } else { None }
    };
    let rtt_ms = valid_rtt(path.SmoothedRtt).or_else(|| valid_rtt(path.SampleRtt));
    let min_rtt_ms = valid_rtt(path.MinRtt);
    let retrans_pkts = path.PktsRetrans;
    let retrans_pct = if segs_out > 0 {
        Some(((retrans_pkts as f64 / segs_out as f64) * 100.0).min(100.0) as f32)
    } else if retrans_pkts > 0 {
        Some(100.0)
    } else {
        None
    };

    TcpQuality {
        rtt_ms,
        min_rtt_ms,
        retrans_pkts,
        retrans_pct,
    }
}

fn port_to_dword(port: u16) -> u32 {
    let be = port.to_be_bytes();
    u32::from_le_bytes([be[0], be[1], 0, 0])
}

fn make_v4_row(local: SocketAddr, remote: SocketAddr, state: u32) -> Option<MIB_TCPROW_LH> {
    let (IpAddr::V4(l4), IpAddr::V4(r4)) = (local.ip(), remote.ip()) else {
        return None;
    };
    let mut row = MIB_TCPROW_LH::default();
    row.Anonymous.dwState = state;
    row.dwLocalAddr = u32::from_ne_bytes(l4.octets());
    row.dwLocalPort = port_to_dword(local.port());
    row.dwRemoteAddr = u32::from_ne_bytes(r4.octets());
    row.dwRemotePort = port_to_dword(remote.port());
    Some(row)
}

fn make_v6_row(local: SocketAddr, remote: SocketAddr) -> Option<MIB_TCP6ROW> {
    let (IpAddr::V6(l6), IpAddr::V6(r6)) = (local.ip(), remote.ip()) else {
        return None;
    };
    let mut local_addr = IN6_ADDR::default();
    local_addr.u.Byte = l6.octets();
    let mut remote_addr = IN6_ADDR::default();
    remote_addr.u.Byte = r6.octets();
    Some(MIB_TCP6ROW {
        State: MIB_TCP_STATE_ESTAB,
        LocalAddr: local_addr,
        dwLocalPort: port_to_dword(local.port()),
        RemoteAddr: remote_addr,
        dwRemotePort: port_to_dword(remote.port()),
        ..Default::default()
    })
}

unsafe fn as_bytes<T>(v: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v as *const T as *const u8, std::mem::size_of::<T>()) }
}

unsafe fn as_bytes_mut<T>(v: &mut T) -> &mut [u8] {
    unsafe {
        std::slice::from_raw_parts_mut(v as *mut T as *mut u8, std::mem::size_of::<T>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_dword_roundtrips_with_sockets_module() {
        assert_eq!(port_to_dword(443), 0x0000_BB01);
        assert_eq!(port_to_dword(80), 0x0000_5000);
    }
}
