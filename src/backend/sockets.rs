//! Win32 内核 Socket 表查询（IPv4/IPv6 TCP & UDP）与 PID 可执行文件路径解析。
//!
//! 所有 Win32 系统调用都在不持有流表锁的情况下完成，避免阻塞数据包捕获热路径。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, GetOwnerModuleFromTcp6Entry,
    GetOwnerModuleFromTcpEntry, GetOwnerModuleFromUdp6Entry, GetOwnerModuleFromUdpEntry,
    MIB_TCP6ROW_OWNER_MODULE, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_MODULE,
    MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_MODULE, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_MODULE, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_MODULE,
    MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_MODULE, MIB_UDP6TABLE_OWNER_PID,
    MIB_UDPROW_OWNER_MODULE, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_MODULE,
    MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_MODULE_ALL, TCP_TABLE_OWNER_PID_ALL,
    TCPIP_OWNER_MODULE_BASIC_INFO, TCPIP_OWNER_MODULE_INFO_BASIC, UDP_TABLE_OWNER_MODULE,
    UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;

use super::app_meta::query_process_cmdline;
use crate::i18n::{Lang, Tr};
use crate::types::TcpConnState;

pub const IPPROTO_TCP: u8 = windows::Win32::Networking::WinSock::IPPROTO_TCP.0 as u8;
pub const IPPROTO_UDP: u8 = windows::Win32::Networking::WinSock::IPPROTO_UDP.0 as u8;

/// 内核系统进程合成键（PID 4）。
pub const SYSTEM_EXE: &str = "::system";
/// 未能归属到具体进程的流量合成键（不参与限速）。
pub const UNKNOWN_EXE: &str = "::unknown";

// 系统连接数可在探测长度和读取之间变化，有限重试后回退到 PID 表。
const TABLE_READ_ATTEMPTS: usize = 4;
const MAX_SERVICE_INFO_BYTES: usize = 16 * 1024;

/// 判断该路径是否允许进行限速/阻断（未归属流量永远不限速，防止误伤底层包）。
pub fn is_controllable(exe_path: &str) -> bool {
    // 只有 PID 的临时身份可能被系统复用，不能作为永久策略的键。
    exe_path != UNKNOWN_EXE && !exe_path.is_empty() && !exe_path.starts_with("pid:")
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
#[derive(Default)]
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
pub fn query_socket_tables(known_pids: &HashMap<u32, Option<Arc<str>>>) -> SocketSnapshot {
    let mut rows = Vec::new();
    let mut complete = true;
    let mut scratch = Vec::new();

    for (proto, res, label) in [
        (
            IPPROTO_TCP,
            query_tcp_table(AF_INET.0.into(), &mut scratch),
            "IPv4 TCP",
        ),
        (
            IPPROTO_TCP,
            query_tcp_table(AF_INET6.0.into(), &mut scratch),
            "IPv6 TCP",
        ),
        (
            IPPROTO_UDP,
            query_udp_table(AF_INET.0.into(), &mut scratch),
            "IPv4 UDP",
        ),
        (
            IPPROTO_UDP,
            query_udp_table(AF_INET6.0.into(), &mut scratch),
            "IPv6 UDP",
        ),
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
                cached.as_deref().map(str::to_owned)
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

/// Windows 表含 64 位字段。使用对齐的存储，并按 API 返回的实际字节数检查变长尾数组。
struct TableBuffer {
    words: Vec<u64>,
    bytes: usize,
}

impl TableBuffer {
    fn read(mut query: impl FnMut(Option<*mut c_void>, &mut u32) -> u32) -> anyhow::Result<Self> {
        let mut words = Vec::<u64>::new();
        let mut size = 0;
        for _ in 0..TABLE_READ_ATTEMPTS {
            let ptr = (!words.is_empty()).then(|| words.as_mut_ptr().cast());
            let status = query(ptr, &mut size);
            let bytes = size as usize;
            if status == NO_ERROR.0 {
                anyhow::ensure!(
                    bytes <= std::mem::size_of_val(words.as_slice()),
                    "Socket 表长度越界"
                );
                return Ok(Self { words, bytes });
            }
            if status != ERROR_INSUFFICIENT_BUFFER.0 || bytes == 0 {
                return Err(std::io::Error::from_raw_os_error(status as i32).into());
            }
            words.resize(bytes.div_ceil(size_of::<u64>()), 0);
        }
        anyhow::bail!("Socket 表大小持续变化")
    }

    /// 调用方必须提供与查询类型一致的 MIB 行类型和表内偏移。
    unsafe fn rows<T>(&self, offset: usize) -> anyhow::Result<&[T]> {
        if self.bytes == 0 {
            return Ok(&[]);
        }
        anyhow::ensure!(self.bytes >= size_of::<u32>(), "Socket 表头不完整");
        let base = self.words.as_ptr();
        let count = unsafe { *base.cast::<u32>() } as usize;
        if count == 0 {
            return Ok(&[]);
        }
        anyhow::ensure!(
            offset <= self.bytes && count <= (self.bytes - offset) / size_of::<T>(),
            "Socket 表行数越界"
        );
        let rows = unsafe { base.byte_add(offset).cast::<T>() };
        anyhow::ensure!(rows.is_aligned(), "Socket 表内存未对齐");
        Ok(unsafe { std::slice::from_raw_parts(rows, count) })
    }
}

/// 查询服务名时复用上一条记录的对齐缓冲，容量足够时无需再次探测长度。
fn resolve_service(
    module: u64,
    scratch: &mut Vec<u64>,
    mut query: impl FnMut(*mut c_void, &mut u32) -> u32,
) -> Option<String> {
    if module == 0 {
        return None;
    }
    let mut size = std::mem::size_of_val(scratch.as_slice()) as u32;
    let ptr = if scratch.is_empty() {
        std::ptr::null_mut()
    } else {
        scratch.as_mut_ptr().cast()
    };
    let mut status = query(ptr, &mut size);
    if status == ERROR_INSUFFICIENT_BUFFER.0
        && (1..=MAX_SERVICE_INFO_BYTES).contains(&(size as usize))
    {
        scratch.resize((size as usize).div_ceil(size_of::<u64>()), 0);
        status = query(scratch.as_mut_ptr().cast(), &mut size);
    }
    let len = size as usize;
    if status != NO_ERROR.0
        || len < size_of::<TCPIP_OWNER_MODULE_BASIC_INFO>()
        || len > std::mem::size_of_val(scratch.as_slice())
    {
        return None;
    }
    let base = scratch.as_ptr();
    // 只读取返回缓冲内、以 NUL 结束的 UTF-16 串，不直接解引用外部返回的字符串指针。
    let info = unsafe { &*base.cast::<TCPIP_OWNER_MODULE_BASIC_INFO>() };
    let offset = (info.pModuleName.0 as usize).checked_sub(base as usize)?;
    if offset >= len || !offset.is_multiple_of(size_of::<u16>()) {
        return None;
    }
    let chars = unsafe {
        std::slice::from_raw_parts(
            base.byte_add(offset).cast::<u16>(),
            (len - offset) / size_of::<u16>(),
        )
    };
    let name = String::from_utf16(&chars[..chars.iter().position(|&c| c == 0)?]).ok()?;
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.to_ascii_lowercase().ends_with(".exe")
        || trimmed.eq_ignore_ascii_case("system")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn query_tcp_table(family: u32, scratch: &mut Vec<u64>) -> anyhow::Result<Vec<RawRow>> {
    // 优先使用 OWNER_MODULE 表以精准拆解 svchost.exe 等宿主进程的具体服务名
    if let Ok(rows) = query_tcp_table_owner_module(family, scratch) {
        return Ok(rows);
    }
    query_tcp_table_owner_pid(family)
}

fn query_tcp_table_owner_module(
    family: u32,
    scratch: &mut Vec<u64>,
) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let buf = TableBuffer::read(|data, size| {
            GetExtendedTcpTable(data, size, false, family, TCP_TABLE_OWNER_MODULE_ALL, 0)
        })?;

        if family == u32::from(AF_INET.0) {
            let rows = buf.rows::<MIB_TCPROW_OWNER_MODULE>(std::mem::offset_of!(
                MIB_TCPTABLE_OWNER_MODULE,
                table
            ))?;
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
                    service_name: resolve_service(r.OwningModuleInfo[0], scratch, |ptr, size| {
                        GetOwnerModuleFromTcpEntry(r, TCPIP_OWNER_MODULE_INFO_BASIC, ptr, size)
                    }),
                })
                .collect())
        } else {
            let rows = buf.rows::<MIB_TCP6ROW_OWNER_MODULE>(std::mem::offset_of!(
                MIB_TCP6TABLE_OWNER_MODULE,
                table
            ))?;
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
                    service_name: resolve_service(r.OwningModuleInfo[0], scratch, |ptr, size| {
                        GetOwnerModuleFromTcp6Entry(r, TCPIP_OWNER_MODULE_INFO_BASIC, ptr, size)
                    }),
                })
                .collect())
        }
    }
}

fn query_tcp_table_owner_pid(family: u32) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let buf = TableBuffer::read(|data, size| {
            GetExtendedTcpTable(data, size, false, family, TCP_TABLE_OWNER_PID_ALL, 0)
        })?;

        if family == u32::from(AF_INET.0) {
            let rows = buf.rows::<MIB_TCPROW_OWNER_PID>(std::mem::offset_of!(
                MIB_TCPTABLE_OWNER_PID,
                table
            ))?;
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
            let rows = buf.rows::<MIB_TCP6ROW_OWNER_PID>(std::mem::offset_of!(
                MIB_TCP6TABLE_OWNER_PID,
                table
            ))?;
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

fn query_udp_table(family: u32, scratch: &mut Vec<u64>) -> anyhow::Result<Vec<RawRow>> {
    if let Ok(rows) = query_udp_table_owner_module(family, scratch) {
        return Ok(rows);
    }
    query_udp_table_owner_pid(family)
}

fn query_udp_table_owner_module(
    family: u32,
    scratch: &mut Vec<u64>,
) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let buf = TableBuffer::read(|data, size| {
            GetExtendedUdpTable(data, size, false, family, UDP_TABLE_OWNER_MODULE, 0)
        })?;

        if family == u32::from(AF_INET.0) {
            let rows = buf.rows::<MIB_UDPROW_OWNER_MODULE>(std::mem::offset_of!(
                MIB_UDPTABLE_OWNER_MODULE,
                table
            ))?;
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
                    service_name: resolve_service(r.OwningModuleInfo[0], scratch, |ptr, size| {
                        GetOwnerModuleFromUdpEntry(r, TCPIP_OWNER_MODULE_INFO_BASIC, ptr, size)
                    }),
                })
                .collect())
        } else {
            let rows = buf.rows::<MIB_UDP6ROW_OWNER_MODULE>(std::mem::offset_of!(
                MIB_UDP6TABLE_OWNER_MODULE,
                table
            ))?;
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
                    service_name: resolve_service(r.OwningModuleInfo[0], scratch, |ptr, size| {
                        GetOwnerModuleFromUdp6Entry(r, TCPIP_OWNER_MODULE_INFO_BASIC, ptr, size)
                    }),
                })
                .collect())
        }
    }
}

fn query_udp_table_owner_pid(family: u32) -> anyhow::Result<Vec<RawRow>> {
    unsafe {
        let buf = TableBuffer::read(|data, size| {
            GetExtendedUdpTable(data, size, false, family, UDP_TABLE_OWNER_PID, 0)
        })?;

        if family == u32::from(AF_INET.0) {
            let rows = buf.rows::<MIB_UDPROW_OWNER_PID>(std::mem::offset_of!(
                MIB_UDPTABLE_OWNER_PID,
                table
            ))?;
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
            let rows = buf.rows::<MIB_UDP6ROW_OWNER_PID>(std::mem::offset_of!(
                MIB_UDP6TABLE_OWNER_PID,
                table
            ))?;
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
    fn table_read_retries_growth_and_rejects_invalid_counts() {
        let mut calls = 0;
        let buf = TableBuffer::read(|ptr, size| {
            calls += 1;
            if calls <= 2 {
                *size = 8 * calls;
                return ERROR_INSUFFICIENT_BUFFER.0;
            }
            unsafe {
                *ptr.unwrap().cast::<u32>() = 100;
            }
            NO_ERROR.0
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert!(unsafe { buf.rows::<MIB_TCPROW_OWNER_PID>(size_of::<u32>()) }.is_err());
        assert!(
            TableBuffer::read(|_, _| windows::Win32::Foundation::ERROR_ACCESS_DENIED.0).is_err()
        );
    }

    #[test]
    fn local_socket_tables_include_our_own_tcp_and_udp_endpoints() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut scratch = Vec::new();
        let family = u32::from(AF_INET.0);
        for rows in [
            query_tcp_table(family, &mut scratch),
            query_tcp_table_owner_pid(family),
        ] {
            assert!(rows.unwrap().iter().any(|row| {
                row.local == listener.local_addr().unwrap()
                    && row.owning_pid == std::process::id()
                    && row.tcp_state == TcpConnState::Listen
            }));
        }
        for rows in [
            query_udp_table(family, &mut scratch),
            query_udp_table_owner_pid(family),
        ] {
            assert!(rows.unwrap().iter().any(|row| {
                row.local == socket.local_addr().unwrap() && row.owning_pid == std::process::id()
            }));
        }
    }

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
