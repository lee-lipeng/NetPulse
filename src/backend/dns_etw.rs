//! Windows 内核 `Microsoft-Windows-DNS-Client` 实时 ETW 订阅器。
//!
//! 价值：
//! - 即使系统开启了 DoH（DNS over HTTPS）或直接命中系统 DNS 缓存，Windows DNS Client 服务
//!   仍会触发 Event 3008（查询完成）与 Event 3020（响应返回），从而拿到精准的 `PID + IP -> 域名` 映射。
//! - 仅在具备管理员权限时启动；若权限不足或受系统会话限制则静默降级，不影响数据包层 SNI/DNS 嗅探。

use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Local;
use windows::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
    EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE, PROPERTY_DATA_DESCRIPTOR, ProcessTrace,
    StartTraceW, TdhGetProperty, WNODE_FLAG_TRACED_GUID,
};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};

use super::inspect::DomainCache;

/// `Microsoft-Windows-DNS-Client` Provider GUID: `{1C95126E-7EEA-49A9-A3FE-A378B03DDB4D}`。
const DNS_CLIENT_PROVIDER_GUID: GUID = GUID::from_u128(0x1c95126e_7eea_49a9_a3fe_a378b03ddb4d);
const SESSION_NAME: &str = "NetPulseDnsTrace";
const TRACE_LEVEL_INFO: u8 = 4;
const EVENT_DNS_QUERY_COMPLETED: u16 = 3008;
const EVENT_DNS_QUERY_RESPONSE: u16 = 3020;

struct EtwCallbackCtx {
    domains: Arc<Mutex<DomainCache>>,
    running: Arc<AtomicBool>,
}

/// 停止名为 `NetPulseDnsTrace` 的实时 ETW 会话（同时用于启动前清理残留与退出时唤醒 `ProcessTrace`）。
pub fn stop_dns_etw_session() {
    let mut buf = alloc_trace_properties();
    let props = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    let name_w = HSTRING::from(SESSION_NAME);
    unsafe {
        let _ = ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            PCWSTR(name_w.as_ptr()),
            props,
            EVENT_TRACE_CONTROL_STOP,
        );
    }
}

/// 在专用后台线程中运行实时 DNS ETW 监听，直到 `running` 置 false 或会话停止。
pub fn run_dns_etw(domains: Arc<Mutex<DomainCache>>, running: Arc<AtomicBool>) {
    // 清理上次异常退出可能残留的同名会话
    stop_dns_etw_session();

    let mut props_buf = alloc_trace_properties();
    let props = props_buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    let name_w = HSTRING::from(SESSION_NAME);

    let mut session_handle = CONTROLTRACE_HANDLE { Value: 0 };
    let start_res = unsafe { StartTraceW(&mut session_handle, PCWSTR(name_w.as_ptr()), props) };
    if start_res != ERROR_SUCCESS {
        tracing::debug!("DNS ETW StartTraceW unavailable (code {}), falling back to packet SNI/DNS", start_res.0);
        return;
    }

    let enable_res = unsafe {
        EnableTraceEx2(
            session_handle,
            &DNS_CLIENT_PROVIDER_GUID,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            TRACE_LEVEL_INFO,
            u64::MAX,
            0,
            0,
            None,
        )
    };
    if enable_res != ERROR_SUCCESS {
        tracing::debug!("DNS ETW EnableTraceEx2 failed (code {})", enable_res.0);
        stop_dns_etw_session();
        return;
    }

    let ctx_box = Box::new(EtwCallbackCtx {
        domains,
        running: running.clone(),
    });
    let ctx_ptr = Box::into_raw(ctx_box);

    let mut logger_name_u16: Vec<u16> = SESSION_NAME.encode_utf16().chain(Some(0)).collect();
    let mut logfile = EVENT_TRACE_LOGFILEW {
        LoggerName: PWSTR(logger_name_u16.as_mut_ptr()),
        BufferCallback: Some(on_buffer_callback),
        Context: ctx_ptr as *mut c_void,
        ..Default::default()
    };
    logfile.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.Anonymous2.EventRecordCallback = Some(on_dns_event);

    let trace_handle: PROCESSTRACE_HANDLE = unsafe { OpenTraceW(&mut logfile) };
    if trace_handle.Value == u64::MAX {
        tracing::debug!("DNS ETW OpenTraceW failed");
        unsafe {
            let _ = Box::from_raw(ctx_ptr);
        }
        stop_dns_etw_session();
        return;
    }

    tracing::info!("DNS Client ETW subscriber started");
    let handles = [trace_handle];
    let _ = unsafe { ProcessTrace(&handles, None, None) };

    unsafe {
        let _ = CloseTrace(trace_handle);
        let _ = Box::from_raw(ctx_ptr);
    }
    stop_dns_etw_session();
    tracing::info!("DNS Client ETW subscriber exiting");
}

fn alloc_trace_properties() -> Vec<u8> {
    let header_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let name_bytes = (SESSION_NAME.len() + 2) * 2;
    let total = header_size + name_bytes + 64;
    let mut buf = vec![0u8; total];
    unsafe {
        let props = &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES);
        props.Wnode.BufferSize = total as u32;
        props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        props.Wnode.ClientContext = 1; // QPC
        props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        props.BufferSize = 64;
        props.MinimumBuffers = 2;
        props.MaximumBuffers = 8;
        props.FlushTimer = 1;
        props.LoggerNameOffset = header_size as u32;
    }
    buf
}

unsafe extern "system" fn on_buffer_callback(
    logfile: *mut EVENT_TRACE_LOGFILEW,
) -> u32 {
    if logfile.is_null() {
        return 0;
    }
    let ctx_ptr = unsafe { (*logfile).Context as *const EtwCallbackCtx };
    if ctx_ptr.is_null() {
        return 0;
    }
    let running = unsafe { (*ctx_ptr).running.load(Ordering::Relaxed) };
    if running { 1 } else { 0 }
}

unsafe extern "system" fn on_dns_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let rec = unsafe { &*record };
    let event_id = rec.EventHeader.EventDescriptor.Id;
    if event_id != EVENT_DNS_QUERY_COMPLETED && event_id != EVENT_DNS_QUERY_RESPONSE {
        return;
    }
    if rec.UserContext.is_null() {
        return;
    }
    let ctx = unsafe { &*(rec.UserContext as *const EtwCallbackCtx) };
    if !ctx.running.load(Ordering::Relaxed) {
        return;
    }

    let Some(query_name) = read_tdh_wstring(rec, "QueryName") else {
        return;
    };
    let Some(results) = read_tdh_wstring(rec, "QueryResults") else {
        return;
    };

    let ips = parse_etw_query_results(&results);
    if ips.is_empty() {
        return;
    }

    let pid = rec.EventHeader.ProcessId;
    let now_ts = Local::now().timestamp();
    if let Ok(mut cache) = ctx.domains.lock() {
        for ip in ips {
            cache.insert(Some(pid), ip, query_name.clone(), now_ts);
        }
    }
}

fn read_tdh_wstring(rec: &EVENT_RECORD, prop_name: &str) -> Option<String> {
    let prop_w: Vec<u16> = prop_name.encode_utf16().chain(Some(0)).collect();
    let desc = [PROPERTY_DATA_DESCRIPTOR {
        PropertyName: prop_w.as_ptr() as u64,
        ArrayIndex: u32::MAX,
        Reserved: 0,
    }];
    let mut buf = vec![0u8; 1024];
    let ret = unsafe { TdhGetProperty(rec, None, &desc, &mut buf) };
    if WIN32_ERROR(ret) != ERROR_SUCCESS {
        return None;
    }
    let u16s: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&v| v != 0)
        .collect();
    if u16s.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&u16s))
    }
}

/// 解析 Windows DNS Client ETW `QueryResults` 字段，提取全部 IPv4 / IPv6 地址。
///
/// 典型格式：
/// - `type: 5 edge.github.com;::ffff:140.82.114.4;140.82.114.4;`
/// - `2606:2800:220:1:248:1893:25c8:1946;`
pub fn parse_etw_query_results(raw: &str) -> Vec<IpAddr> {
    let mut out = Vec::new();
    for seg in raw.split(';') {
        let token = seg.trim();
        if token.is_empty() {
            continue;
        }
        // 处理 `type: 5 foo.bar` 等带前缀条目：取最后一个空白分隔段尝试解析 IP
        let candidate = token.split_whitespace().last().unwrap_or(token);
        if let Ok(v4) = candidate.parse::<Ipv4Addr>() {
            if !v4.is_unspecified() {
                out.push(IpAddr::V4(v4));
            }
            continue;
        }
        if let Ok(v6) = candidate.parse::<Ipv6Addr>() {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                if !mapped.is_unspecified() {
                    out.push(IpAddr::V4(mapped));
                }
            } else if !v6.is_unspecified() {
                out.push(IpAddr::V6(v6));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_dns_etw_query_results() {
        let raw = "type: 5 github.map.fastly.net;::ffff:140.82.114.4;2606:2800:220:1::1;";
        let ips = parse_etw_query_results(raw);
        assert_eq!(
            ips,
            vec![
                IpAddr::V4(Ipv4Addr::new(140, 82, 114, 4)),
                IpAddr::V6("2606:2800:220:1::1".parse().unwrap()),
            ]
        );
    }
}
