//! 基于 GitHub Releases 的应用自动检查更新与安装包下载模块。
//!
//! 特性：
//! - 直接复用 Windows 原生 `WinHTTP`（`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`），自动继承系统代理，零额外 HTTP 依赖；
//! - 主通道查询 `https://api.github.com/repos/lee-lipeng/NetPulse/releases/latest` 获取版本号与安装包资产链接；
//! - 当匿名 IP 遭遇 GitHub API 频率限制（403/429）时，自动回退至
//!   `https://github.com/lee-lipeng/NetPulse/releases/latest` 重定向探测最终 `/releases/tag/<tag>`，确保高可用；
//! - 严格校验下载源仅限 GitHub 官方受信任 HTTPS 域名，安装包落地前校验 Windows PE (`MZ`) 魔数。

use std::cmp::Ordering;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_URL, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpQueryOption, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_TAG_BASE: &str = "https://github.com/lee-lipeng/NetPulse/releases/tag/";
pub const RELEASES_LATEST_URL: &str = "https://github.com/lee-lipeng/NetPulse/releases/latest";
pub const API_LATEST_URL: &str = "https://api.github.com/repos/lee-lipeng/NetPulse/releases/latest";

const MAX_JSON_BYTES: usize = 512 * 1024;
const MAX_INSTALLER_BYTES: u64 = 128 * 1024 * 1024;
const MIN_INSTALLER_BYTES: u64 = 64 * 1024;

/// 检测到的 GitHub Release 信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub release_url: String,
    pub installer_url: Option<String>,
    pub installer_name: Option<String>,
    pub installer_size: Option<u64>,
}

/// 更新器运行状态。
#[derive(Debug, Clone, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToInstall {
        info: ReleaseInfo,
        file_path: PathBuf,
    },
    Error(String),
}

/// 线程安全的后台更新调度控制器。
#[derive(Clone, Default)]
pub struct UpdateController {
    state: Arc<Mutex<UpdateState>>,
}

impl UpdateController {
    pub fn snapshot(&self) -> UpdateState {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 异步检查最新 Release；若当前正在检查或下载则忽略重复触发。
    pub fn check_async(&self, ctx: &egui::Context, delay: Duration, silent_error: bool) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                *guard,
                UpdateState::Checking | UpdateState::Downloading { .. }
            ) {
                return;
            }
            if !silent_error {
                *guard = UpdateState::Checking;
            }
        }
        ctx.request_repaint();

        let state = self.state.clone();
        let wake = ctx.clone();
        thread::spawn(move || {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            if silent_error {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(
                    *guard,
                    UpdateState::Checking | UpdateState::Downloading { .. }
                ) {
                    return;
                }
                *guard = UpdateState::Checking;
            }

            let next = match check_latest_release() {
                Ok(Some(info)) => {
                    if is_newer_version(CURRENT_VERSION, &info.version) {
                        UpdateState::Available(info)
                    } else {
                        UpdateState::UpToDate
                    }
                }
                Ok(None) => UpdateState::UpToDate,
                Err(err) => {
                    tracing::debug!("update check failed: {err}");
                    if silent_error {
                        UpdateState::Idle
                    } else {
                        UpdateState::Error(err)
                    }
                }
            };

            *state.lock().unwrap_or_else(|e| e.into_inner()) = next;
            wake.request_repaint();
        });
    }

    /// 异步下载 Windows 安装包到系统临时目录，并实时回报进度。
    pub fn download_installer_async(&self, ctx: &egui::Context, info: ReleaseInfo) {
        let Some(url) = info.installer_url.clone() else {
            let _ = open_url_in_browser(&info.release_url);
            return;
        };
        if !is_trusted_download_url(&url) {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
                UpdateState::Error("Untrusted download URL".to_string());
            ctx.request_repaint();
            return;
        }

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*guard, UpdateState::Downloading { .. }) {
                return;
            }
            *guard = UpdateState::Downloading {
                info: info.clone(),
                downloaded: 0,
                total: info.installer_size,
            };
        }
        ctx.request_repaint();

        let state = self.state.clone();
        let wake = ctx.clone();
        thread::spawn(move || {
            let safe_name = sanitize_installer_filename(
                info.installer_name
                    .as_deref()
                    .unwrap_or("NetPulse-win64-setup.exe"),
                &info.tag,
            );
            let target_path = std::env::temp_dir().join(safe_name);
            let res = download_file_to_path(&url, &target_path, |downloaded, total| {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                *guard = UpdateState::Downloading {
                    info: info.clone(),
                    downloaded,
                    total: total.or(info.installer_size),
                };
                wake.request_repaint();
            });

            let next = match res {
                Ok(()) => UpdateState::ReadyToInstall {
                    info,
                    file_path: target_path,
                },
                Err(err) => {
                    tracing::warn!("installer download failed: {err}");
                    UpdateState::Error(err)
                }
            };
            *state.lock().unwrap_or_else(|e| e.into_inner()) = next;
            wake.request_repaint();
        });
    }
}

/// 在系统默认浏览器中打开指定 HTTPS 页面（如 GitHub Release 页）。
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only HTTPS URLs are permitted".to_string());
    }
    let url_w = HSTRING::from(url);
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!("Failed to open browser (code {})", ret.0 as isize))
    }
}

/// 构造 Inno Setup 升级安装参数：平滑关闭旧进程，并同步当前应用界面语言。
fn installer_launch_args(lang: crate::i18n::Lang) -> &'static str {
    match lang {
        crate::i18n::Lang::ZhCn => "/CLOSEAPPLICATIONS /LANG=chinesesimplified",
        crate::i18n::Lang::EnUs => "/CLOSEAPPLICATIONS /LANG=english",
    }
}

/// 启动已下载的 Windows 安装包，并附带 `/CLOSEAPPLICATIONS` 与当前界面语言参数便于平滑覆盖升级。
pub fn launch_installer(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("Installer file not found".to_string());
    }
    let path_w = HSTRING::from(path.as_os_str());
    let args_w = HSTRING::from(installer_launch_args(crate::i18n::Lang::current()));
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ret.0 as isize) > 32 {
        Ok(())
    } else {
        Err(format!(
            "Failed to launch installer (code {})",
            ret.0 as isize
        ))
    }
}

/// 查询 GitHub 最新 Release（优先官方 REST API，限流时自动回退 `/releases/latest` 重定向探测）。
fn check_latest_release() -> Result<Option<ReleaseInfo>, String> {
    match http_get_bytes(
        API_LATEST_URL,
        &[
            "Accept: application/vnd.github+json",
            "X-GitHub-Api-Version: 2022-11-28",
        ],
        MAX_JSON_BYTES,
    ) {
        Ok(resp) if resp.status == 200 => parse_github_release_json(&resp.body).map(Some),
        Ok(resp) if resp.status == 404 => Ok(None),
        Ok(resp) if resp.status == 403 || resp.status == 429 => {
            check_latest_via_redirect()
        }
        Ok(resp) => check_latest_via_redirect()
            .map_err(|_| format!("HTTP {}", resp.status)),
        Err(api_err) => check_latest_via_redirect().map_err(|_| api_err),
    }
}

/// 回退探测：请求 `https://github.com/lee-lipeng/NetPulse/releases/latest` 并从最终跳转 URL 解析 tag。
fn check_latest_via_redirect() -> Result<Option<ReleaseInfo>, String> {
    let resp = http_head_final_url(RELEASES_LATEST_URL)?;
    if resp.status == 404 {
        return Ok(None);
    }
    if !(200..400).contains(&resp.status) {
        return Err(format!("HTTP {}", resp.status));
    }
    let Some(tag) = extract_tag_from_release_url(&resp.final_url) else {
        return Ok(None);
    };
    let version = normalize_version(&tag);
    let release_url = format!("{RELEASES_TAG_BASE}{tag}");
    let installer_name = format!("NetPulse-{tag}-win64-setup.exe");
    let installer_url = format!(
        "https://github.com/lee-lipeng/NetPulse/releases/download/{tag}/{installer_name}"
    );
    Ok(Some(ReleaseInfo {
        tag,
        version,
        release_url,
        installer_url: Some(installer_url),
        installer_name: Some(installer_name),
        installer_size: None,
    }))
}

#[derive(Deserialize)]
struct GhReleasePayload {
    tag_name: String,
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<GhAssetPayload>,
}

#[derive(Deserialize)]
struct GhAssetPayload {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

fn parse_github_release_json(body: &[u8]) -> Result<ReleaseInfo, String> {
    let payload: GhReleasePayload =
        serde_json::from_slice(body).map_err(|e| format!("Invalid release JSON: {e}"))?;
    let tag = payload.tag_name.trim().to_string();
    if tag.is_empty() {
        return Err("Empty release tag".to_string());
    }

    let version = normalize_version(&tag);
    let release_url = payload
        .html_url
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or_else(|| format!("{RELEASES_TAG_BASE}{tag}"));

    // 优先匹配 Windows 安装包 (.exe)，要求明确来自可信 GitHub 域名
    let picked = payload
        .assets
        .iter()
        .find(|a| {
            let low = a.name.to_lowercase();
            low.ends_with(".exe")
                && (low.contains("setup") || low.contains("installer"))
                && is_trusted_download_url(&a.browser_download_url)
        })
        .or_else(|| {
            payload.assets.iter().find(|a| {
                a.name.to_lowercase().ends_with(".exe")
                    && is_trusted_download_url(&a.browser_download_url)
            })
        });

    Ok(ReleaseInfo {
        tag,
        version,
        release_url,
        installer_url: picked.map(|a| a.browser_download_url.clone()),
        installer_name: picked.map(|a| a.name.clone()),
        installer_size: picked.and_then(|a| a.size),
    })
}

fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let (_, tail) = url.split_once("/releases/tag/")?;
    let tag = tail.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn normalize_version(tag: &str) -> String {
    tag.trim()
        .trim_start_matches(['v', 'V'])
        .to_string()
}

/// 判断 `latest` 是否严格高于 `current`（按主.次.修订号语义化比较）。
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    compare_semver(current, latest) == Ordering::Less
}

pub fn compare_semver(a: &str, b: &str) -> Ordering {
    let parse = |s: &str| -> (u64, u64, u64, bool) {
        let cleaned = normalize_version(s);
        let (core, has_pre) = match cleaned.split_once('-') {
            Some((c, _)) => (c, true),
            None => (cleaned.as_str(), false),
        };
        let mut nums = core
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0));
        let maj = nums.next().unwrap_or(0);
        let min = nums.next().unwrap_or(0);
        let pat = nums.next().unwrap_or(0);
        (maj, min, pat, !has_pre)
    };
    parse(a).cmp(&parse(b))
}

fn is_trusted_download_url(url: &str) -> bool {
    url.starts_with("https://github.com/lee-lipeng/NetPulse/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

fn sanitize_installer_filename(name: &str, tag: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if clean.to_lowercase().ends_with(".exe") && clean.len() >= 8 {
        clean
    } else {
        let t: String = tag
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .collect();
        format!("NetPulse-{t}-win64-setup.exe")
    }
}

// ---------------------------------------------------------------------------
// 原生 Windows WinHTTP 封装（自动遵循系统代理与 TLS 校验，RAII 句柄释放）
// ---------------------------------------------------------------------------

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
    is_https: bool,
}

fn crack_url(url: &str) -> Result<ParsedUrl, String> {
    let wide: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];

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
        WinHttpCrackUrl(&wide, 0, &mut comps)
            .map_err(|e| format!("Invalid URL: {e}"))?;
    }

    let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
    let mut path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
    if path.is_empty() {
        path.push('/');
    }
    let extra = String::from_utf16_lossy(&extra_buf[..comps.dwExtraInfoLength as usize]);
    path.push_str(&extra);

    let is_https = comps.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
    let port = if comps.nPort != 0 {
        comps.nPort
    } else if is_https {
        443
    } else {
        80
    };

    Ok(ParsedUrl {
        host,
        port,
        path_and_query: path,
        is_https,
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
        let _ = WinHttpSetTimeouts(handle.0, 10_000, 10_000, 15_000, 30_000);
    }
    Ok(handle)
}

struct HttpResponse {
    status: u32,
    final_url: String,
    body: Vec<u8>,
}

fn send_request_handles(
    verb: &str,
    url: &str,
    headers: &[&str],
) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle, u32, String), String> {
    let parsed = crack_url(url)?;
    if !parsed.is_https {
        return Err("HTTPS required".to_string());
    }

    let session = open_session()?;
    let host_w = HSTRING::from(&parsed.host);
    let connect_raw = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
    if connect_raw.is_null() {
        return Err("WinHttpConnect failed".to_string());
    }
    let connect = WinHttpHandle(connect_raw);

    let verb_w = HSTRING::from(verb);
    let path_w = HSTRING::from(&parsed.path_and_query);
    let flags = if parsed.is_https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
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
    let final_url = query_final_url(request.0).unwrap_or_else(|| url.to_string());
    Ok((session, connect, request, status, final_url))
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

fn query_final_url(hreq: *mut c_void) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        WinHttpQueryOption(
            hreq,
            WINHTTP_OPTION_URL,
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut len,
        )
        .is_ok()
    };
    if !ok || len == 0 {
        return None;
    }
    let chars = (len as usize / 2).min(buf.len());
    Some(
        String::from_utf16_lossy(&buf[..chars])
            .trim_end_matches('\0')
            .to_string(),
    )
}

fn http_get_bytes(url: &str, headers: &[&str], max_bytes: usize) -> Result<HttpResponse, String> {
    let (_s, _c, req, status, final_url) = send_request_handles("GET", url, headers)?;
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("Read response failed: {e}"))?;
        }
        if read == 0 {
            break;
        }
        if body.len().saturating_add(read as usize) > max_bytes {
            return Err("Response exceeded size limit".to_string());
        }
        body.extend_from_slice(&chunk[..read as usize]);
    }
    Ok(HttpResponse {
        status,
        final_url,
        body,
    })
}

fn http_head_final_url(url: &str) -> Result<HttpResponse, String> {
    let (_s, _c, _req, status, final_url) = send_request_handles("HEAD", url, &[])?;
    Ok(HttpResponse {
        status,
        final_url,
        body: Vec::new(),
    })
}

fn download_file_to_path(
    url: &str,
    dest: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let (_s, _c, req, status, final_url) = send_request_handles("GET", url, &[])?;
    if status != 200 {
        return Err(format!("Download failed (HTTP {status})"));
    }
    if !is_trusted_download_url(&final_url) {
        return Err("Redirected to untrusted host".to_string());
    }

    let total = query_content_length(req.0);
    if total.is_some_and(|t| t > MAX_INSTALLER_BYTES) {
        return Err("Installer exceeds maximum allowed size".to_string());
    }

    let part_path = dest.with_extension("exe.part");
    let mut file = File::create(&part_path).map_err(|e| format!("Create temp file failed: {e}"))?;

    let mut downloaded = 0u64;
    let mut magic = [0u8; 2];
    let mut magic_len = 0usize;
    let mut buf = [0u8; 32 * 1024];
    let mut last_reported = 0u64;

    loop {
        let mut read = 0u32;
        let read_res = unsafe {
            WinHttpReadData(
                req.0,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut read,
            )
        };
        if let Err(e) = read_res {
            let _ = fs::remove_file(&part_path);
            return Err(format!("Download interrupted: {e}"));
        }
        if read == 0 {
            break;
        }
        let slice = &buf[..read as usize];
        if magic_len < 2 {
            let take = (2 - magic_len).min(slice.len());
            magic[magic_len..magic_len + take].copy_from_slice(&slice[..take]);
            magic_len += take;
        }
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded > MAX_INSTALLER_BYTES {
            let _ = fs::remove_file(&part_path);
            return Err("Installer exceeded maximum allowed size".to_string());
        }
        if let Err(e) = file.write_all(slice) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("Write temp file failed: {e}"));
        }
        if downloaded.saturating_sub(last_reported) >= 64 * 1024 || total == Some(downloaded) {
            last_reported = downloaded;
            on_progress(downloaded, total);
        }
    }

    drop(file);

    if downloaded < MIN_INSTALLER_BYTES || &magic != b"MZ" {
        let _ = fs::remove_file(&part_path);
        return Err("Downloaded file is not a valid Windows executable".to_string());
    }

    let _ = fs::remove_file(dest);
    fs::rename(&part_path, dest).map_err(|e| format!("Finalize installer failed: {e}"))?;
    on_progress(downloaded, total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver_tags() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.2.0", "v0.10.0"));
        assert!(is_newer_version("0.1.0-beta.1", "0.1.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
    }

    #[test]
    fn parses_github_release_json_and_picks_windows_setup_asset() {
        let json = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.0",
            "assets": [
                {
                    "name": "NetPulse-v0.2.0-win64-portable.zip",
                    "browser_download_url": "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-portable.zip",
                    "size": 8500000
                },
                {
                    "name": "NetPulse-v0.2.0-win64-setup.exe",
                    "browser_download_url": "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-setup.exe",
                    "size": 9200000
                }
            ]
        }"#;
        let info = parse_github_release_json(json).unwrap();
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(
            info.release_url,
            "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.0"
        );
        assert_eq!(
            info.installer_name.as_deref(),
            Some("NetPulse-v0.2.0-win64-setup.exe")
        );
        assert_eq!(info.installer_size, Some(9_200_000));
    }

    #[test]
    fn extracts_tag_from_releases_redirect_url() {
        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.1"
            ),
            Some("v0.2.1".to_string())
        );
        assert_eq!(
            extract_tag_from_release_url("https://github.com/lee-lipeng/NetPulse/releases"),
            None
        );
    }

    #[test]
    fn validates_trusted_https_download_urls() {
        assert!(is_trusted_download_url(
            "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-setup.exe"
        ));
        assert!(is_trusted_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/12345"
        ));
        assert!(!is_trusted_download_url(
            "http://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse.exe"
        ));
        assert!(!is_trusted_download_url("https://evil.example.com/setup.exe"));
    }

    #[test]
    fn builds_installer_launch_args_matching_ui_language() {
        assert_eq!(
            installer_launch_args(crate::i18n::Lang::ZhCn),
            "/CLOSEAPPLICATIONS /LANG=chinesesimplified"
        );
        assert_eq!(
            installer_launch_args(crate::i18n::Lang::EnUs),
            "/CLOSEAPPLICATIONS /LANG=english"
        );
    }
}
