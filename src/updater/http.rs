//! WinHTTP 的同步读取适配器，仅由更新线程使用。按请求、连接、会话顺序释放句柄。

use super::CURRENT_VERSION;
use std::ffi::c_void;
use std::io::{self, Read};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTPS,
    WINHTTP_OPTION_URL, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpQueryOption, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

const MAX_URL_BYTES: usize = 64 * 1024;
const RESOLVE_CONNECT_MS: i32 = 10_000;
const SEND_MS: i32 = 15_000;
const RECEIVE_MS: i32 = 30_000;

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ParsedUrl {
    host: String,
    port: u16,
    path_and_query: String,
}

fn crack_url(url: &str) -> Result<ParsedUrl, String> {
    if url.len() > MAX_URL_BYTES || url.chars().any(char::is_control) {
        return Err("Invalid URL".into());
    }
    let wide: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; wide.len() + 1];
    let mut path_buf = vec![0u16; wide.len() + 1];
    let mut extra_buf = vec![0u16; wide.len() + 1];

    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&wide, 0, &mut comps).map_err(|e| format!("Invalid URL: {e}"))?;
    }

    let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
    let mut path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
    if path.is_empty() {
        path.push('/');
    }
    let extra = String::from_utf16_lossy(&extra_buf[..comps.dwExtraInfoLength as usize]);
    path.push_str(&extra);

    if comps.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS || comps.nPort != INTERNET_DEFAULT_HTTPS_PORT
    {
        return Err("HTTPS required".into());
    }
    Ok(ParsedUrl {
        host,
        port: comps.nPort,
        path_and_query: path,
    })
}

fn open_session() -> Result<WinHttpHandle, String> {
    let ua = HSTRING::from(format!("NetPulse/{CURRENT_VERSION}"));
    let raw = unsafe {
        let h = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h.is_null() {
            WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        } else {
            h
        }
    };
    if raw.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }
    let handle = WinHttpHandle(raw);
    unsafe {
        WinHttpSetTimeouts(
            handle.0,
            RESOLVE_CONNECT_MS,
            RESOLVE_CONNECT_MS,
            SEND_MS,
            RECEIVE_MS,
        )
        .map_err(|e| format!("Cannot set request timeouts: {e}"))?;
    }
    Ok(handle)
}

pub(super) struct Response {
    request: WinHttpHandle,
    _connection: WinHttpHandle,
    _session: WinHttpHandle,
    pub status: u32,
    pub final_url: String,
    pub content_length: Option<u64>,
}

impl Read for Response {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut read = 0;
        unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                u32::try_from(buffer.len()).unwrap_or(u32::MAX),
                &mut read,
            )
        }
        .map_err(io::Error::other)?;
        Ok(read as usize)
    }
}

impl Response {
    pub(super) fn body(self, limit: u64) -> Result<Vec<u8>, String> {
        read_limited(self, limit)
    }
}

fn read_limited(input: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|e| format!("Read response failed: {e}"))?;
    if body.len() as u64 > limit {
        return Err("Response exceeded size limit".into());
    }
    Ok(body)
}

pub(super) fn get(url: &str, headers: &[&str]) -> Result<Response, String> {
    request("GET", url, headers)
}

pub(super) fn head(url: &str) -> Result<Response, String> {
    request("HEAD", url, &[])
}

fn request(verb: &str, url: &str, headers: &[&str]) -> Result<Response, String> {
    let parsed = crack_url(url)?;
    let session = open_session()?;
    let host_w = HSTRING::from(&parsed.host);
    let connect_raw = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
    if connect_raw.is_null() {
        return Err("WinHttpConnect failed".to_string());
    }
    let connect = WinHttpHandle(connect_raw);

    let verb_w = HSTRING::from(verb);
    let path_w = HSTRING::from(&parsed.path_and_query);
    let req_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if req_raw.is_null() {
        return Err("WinHttpOpenRequest failed".to_string());
    }
    let request = WinHttpHandle(req_raw);

    let header_block: Option<Vec<u16>> = if headers.is_empty() {
        None
    } else {
        let joined = format!("{}\r\n", headers.join("\r\n"));
        Some(joined.encode_utf16().collect())
    };

    unsafe {
        WinHttpSendRequest(request.0, header_block.as_deref(), None, 0, 0, 0)
            .map_err(|e| format!("Network request failed: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("No HTTP response: {e}"))?;
    }

    let status = query_status_code(request.0)?;

    let final_url = query_final_url(request.0)?;
    let content_length = query_content_length(request.0);
    Ok(Response {
        request,
        _connection: connect,
        _session: session,
        status,
        final_url,
        content_length,
    })
}

fn query_status_code(hreq: *mut c_void) -> Result<u32, String> {
    let mut code: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let mut idx = 0u32;
    unsafe {
        WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut c_void),
            &mut len,
            &mut idx,
        )
        .map_err(|e| format!("Query status failed: {e}"))?;
    }
    Ok(code)
}

fn query_content_length(hreq: *mut c_void) -> Option<u64> {
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * 2) as u32;
    let mut idx = 0u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_CONTENT_LENGTH,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut len,
            &mut idx,
        )
        .is_ok()
    };
    if !ok || len == 0 {
        return None;
    }
    let chars = (len as usize / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..chars])
        .trim_end_matches('\0')
        .trim()
        .parse::<u64>()
        .ok()
}

/// GitHub 签名下载链接的查询串长度可变。无法确认最终地址时不读取文件内容。
fn query_final_url(request: *mut c_void) -> Result<String, String> {
    let mut bytes = 0;
    unsafe {
        let _ = WinHttpQueryOption(request, WINHTTP_OPTION_URL, None, &mut bytes);
    }
    if bytes == 0 || bytes as usize > MAX_URL_BYTES || !bytes.is_multiple_of(2) {
        return Err("Cannot determine redirect destination".into());
    }
    let mut buffer = vec![0u16; bytes as usize / 2];
    unsafe {
        WinHttpQueryOption(
            request,
            WINHTTP_OPTION_URL,
            Some(buffer.as_mut_ptr().cast()),
            &mut bytes,
        )
    }
    .map_err(|e| format!("Cannot determine redirect destination: {e}"))?;
    let url = String::from_utf16(&buffer[..bytes as usize / 2]).map_err(|e| e.to_string())?;
    Ok(url.trim_end_matches('\0').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_long_https_urls_and_rejects_nonstandard_schemes_and_ports() {
        let query = "a".repeat(4096);
        let parsed = crack_url(&format!("https://example.org/setup.exe?token={query}")).unwrap();
        assert_eq!(parsed.host, "example.org");
        assert_eq!(parsed.path_and_query, format!("/setup.exe?token={query}"));
        assert!(crack_url("http://example.org/").is_err());
        assert!(crack_url("https://example.org:1234/").is_err());
        assert!(crack_url("https://example.org/\n").is_err());
    }

    #[test]
    fn accepts_only_complete_bounded_responses() {
        assert_eq!(read_limited(&b"123"[..], 3).unwrap(), b"123");
        assert!(read_limited(&b"1234"[..], 3).is_err());
    }
}
