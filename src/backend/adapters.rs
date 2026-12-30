//! Windows 网络适配器（网卡）画像表、系统代理检测与流量路由分类引擎。
//!
//! 职责：
//! 1. 通过 `GetIfTable2` + `GetAdaptersAddresses` 枚举全部本机网卡，精确区分物理以太网、Wi-Fi、
//!    蜂窝热点、TUN/VPN 虚拟隧道、WSL/Hyper-V 虚拟交换机与回环接口。
//! 2. 通过 `GetNetworkConnectivityHint` 读取系统“按流量计费连接（Metered）”状态。
//! 3. 读取 Windows 系统代理注册表，并结合监听端口进程与首包特征判定本地代理流量。
//! 4. 提供无锁查询的 `AdapterCatalog` 快照，支持热路径 `O(1)` 网卡索引解析与降级模式路由反查。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    GetAdaptersAddresses, GetBestInterfaceEx, GetIfTable2, GetNetworkConnectivityHint,
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_PPP, IF_TYPE_PROP_VIRTUAL,
    IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, IF_TYPE_WWANPP, IF_TYPE_WWANPP2,
    IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusUp, NdisPhysicalMedium802_3, NdisPhysicalMediumNative802_11,
    NdisPhysicalMediumWirelessLan, NdisPhysicalMediumWirelessWan,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, IN_ADDR, IN6_ADDR, NL_NETWORK_CONNECTIVITY_HINT, SOCKADDR,
    SOCKADDR_IN, SOCKADDR_IN6,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::core::{PCWSTR, w};

use crate::types::{AdapterInfo, AdapterKind, TrafficRoute};

/// 软件名称是可维护的识别数据，协议和网卡属性仍由 Windows 提供。
#[derive(serde::Deserialize, Default)]
struct NetworkSignatures {
    proxy_processes: HashSet<String>,
    tunnel_keywords: Vec<String>,
    virtual_keywords: Vec<String>,
}

const SIGNATURES: &str = include_str!("../../assets/network-signatures.json");

fn signatures() -> &'static NetworkSignatures {
    static DATA: std::sync::OnceLock<NetworkSignatures> = std::sync::OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(SIGNATURES).unwrap_or_else(|err| {
            tracing::error!("网卡识别数据不可用: {err}");
            NetworkSignatures::default()
        })
    })
}

/// 网卡详细记录（含前缀掩码用于精确判定同子网 LAN）。
#[derive(Debug, Clone)]
pub struct AdapterRecord {
    pub info: AdapterInfo,
    pub ipv4_addrs: Vec<(Ipv4Addr, u8)>,
    pub ipv6_addrs: Vec<Ipv6Addr>,
}

/// 网卡与系统代理状态的只读快照（每数秒在锁外刷新一次并原子替换）。
#[derive(Debug, Clone, Default)]
pub struct AdapterCatalog {
    pub by_index: HashMap<u32, AdapterRecord>,
    pub ip_to_index: HashMap<IpAddr, u32>,
    pub is_metered: bool,
    pub system_proxy_display: Option<String>,
    pub system_proxy_endpoints: HashSet<SocketAddr>,
    pub has_tun_adapter: bool,
}

impl AdapterCatalog {
    /// 扫描当前系统的网卡、IP 前缀、计费状态与系统代理配置。
    pub fn refresh() -> Self {
        let mut by_index = query_if_table();
        let addr_map = query_adapter_ips();

        let mut ip_to_index = HashMap::new();
        for (if_idx, (v4s, v6s)) in addr_map {
            if let Some(rec) = by_index.get_mut(&if_idx) {
                for &(ip, prefix) in &v4s {
                    rec.ipv4_addrs.push((ip, prefix));
                    rec.info.ipv4.push(ip.to_string());
                    ip_to_index.insert(IpAddr::V4(ip), if_idx);
                }
                for &ip6 in &v6s {
                    rec.ipv6_addrs.push(ip6);
                    ip_to_index.insert(IpAddr::V6(ip6), if_idx);
                }
            }
        }

        let has_tun_adapter = by_index
            .values()
            .any(|r| r.info.kind == AdapterKind::TunVpn && r.info.is_up);
        let is_metered = query_is_metered();
        let (system_proxy_display, system_proxy_endpoints) = query_system_proxy();

        Self {
            by_index,
            ip_to_index,
            is_metered,
            system_proxy_display,
            system_proxy_endpoints,
            has_tun_adapter,
        }
    }

    pub fn adapter_name_and_kind(&self, if_idx: u32) -> (String, AdapterKind) {
        if let Some(rec) = self.by_index.get(&if_idx) {
            (rec.info.name.clone(), rec.info.kind)
        } else {
            (String::new(), AdapterKind::Other)
        }
    }

    /// 根据连接的本地/远端地址反推网卡索引（用于降级模式或尚未见到数据包的新连接）。
    pub fn resolve_if_idx(&self, local_ip: IpAddr, remote_ip: Option<IpAddr>) -> u32 {
        if local_ip.is_loopback() || remote_ip.is_some_and(|ip| ip.is_loopback()) {
            return self
                .by_index
                .values()
                .find(|r| r.info.kind == AdapterKind::Loopback)
                .map_or(0, |r| r.info.if_idx);
        }
        if !local_ip.is_unspecified()
            && let Some(&idx) = self.ip_to_index.get(&local_ip)
        {
            return idx;
        }
        if let Some(rem) = remote_ip
            && !rem.is_unspecified()
            && let Some(idx) = query_best_interface(rem)
        {
            return idx;
        }
        0
    }

    /// 判断目标远端地址是否属于当前系统代理配置端点。
    pub fn matches_system_proxy(&self, remote: SocketAddr) -> bool {
        if self.system_proxy_endpoints.contains(&remote) {
            return true;
        }
        // 兼容系统代理填 127.0.0.1:P 但客户端通过 [::1]:P 连接（或反向）的情况
        if remote.ip().is_loopback() {
            let alt = match remote.ip() {
                IpAddr::V4(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), remote.port()),
                IpAddr::V6(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), remote.port()),
            };
            return self.system_proxy_endpoints.contains(&alt);
        }
        false
    }

    /// 综合网卡类型、地址作用域、系统代理配置、监听端进程与协议嗅探结果，判定精确流量路由类型。
    pub fn classify_route(
        &self,
        if_idx: u32,
        local: SocketAddr,
        remote: SocketAddr,
        proxy_protocol_detected: bool,
        local_listener_exe: Option<&str>,
    ) -> (TrafficRoute, Option<String>) {
        // 1. 多播 / 广播（含 mDNS 224.0.0.251、SSDP 239.255.255.250）
        if is_multicast_or_broadcast(local.ip())
            || is_multicast_or_broadcast(remote.ip())
            || self.is_directed_broadcast(if_idx, remote.ip())
        {
            return (TrafficRoute::Multicast, None);
        }

        // 2. 明确的本地代理：命中系统代理端口 / 嗅探到 HTTP CONNECT 或 SOCKS5 / 对端是已知代理内核
        let listener_name = local_listener_exe.map(exe_basename);
        let listener_is_proxy = listener_name.as_deref().is_some_and(is_known_proxy_process);

        if proxy_protocol_detected || self.matches_system_proxy(remote) || listener_is_proxy {
            return (TrafficRoute::LocalProxy, listener_name);
        }

        // 3. 普通本机回环通信（非代理 IPC）
        if local.ip().is_loopback() || remote.ip().is_loopback() {
            return (TrafficRoute::Loopback, None);
        }

        // 4. TUN / VPN 虚拟网卡或 Fake-IP 网段（198.18.0.0/15）
        let adapter_kind = self
            .by_index
            .get(&if_idx)
            .map(|r| r.info.kind)
            .unwrap_or(AdapterKind::Other);
        if adapter_kind == AdapterKind::TunVpn || is_fake_ip_range(remote.ip()) {
            return (TrafficRoute::TunProxy, None);
        }

        // 5. 局域网私有地址 / 链路本地 / 同网卡子网
        if is_lan_ip(remote.ip()) || self.is_same_subnet(if_idx, remote.ip()) {
            return (TrafficRoute::Lan, None);
        }

        // 6. 其余走物理/常规网卡的公网单播地址
        (TrafficRoute::Direct, None)
    }

    /// 定向广播由实际前缀决定，末字节为 255 的地址也可能是合法主机。
    fn is_directed_broadcast(&self, if_idx: u32, target: IpAddr) -> bool {
        let IpAddr::V4(ip) = target else { return false };
        let bits = u32::from(ip);
        if bits & 3 != 3 {
            return false;
        }
        self.by_index.get(&if_idx).is_some_and(|adapter| {
            adapter.ipv4_addrs.iter().any(|&(address, prefix)| {
                (1..=30).contains(&prefix) && (u32::from(address) | (u32::MAX >> prefix)) == bits
            })
        })
    }

    fn is_same_subnet(&self, if_idx: u32, target: IpAddr) -> bool {
        let IpAddr::V4(t4) = target else {
            return false;
        };
        let Some(rec) = self.by_index.get(&if_idx) else {
            return false;
        };
        let t_bits = u32::from(t4);
        rec.ipv4_addrs.iter().any(|&(addr, prefix)| {
            if prefix == 0 || prefix > 32 {
                return false;
            }
            let mask = if prefix == 32 {
                u32::MAX
            } else {
                !((1u32 << (32 - prefix)) - 1)
            };
            (u32::from(addr) & mask) == (t_bits & mask)
        })
    }
}

/// 判断给定程序名（小写 basename 或完整路径）是否属于常见代理客户端/内核。
pub fn is_known_proxy_process(exe_or_name: &str) -> bool {
    let base = exe_basename(exe_or_name).to_ascii_lowercase();
    signatures().proxy_processes.contains(base.as_str())
}

fn exe_basename(exe_path: &str) -> String {
    std::path::Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| exe_path.to_string())
}

/// 判断是否为多播或广播 IP 地址。
pub fn is_multicast_or_broadcast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_multicast() || v4.is_broadcast(),
        IpAddr::V6(v6) => v6.is_multicast(),
    }
}

/// 判断是否属于 RFC 2544 基准测试网段 `198.18.0.0/15`（Clash / sing-box Fake-IP 默认池）。
pub fn is_fake_ip_range(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            a == 198 && (b == 18 || b == 19)
        }
        IpAddr::V6(_) => false,
    }
}

/// 判断是否属于局域网私有 / 链路本地地址（不含 Fake-IP `198.18/15`）。
pub fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                // 100.64.0.0/10（CGNAT / 运营商内网 / Tailscale 等虚拟内网）
                || (a == 100 && (64..=127).contains(&b))
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_unspecified()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 Link-Local
        }
    }
}

/// 基于 `MIB_IF_ROW2` 综合分类网卡类型并校验真实硬件属性。
pub fn classify_adapter(
    if_type: u32,
    phys_medium: i32,
    hw_flag: bool,
    alias: &str,
    description: &str,
) -> (AdapterKind, bool) {
    if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
        return (AdapterKind::Loopback, false);
    }

    let combined = format!(
        "{} {}",
        alias.to_ascii_lowercase(),
        description.to_ascii_lowercase()
    );

    if if_type == IF_TYPE_TUNNEL
        || signatures()
            .tunnel_keywords
            .iter()
            .any(|kw| combined.contains(kw.as_str()))
        || (if_type == IF_TYPE_PPP && !hw_flag)
    {
        return (AdapterKind::TunVpn, false);
    }

    if signatures()
        .virtual_keywords
        .iter()
        .any(|kw| combined.contains(kw.as_str()))
    {
        return (AdapterKind::Virtual, false);
    }

    if if_type == IF_TYPE_IEEE80211
        || phys_medium == NdisPhysicalMediumWirelessLan.0
        || phys_medium == NdisPhysicalMediumNative802_11.0
    {
        return (AdapterKind::Wifi, hw_flag);
    }
    if if_type == IF_TYPE_WWANPP
        || if_type == IF_TYPE_WWANPP2
        || phys_medium == NdisPhysicalMediumWirelessWan.0
    {
        return (AdapterKind::Cellular, hw_flag);
    }
    if if_type == IF_TYPE_PROP_VIRTUAL {
        return (AdapterKind::TunVpn, false);
    }
    if if_type == IF_TYPE_ETHERNET_CSMACD || phys_medium == NdisPhysicalMedium802_3.0 {
        if hw_flag {
            return (AdapterKind::Ethernet, true);
        }
        return (AdapterKind::Virtual, false);
    }

    if hw_flag {
        (AdapterKind::Other, true)
    } else {
        (AdapterKind::Virtual, false)
    }
}

fn utf16_array_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn query_if_table() -> HashMap<u32, AdapterRecord> {
    let mut map: HashMap<u32, AdapterRecord> = HashMap::new();
    unsafe {
        let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table_ptr) != NO_ERROR || table_ptr.is_null() {
            return map;
        }
        // Table 是尾随变长数组，直接从系统分配的表地址取得首行地址。
        let rows: &[MIB_IF_ROW2] = std::slice::from_raw_parts(
            std::ptr::addr_of!((*table_ptr).Table).cast(),
            (*table_ptr).NumEntries as usize,
        );

        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let is_filter = (flags & 0x02) != 0;
            if is_filter || row.InterfaceIndex == 0 {
                continue;
            }
            let hw_flag = (flags & 0x01) != 0;
            let alias = utf16_array_to_string(&row.Alias);
            let description = utf16_array_to_string(&row.Description);
            let (kind, is_hardware) = classify_adapter(
                row.Type,
                row.PhysicalMediumType.0,
                hw_flag,
                &alias,
                &description,
            );
            let is_up = row.OperStatus == IfOperStatusUp;
            let tx = if row.TransmitLinkSpeed == u64::MAX {
                0
            } else {
                row.TransmitLinkSpeed
            };
            let rx = if row.ReceiveLinkSpeed == u64::MAX {
                0
            } else {
                row.ReceiveLinkSpeed
            };
            let name = if !alias.is_empty() {
                alias
            } else if !description.is_empty() {
                description.clone()
            } else {
                format!("NIC #{}", row.InterfaceIndex)
            };

            let rec = AdapterRecord {
                info: AdapterInfo {
                    if_idx: row.InterfaceIndex,
                    name,
                    description,
                    kind,
                    is_hardware,
                    is_up,
                    link_speed_bps: tx.max(rx),
                    ipv4: Vec::new(),
                    in_errors: row.InErrors,
                    out_errors: row.OutErrors,
                    in_discards: row.InDiscards,
                    out_discards: row.OutDiscards,
                    down_rate: 0,
                    up_rate: 0,
                },
                ipv4_addrs: Vec::new(),
                ipv6_addrs: Vec::new(),
            };

            // 若同 InterfaceIndex 存在多个子条目，优先保留活跃或非空描述的条目
            map.entry(row.InterfaceIndex)
                .and_modify(|existing| {
                    if !existing.info.is_up && rec.info.is_up {
                        *existing = rec.clone();
                    }
                })
                .or_insert(rec);
        }

        FreeMibTable(table_ptr as *const c_void);
    }
    map
}

type AdapterIpMap = HashMap<u32, (Vec<(Ipv4Addr, u8)>, Vec<Ipv6Addr>)>;

fn query_adapter_ips() -> AdapterIpMap {
    let mut out: AdapterIpMap = HashMap::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    unsafe {
        let mut size: u32 = 16 * 1024;
        let mut buf = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
        let mut ret = GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if ret == ERROR_BUFFER_OVERFLOW.0 && size > 0 {
            buf.resize((size as usize).div_ceil(size_of::<u64>()), 0);
            ret = GetAdaptersAddresses(
                AF_UNSPEC.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
        }
        if ret != 0 {
            return out;
        }

        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let adapter = &*cur;
            let if_idx = adapter.Anonymous1.Anonymous.IfIndex;
            let if_idx6 = adapter.Ipv6IfIndex;
            let mut ua = adapter.FirstUnicastAddress;
            while !ua.is_null() {
                let item = &*ua;
                let sa_ptr = item.Address.lpSockaddr;
                if !sa_ptr.is_null() {
                    let family = (*sa_ptr).sa_family;
                    if family == AF_INET {
                        let sin = &*(sa_ptr as *const SOCKADDR_IN);
                        let ip = Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes());
                        let target_idx = if if_idx != 0 { if_idx } else { if_idx6 };
                        if target_idx != 0 {
                            out.entry(target_idx)
                                .or_default()
                                .0
                                .push((ip, item.OnLinkPrefixLength));
                        }
                    } else if family == AF_INET6 {
                        let sin6 = &*(sa_ptr as *const SOCKADDR_IN6);
                        let ip6 = Ipv6Addr::from(sin6.sin6_addr.u.Byte);
                        let target_idx = if if_idx6 != 0 { if_idx6 } else { if_idx };
                        if target_idx != 0 {
                            out.entry(target_idx).or_default().1.push(ip6);
                        }
                    }
                }
                ua = item.Next;
            }
            cur = adapter.Next;
        }
    }
    out
}

fn query_best_interface(remote_ip: IpAddr) -> Option<u32> {
    unsafe {
        let mut best_idx: u32 = 0;
        let ret = match remote_ip {
            IpAddr::V4(v4) => {
                let mut sin = SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: 0,
                    sin_addr: IN_ADDR::default(),
                    sin_zero: [0; 8],
                };
                sin.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.octets());
                GetBestInterfaceEx(&sin as *const _ as *const SOCKADDR, &mut best_idx)
            }
            IpAddr::V6(v6) => {
                let mut sin6 = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_port: 0,
                    sin6_flowinfo: 0,
                    sin6_addr: IN6_ADDR::default(),
                    Anonymous: Default::default(),
                };
                sin6.sin6_addr.u.Byte = v6.octets();
                GetBestInterfaceEx(&sin6 as *const _ as *const SOCKADDR, &mut best_idx)
            }
        };
        if ret == 0 && best_idx != 0 {
            Some(best_idx)
        } else {
            None
        }
    }
}

fn query_is_metered() -> bool {
    unsafe {
        let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
        if GetNetworkConnectivityHint(&mut hint) != NO_ERROR {
            return false;
        }
        // NetworkConnectivityCostHintFixed = 2, Variable = 3
        hint.ConnectivityCost.0 >= 2
            || hint.ApproachingDataLimit
            || hint.OverDataLimit
            || hint.Roaming
    }
}

/// 读取当前用户的 Windows 系统代理配置（Internet Settings 注册表）。
fn query_system_proxy() -> (Option<String>, HashSet<SocketAddr>) {
    let mut endpoints = HashSet::new();
    let mut display = None;
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_err() {
            return (display, endpoints);
        }

        let enabled = read_reg_dword(hkey, w!("ProxyEnable")).unwrap_or(0) != 0;
        if enabled && let Some(raw) = read_reg_string(hkey, w!("ProxyServer")) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                endpoints = parse_proxy_server_str(trimmed);
                display = Some(trimmed.to_string());
            }
        }
        let _ = RegCloseKey(hkey);
    }
    (display, endpoints)
}

unsafe fn read_reg_dword(hkey: HKEY, name: PCWSTR) -> Option<u32> {
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let mut typ = REG_VALUE_TYPE::default();
    let res = unsafe {
        RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut typ),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    if res.is_ok() && typ == REG_DWORD {
        Some(val)
    } else {
        None
    }
}

unsafe fn read_reg_string(hkey: HKEY, name: PCWSTR) -> Option<String> {
    let mut size = 0u32;
    let mut typ = REG_VALUE_TYPE::default();
    let res = unsafe { RegQueryValueExW(hkey, name, None, Some(&mut typ), None, Some(&mut size)) };
    if res.is_err() || size < 2 || typ != REG_SZ {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let res2 = unsafe {
        RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
    };
    if res2.is_err() {
        return None;
    }
    Some(utf16_array_to_string(&buf))
}

/// 解析 Windows `ProxyServer` 字符串为代理 SocketAddr 集合。
///
/// 支持 `127.0.0.1:7890`、`http://127.0.0.1:7890`、`http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891`。
pub fn parse_proxy_server_str(raw: &str) -> HashSet<SocketAddr> {
    let mut out = HashSet::new();
    for part in raw.split(';') {
        let mut s = part.trim();
        if let Some((_, rhs)) = s.split_once('=') {
            s = rhs.trim();
        }
        if let Some((_, rhs)) = s.split_once("://") {
            s = rhs.trim();
        }
        if let Some((host_port, _)) = s.split_once('/') {
            s = host_port.trim();
        }
        if let Ok(sa) = s.parse::<SocketAddr>() {
            out.insert(sa);
            continue;
        }
        // 支持 localhost:7890
        if let Some((host, port_s)) = s.rsplit_once(':')
            && host.eq_ignore_ascii_case("localhost")
            && let Ok(port) = port_s.parse::<u16>()
        {
            out.insert(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
            out.insert(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_network_signatures_are_valid() {
        let data: NetworkSignatures = serde_json::from_str(SIGNATURES).unwrap();
        assert!(!data.proxy_processes.is_empty());
        assert!(!data.tunnel_keywords.is_empty() && !data.virtual_keywords.is_empty());
        for value in data
            .proxy_processes
            .iter()
            .chain(&data.tunnel_keywords)
            .chain(&data.virtual_keywords)
        {
            assert!(!value.trim().is_empty());
            assert_eq!(value, &value.to_ascii_lowercase());
        }
    }

    #[test]
    fn parses_windows_proxy_server_formats() {
        let a = parse_proxy_server_str("127.0.0.1:7890");
        assert!(a.contains(&"127.0.0.1:7890".parse().unwrap()));

        let b =
            parse_proxy_server_str("http=127.0.0.1:7890;https=127.0.0.1:7890;socks=localhost:7891");
        assert!(b.contains(&"127.0.0.1:7890".parse().unwrap()));
        assert!(b.contains(&"127.0.0.1:7891".parse().unwrap()));
        assert!(b.contains(&"[::1]:7891".parse().unwrap()));
    }

    #[test]
    fn classifies_adapters_accurately() {
        assert_eq!(
            classify_adapter(IF_TYPE_IEEE80211, 9, true, "WLAN", "Intel Wi-Fi 6E AX211"),
            (AdapterKind::Wifi, true)
        );
        assert_eq!(
            classify_adapter(
                IF_TYPE_ETHERNET_CSMACD,
                14,
                true,
                "以太网",
                "Realtek PCIe GbE"
            ),
            (AdapterKind::Ethernet, true)
        );
        assert_eq!(
            classify_adapter(
                IF_TYPE_PROP_VIRTUAL,
                0,
                false,
                "Meta",
                "Wintun Userspace Tunnel"
            ),
            (AdapterKind::TunVpn, false)
        );
        assert_eq!(
            classify_adapter(
                IF_TYPE_ETHERNET_CSMACD,
                14,
                false,
                "vEthernet (WSL)",
                "Hyper-V Virtual Ethernet Adapter"
            ),
            (AdapterKind::Virtual, false)
        );
    }

    #[test]
    fn directed_broadcast_uses_the_real_prefix() {
        let mut catalog = AdapterCatalog::default();
        catalog.by_index.insert(
            4,
            AdapterRecord {
                info: AdapterInfo::default(),
                ipv4_addrs: vec![
                    (Ipv4Addr::new(192, 168, 0, 2), 23),
                    (Ipv4Addr::new(10, 0, 0, 1), 26),
                ],
                ipv6_addrs: Vec::new(),
            },
        );
        let host = "192.168.0.255".parse().unwrap();
        assert!(!is_multicast_or_broadcast(host));
        assert!(!catalog.is_directed_broadcast(4, host));
        assert!(catalog.is_directed_broadcast(4, "192.168.1.255".parse().unwrap()));
        assert!(catalog.is_directed_broadcast(4, "10.0.0.63".parse().unwrap()));
        assert!(!catalog.is_directed_broadcast(5, "10.0.0.63".parse().unwrap()));
    }

    #[test]
    fn distinguishes_fake_ip_lan_multicast_and_direct() {
        assert!(is_fake_ip_range(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 5))));
        assert!(!is_fake_ip_range(IpAddr::V4(Ipv4Addr::new(198, 20, 0, 1))));
        assert!(is_lan_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(is_lan_ip(IpAddr::V4(Ipv4Addr::new(172, 17, 112, 113))));
        assert!(is_multicast_or_broadcast(IpAddr::V4(Ipv4Addr::new(
            224, 0, 0, 251
        ))));
        assert!(!is_lan_ip(IpAddr::V4(Ipv4Addr::new(140, 82, 114, 4))));
    }
}
