//! Win32 内核 Socket 表查询（IPv4/IPv6 TCP & UDP）与 PID 可执行文件路径解析。
//!
//! 所有 Win32 系统调用都在不持有流表锁的情况下完成，避免阻塞数据包捕获热路径。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, GetOwnerModuleFromTcp6Entry,
    GetOwnerModuleFromTcpEntry, GetOwnerModuleFromUdp6Entry, GetOwnerModuleFromUdpEntry,
    MIB_TCP6ROW_OWNER_MODULE, MIB_TCP6TABLE_OWNER_MODULE, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_OWNER_MODULE, MIB_TCPTABLE_OWNER_MODULE, MIB_TCPTABLE_OWNER_PID,
    MIB_UDP6ROW_OWNER_MODULE, MIB_UDP6TABLE_OWNER_MODULE, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_MODULE, MIB_UDPTABLE_OWNER_MODULE, MIB_UDPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_MODULE_ALL, TCP_TABLE_OWNER_PID_ALL, TCPIP_OWNER_MODULE_BASIC_INFO,
    TCPIP_OWNER_MODULE_INFO_BASIC, UDP_TABLE_OWNER_MODULE, UDP_TABLE_OWNER_PID,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use super::app_meta::query_process_cmdline;
use crate::i18n::{Lang, Tr};
use crate::types::TcpConnState;

pub const IPPROTO_TCP: u8 = 6;
pub const IPPROTO_UDP: u8 = 17;

/// 内核系统进程合成键（PID 4）。
pub const SYSTEM_EXE: &str = "::system";
/// 未能归属到具体进程的流量合成键（不参与限速）。
pub const UNKNOWN_EXE: &str = "::unknown";

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const NO_ERROR: u32 = 0;

/// 判断该路径是否允许进行限速/阻断（未归属流量永远不限速，防止误伤底层包）。
pub fn is_controllable(exe_path: &str) -> bool {
    exe_path != UNKNOWN_EXE && !exe_path.is_empty()
}

/// 根据程序键生成可读显示名称。
pub fn display_name(exe_path: &str) -> String {
    display_name_in(exe_path, Lang::current())
}

pub fn display_name_in(exe_path: &str, lang: Lang) -> String {
    if exe_path == SYSTEM_EXE {
        return Tr::SyntheticSystem.text_in(lang).to_string();
    }
    if exe_path == UNKNOWN_EXE {
        return Tr::SyntheticUnknown.text_in(lang).to_string();
    }
    if exe_path.starts_with("pid:") {
        return exe_path.to_uppercase();
    }
    std::path::Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| exe_path.to_string())
}

/// Socket 表中的单条记录。
pub struct SocketTableRow {
    pub protocol: u8,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub pid: u32,
    pub tcp_state: TcpConnState,
    /// 若归属 Windows 系统服务宿主（如 svchost.exe），记录具体服务名（如 wuauserv）。
    pub service_name: Option<String>,
}

/// 一次无锁 Socket 表扫描快照。
pub struct SocketSnapshot {
    pub rows: Vec<SocketTableRow>,
    pub resolved: Vec<(u32, Option<String>)>,
    pub cmdlines: Vec<(u32, Option<String>)>,
    /// 本机监听端口反查表：`(protocol, local_port) -> (pid, exe_path)`（TCP LISTEN 优先）。
    pub listeners: HashMap<(u8, u16), (u32, String)>,
    pub complete: bool,
}

/// 读取系统全部 IPv4/IPv6 TCP 与 UDP 端口归属表（含服务名与 TCP 状态），并解析新出现的 PID 路径与命令行。
///
/// 复用调用方已缓存的 `known_pids` 路径，避免对已解析的 LISTEN 端口每 2 秒重复 `OpenProcess`。
pub fn query_socket_tables(known_pids: &HashMap<u32, Option<String>>) -> SocketSnapshot {
    let mut rows = Vec::new();
    let mut complete = true;
    let mut scratch = Vec::with_capacity(512);

    for (proto, res, label) in [
        (IPPROTO_TCP, query_tcp_table(AF_INET, &mut scratch), "IPv4 TCP"),
        (IPPROTO_TCP, query_tcp_table(AF_INET6, &mut scratch), "IPv6 TCP"),
        (IPPROTO_UDP, query_udp_table(AF_INET, &mut scratch), "IPv4 UDP"),
        (IPPROTO_UDP, query_udp_table(AF_INET6, &mut scratch), "IPv6 UDP"),
    ] {
        match res {
            Ok(found) => rows.extend(found.into_iter().map(|r| SocketTableRow {
                protocol: proto,
                local: r.local,
                remote: r.remote,
                pid: r.owning_pid,
                tcp_state: r.tcp_state,
                service_name: r.service_name,
            })),
            Err(e) => {
                tracing::debug!("{label} table query failed: {e}");
                complete = false;
            }
        }
    }

    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    let mut cmdlines = Vec::new();
    let mut local_path_cache: HashMap<u32, Option<String>> = HashMap::new();

    for row in &rows {
        if !known_pids.contains_key(&row.pid) && seen.insert(row.pid) {
            let path = resolve_pid_path(row.pid);
            local_path_cache.insert(row.pid, path.clone());
            resolved.push((row.pid, path));
            cmdlines.push((row.pid, query_process_cmdline(row.pid)));
        }
    }

    // 收集本机 TCP LISTEN 端口及其监听进程路径，供本地代理流量归因反查
    let mut listeners: HashMap<(u8, u16), (u32, String)> = HashMap::new();
    for row in &rows {
        if row.protocol == IPPROTO_TCP
            && row.tcp_state == TcpConnState::Listen
            && row.local.port() != 0
            && row.pid != 0
        {
            let exe = if let Some(cached) = known_pids.get(&row.pid) {
                cached.clone()
            } else if let Some(cached) = local_path_cache.get(&row.pid) {
                cached.clone()
            } else {
                let p = resolve_pid_path(row.pid);
                local_path_cache.insert(row.pid, p.clone());
                p
            };
            if let Some(exe) = exe {
                listeners.insert((IPPROTO_TCP, row.local.port()), (row.pid, exe));
            }
        }
    }

    SocketSnapshot {
        rows,
        resolved,
        cmdlines,
        listeners,
        complete,
    }
}

/// 将 PID 解析为小写完整路径（PID 0 忽略，PID 4 归系统，无法打开则退化为 `pid:<n>`）。
pub fn resolve_pid_path(pid: u32) -> Option<String> {
    if pid == 0 {
        None
    } else if pid == 4 {
        Some(SYSTEM_EXE.to_string())
    } else {
        Some(query_image_path(pid).unwrap_or_else(|| format!("pid:{pid}")))
    }
}

fn query_image_path(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        if size == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..size as usize]).to_lowercase())
    }
}

struct RawRow {
    local: SocketAddr,
    remote: Option<SocketAddr>,
    owning_pid: u32,
    tcp_state: TcpConnState,
    service_name: Option<String>,
}

fn port_from_dword(dw: u32) -> u16 {
    let b0 = (dw & 0xff) as u8;
    let b1 = ((dw >> 8) & 0xff) as u8;
    u16::from_be_bytes([b0, b1])
}

/// 从 `TCPIP_OWNER_MODULE_BASIC_INFO` 缓冲区解析 Windows 系统服务短名（过滤普通 `.exe` 名称）。
unsafe fn extract_service_from_module_buf(buf: &[u8]) -> Option<String> {
    if buf.len() < std::mem::size_of::<TCPIP_OWNER_MODULE_BASIC_INFO>() {
        return None;
    }
    let info = unsafe { &*(buf.as_ptr() as *const TCPIP_OWNER_MODULE_BASIC_INFO) };
    if info.pModuleName.is_null() {
        return None;
    }
    let name = unsafe { info.pModuleName.to_string().ok()? };
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.to_ascii_lowercase().ends_with(".exe")
        || trimmed.eq_ignore_ascii_case("system")
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn resolve_tcp_v4_service(row: &MIB_TCPROW_OWNER_MODULE, buf: &mut Vec<u8>) -> Option<String> {
    if row.OwningModuleInfo[0] == 0 {
        return None;
    }
    unsafe {
        let mut size = 0u32;
        let _ = GetOwnerModuleFromTcpEntry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            std::ptr::null_mut(),
            &mut size,
        );
        if size == 0 || size > 16 * 1024 {
            return None;
        }
        buf.resize(size as usize, 0);
        let ret = GetOwnerModuleFromTcpEntry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        );
        if ret != NO_ERROR {
            return None;
        }
        extract_service_from_module_buf(&buf[..size as usize])
    }
}

fn resolve_tcp_v6_service(row: &MIB_TCP6ROW_OWNER_MODULE, buf: &mut Vec<u8>) -> Option<String> {
    if row.OwningModuleInfo[0] == 0 {
        return None;
    }
    unsafe {
        let mut size = 0u32;
        let _ = GetOwnerModuleFromTcp6Entry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            std::ptr::null_mut(),
            &mut size,
        );
        if size == 0 || size > 16 * 1024 {
            return None;
        }
        buf.resize(size as usize, 0);
        let ret = GetOwnerModuleFromTcp6Entry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        );
        if ret != NO_ERROR {
            return None;
        }
        extract_service_from_module_buf(&buf[..size as usize])
    }
}

fn resolve_udp_v4_service(row: &MIB_UDPROW_OWNER_MODULE, buf: &mut Vec<u8>) -> Option<String> {
    if row.OwningModuleInfo[0] == 0 {
        return None;
    }
    unsafe {
        let mut size = 0u32;
        let _ = GetOwnerModuleFromUdpEntry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            std::ptr::null_mut(),
            &mut size,
        );
        if size == 0 || size > 16 * 1024 {
            return None;
        }
        buf.resize(size as usize, 0);
        let ret = GetOwnerModuleFromUdpEntry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        );
        if ret != NO_ERROR {
            return None;
        }
        extract_service_from_module_buf(&buf[..size as usize])
    }
}

fn resolve_udp_v6_service(row: &MIB_UDP6ROW_OWNER_MODULE, buf: &mut Vec<u8>) -> Option<String> {
    if row.OwningModuleInfo[0] == 0 {
        return None;
    }
    unsafe {
        let mut size = 0u32;
        let _ = GetOwnerModuleFromUdp6Entry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            std::ptr::null_mut(),
            &mut size,
        );
        if size == 0 || size > 16 * 1024 {
            return None;
        }
        buf.resize(size as usize, 0);
        let ret = GetOwnerModuleFromUdp6Entry(
            row,
            TCPIP_OWNER_MODULE_INFO_BASIC,
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        );
        if ret != NO_ERROR {
            return None;
        }
        extract_service_from_module_buf(&buf[..size as usize])
    }
}

fn query_tcp_table(family: u32, scratch: &mut Vec<u8>) -> anyhow::Result<Vec<RawRow>> {
    // 优先使用 OWNER_MODULE 表以精准拆解 svchost.exe 等宿主进程的具体服务名
    if let Ok(rows) = query_tcp_table_owner_module(family, scratch) {
        return Ok(rows);
    }
    query_tcp_table_owner_pid(family)
}

fn query_tcp_table_owner_module(family: u32, scratch: &mut Vec<u8>) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let mut size: u32 = 0;
        GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_MODULE_ALL, 0);
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            family,
            TCP_TABLE_OWNER_MODULE_ALL,
            0,
        );
        if ret != NO_ERROR {
            anyhow::bail!("GetExtendedTcpTable(OWNER_MODULE, {family}) failed: {ret}");
        }

        if family == AF_INET {
            let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_MODULE);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: Some(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes())),
                        port_from_dword(r.dwRemotePort),
                    )),
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::from_mib(r.dwState),
                    service_name: resolve_tcp_v4_service(r, scratch),
                })
                .collect())
        } else {
            let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_MODULE);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: Some(SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucRemoteAddr)),
                        port_from_dword(r.dwRemotePort),
                    )),
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::from_mib(r.dwState),
                    service_name: resolve_tcp_v6_service(r, scratch),
                })
                .collect())
        }
    }
}

fn query_tcp_table_owner_pid(family: u32) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let mut size: u32 = 0;
        GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_ALL, 0);
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            family,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if ret != NO_ERROR {
            anyhow::bail!("GetExtendedTcpTable({family}) failed: {ret}");
        }

        if family == AF_INET {
            let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: Some(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes())),
                        port_from_dword(r.dwRemotePort),
                    )),
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::from_mib(r.dwState),
                    service_name: None,
                })
                .collect())
        } else {
            let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: Some(SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucRemoteAddr)),
                        port_from_dword(r.dwRemotePort),
                    )),
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::from_mib(r.dwState),
                    service_name: None,
                })
                .collect())
        }
    }
}

fn query_udp_table(family: u32, scratch: &mut Vec<u8>) -> anyhow::Result<Vec<RawRow>> {
    if let Ok(rows) = query_udp_table_owner_module(family, scratch) {
        return Ok(rows);
    }
    query_udp_table_owner_pid(family)
}

fn query_udp_table_owner_module(family: u32, scratch: &mut Vec<u8>) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let mut size: u32 = 0;
        GetExtendedUdpTable(None, &mut size, false, family, UDP_TABLE_OWNER_MODULE, 0);
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedUdpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            family,
            UDP_TABLE_OWNER_MODULE,
            0,
        );
        if ret != NO_ERROR {
            anyhow::bail!("GetExtendedUdpTable(OWNER_MODULE, {family}) failed: {ret}");
        }

        if family == AF_INET {
            let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_MODULE);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: None,
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::Unknown,
                    service_name: resolve_udp_v4_service(r, scratch),
                })
                .collect())
        } else {
            let table = &*(buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_MODULE);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: None,
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::Unknown,
                    service_name: resolve_udp_v6_service(r, scratch),
                })
                .collect())
        }
    }
}

fn query_udp_table_owner_pid(family: u32) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let mut size: u32 = 0;
        GetExtendedUdpTable(None, &mut size, false, family, UDP_TABLE_OWNER_PID, 0);
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; size as usize];
        let ret = GetExtendedUdpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            family,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if ret != NO_ERROR {
            anyhow::bail!("GetExtendedUdpTable({family}) failed: {ret}");
        }

        if family == AF_INET {
            let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: None,
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::Unknown,
                    service_name: None,
                })
                .collect())
        } else {
            let table = &*(buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID);
            let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
            Ok(rows
                .iter()
                .map(|r| RawRow {
                    local: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                        port_from_dword(r.dwLocalPort),
                    ),
                    remote: None,
                    owning_pid: r.dwOwningPid,
                    tcp_state: TcpConnState::Unknown,
                    service_name: None,
                })
                .collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_dword_conversion_matches_network_byte_order() {
        assert_eq!(port_from_dword(0x0000_BB01), 443);
        assert_eq!(port_from_dword(0x0000_5000), 80);
    }

    #[test]
    fn display_name_extracts_filename() {
        assert_eq!(display_name("c:\\program files\\demo\\app.exe"), "app.exe");
    }
}
