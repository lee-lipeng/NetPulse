//! Win32 程序元信息提取：
//! 1. 通过 PE VersionInfo (`GetFileVersionInfoW`) 读取友好软件名（如 Google Chrome、Visual Studio Code）。
//! 2. 通过 `SHGetFileInfoW` + `GetDIBits` 提取真实程序图标（32×32 RGBA）供 UI 渲染缓存。
//! 3. 兼容系统进程与无图标 exe，程序化生成干净的现代默认图标。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use eframe::egui;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::Cryptography::{
    CERT_FIND_ANY, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
    CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CertCloseStore,
    CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW, CryptMsgClose,
    CryptQueryObject, HCERTSTORE, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::{HSTRING, PCWSTR};

use super::sockets::{SYSTEM_EXE, UNKNOWN_EXE, display_name};
use crate::types::SignatureStatus;

pub const ICON_DIM: usize = 32;

/// 缓存后的程序元信息。
#[derive(Clone)]
pub struct AppIconRgba {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

const MAX_FRIENDLY_NAME_CACHE: usize = 1024;
const MAX_SIGNATURE_CACHE: usize = 512;

static FRIENDLY_NAME_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static SIGNATURE_CACHE: OnceLock<Mutex<HashMap<String, SignatureStatus>>> = OnceLock::new();
static SIGNATURE_PENDING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// 非阻塞查询可执行文件的 Authenticode 数字签名：
/// - 缓存命中直接返回 `Some(status)`；
/// - 未命中时派发到后台线程执行离线校验并在完成后触发 `ctx.request_repaint()`，绝不卡顿 UI 主线程。
pub fn poll_file_signature(ctx: &egui::Context, exe_path: &str) -> Option<SignatureStatus> {
    if exe_path == SYSTEM_EXE {
        return Some(SignatureStatus::Signed("Microsoft Windows".to_string()));
    }
    if exe_path == UNKNOWN_EXE || exe_path.starts_with("pid:") {
        return Some(SignatureStatus::Unknown);
    }

    let key = exe_path.to_lowercase();
    let cache = SIGNATURE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return Some(hit.clone());
    }

    let pending = SIGNATURE_PENDING.get_or_init(|| Mutex::new(HashSet::new()));
    let should_spawn = pending.lock().unwrap().insert(key.clone());
    if should_spawn {
        let exe_owned = exe_path.to_string();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let status = if Path::new(&exe_owned).exists() {
                inspect_file_signature(&exe_owned)
            } else {
                SignatureStatus::Unknown
            };
            {
                let mut guard = cache.lock().unwrap();
                if guard.len() >= MAX_SIGNATURE_CACHE {
                    guard.clear();
                }
                guard.insert(key.clone(), status);
            }
            pending.lock().unwrap().remove(&key);
            wake.request_repaint();
        });
    }
    None
}

/// 按需离线验证可执行文件的 Authenticode 数字签名（带缓存，支持嵌入式签名与 Windows 系统目录 `.cat` 签名）。
///
/// 严格使用 `WTD_REVOKE_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL` 绝不联网阻塞。
#[cfg(test)]
pub fn cached_file_signature(exe_path: &str) -> SignatureStatus {
    if exe_path == SYSTEM_EXE {
        return SignatureStatus::Signed("Microsoft Windows".to_string());
    }
    if exe_path == UNKNOWN_EXE || exe_path.starts_with("pid:") || !Path::new(exe_path).exists() {
        return SignatureStatus::Unknown;
    }
    let key = exe_path.to_lowercase();
    let cache = SIGNATURE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }

    let status = inspect_file_signature(exe_path);
    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_SIGNATURE_CACHE {
        guard.clear();
    }
    guard.insert(key, status.clone());
    status
}

fn inspect_file_signature(exe_path: &str) -> SignatureStatus {
    if verify_pe_trust_offline(exe_path) {
        let signer = extract_embedded_signer_name(exe_path)
            .unwrap_or_else(|| "Verified".to_string());
        return SignatureStatus::Signed(signer);
    }
    // Windows 内置二进制（如 svchost.exe、explorer.exe）通常通过系统目录 .cat 文件签名
    if let Some(cat_path) = find_system_catalog_for_file(exe_path)
        && verify_pe_trust_offline(&cat_path)
    {
        let signer = extract_embedded_signer_name(&cat_path)
            .unwrap_or_else(|| "Microsoft Windows".to_string());
        return SignatureStatus::Signed(signer);
    }
    SignatureStatus::Unsigned
}

fn verify_pe_trust_offline(path: &str) -> bool {
    let path_w = HSTRING::from(path);
    unsafe {
        let mut file_info = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(path_w.as_ptr()),
            hFile: HANDLE::default(),
            pgKnownSubject: std::ptr::null_mut(),
        };
        let mut data = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
            ..Default::default()
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(
            HWND(-1isize as *mut c_void),
            &mut action,
            &mut data as *mut _ as *mut c_void,
        );
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(
            HWND(-1isize as *mut c_void),
            &mut action,
            &mut data as *mut _ as *mut c_void,
        );
        status == 0
    }
}

fn extract_embedded_signer_name(path: &str) -> Option<String> {
    let path_w = HSTRING::from(path);
    unsafe {
        let mut store = HCERTSTORE::default();
        let mut msg: *mut c_void = std::ptr::null_mut();
        let ok = CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path_w.as_ptr() as *const c_void,
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            None,
            None,
            None,
            Some(&mut store),
            Some(&mut msg),
            None,
        );
        if ok.is_err() || store.is_invalid() {
            if !msg.is_null() {
                let _ = CryptMsgClose(Some(msg));
            }
            return None;
        }

        let mut best_name: Option<String> = None;
        let mut prev = std::ptr::null();
        let enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
        for _ in 0..8 {
            let ctx = CertFindCertificateInStore(store, enc, 0, CERT_FIND_ANY, None, Some(prev));
            if ctx.is_null() {
                break;
            }
            let mut name_buf = [0u16; 256];
            let len = CertGetNameStringW(
                ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                None,
                Some(&mut name_buf),
            );
            if len > 1 {
                let name = String::from_utf16_lossy(&name_buf[..(len as usize - 1)])
                    .trim()
                    .to_string();
                // 跳过常见的根/中间 CA 证书，优先保留叶证书签发主体
                let lower = name.to_ascii_lowercase();
                if !name.is_empty()
                    && !lower.contains("root")
                    && !lower.contains("timestamp")
                    && !lower.contains("authority")
                    && !lower.contains(" ca")
                {
                    best_name = Some(name);
                    let _ = CertFreeCertificateContext(Some(ctx));
                    break;
                }
                if best_name.is_none() && !name.is_empty() {
                    best_name = Some(name);
                }
            }
            prev = ctx;
        }
        if !prev.is_null() {
            let _ = CertFreeCertificateContext(Some(prev));
        }
        let _ = CertCloseStore(Some(store), 0);
        if !msg.is_null() {
            let _ = CryptMsgClose(Some(msg));
        }
        best_name
    }
}

fn find_system_catalog_for_file(path: &str) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let hfile = HANDLE(file.as_raw_handle());
    unsafe {
        let mut hcat_admin: isize = 0;
        let sha256 = HSTRING::from("SHA256");
        if CryptCATAdminAcquireContext2(
            &mut hcat_admin,
            None,
            PCWSTR(sha256.as_ptr()),
            None,
            Some(0),
        )
        .is_err()
        {
            return None;
        }

        let res = (|| -> Option<String> {
            let mut hash_len = 0u32;
            let _ = CryptCATAdminCalcHashFromFileHandle2(
                hcat_admin,
                hfile,
                &mut hash_len,
                None,
                Some(0),
            );
            if hash_len == 0 || hash_len > 256 {
                return None;
            }
            let mut hash = vec![0u8; hash_len as usize];
            CryptCATAdminCalcHashFromFileHandle2(
                hcat_admin,
                hfile,
                &mut hash_len,
                Some(hash.as_mut_ptr()),
                Some(0),
            )
            .ok()?;

            let hcat_info = CryptCATAdminEnumCatalogFromHash(hcat_admin, &hash, Some(0), None);
            if hcat_info == 0 {
                return None;
            }
            let mut cat_info = CATALOG_INFO {
                cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32,
                wszCatalogFile: [0u16; 260],
            };
            let ok = CryptCATCatalogInfoFromContext(hcat_info, &mut cat_info, 0).is_ok();
            let _ = CryptCATAdminReleaseCatalogContext(hcat_admin, hcat_info, 0);
            if !ok {
                return None;
            }
            let end = cat_info
                .wszCatalogFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(cat_info.wszCatalogFile.len());
            let s = String::from_utf16_lossy(&cat_info.wszCatalogFile[..end]);
            if s.is_empty() { None } else { Some(s) }
        })();

        let _ = CryptCATAdminReleaseContext(hcat_admin, 0);
        res
    }
}

/// 读取指定 PID 的完整启动命令行（通过 PEB `ProcessParameters.CommandLine`，支持 64 位进程）。
///
/// 对于系统保护进程（PPL）或已退出进程会安全返回 `None`。
#[cfg(target_pointer_width = "64")]
pub fn query_process_cmdline(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessBasicInfo {
        exit_status: isize,
        peb_base_address: usize,
        affinity_mask: usize,
        base_priority: isize,
        unique_process_id: usize,
        inherited_from_pid: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct UnicodeString64 {
        length: u16,
        max_length: u16,
        _pad: u32,
        buffer: usize,
    }

    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    unsafe {
        let handle =
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let res = (|| -> Option<String> {
            let mut pbi = ProcessBasicInfo::default();
            let mut ret_len = 0u32;
            let status = NtQueryInformationProcess(
                handle,
                0, // ProcessBasicInformation
                &mut pbi as *mut _ as *mut c_void,
                std::mem::size_of::<ProcessBasicInfo>() as u32,
                &mut ret_len,
            );
            if status != 0 || pbi.peb_base_address == 0 {
                return None;
            }

            // x64 PEB + 0x20 = ProcessParameters 指针
            let mut proc_params_ptr: usize = 0;
            ReadProcessMemory(
                handle,
                (pbi.peb_base_address + 0x20) as *const c_void,
                &mut proc_params_ptr as *mut _ as *mut c_void,
                std::mem::size_of::<usize>(),
                None,
            )
            .ok()?;
            if proc_params_ptr == 0 {
                return None;
            }

            // x64 RTL_USER_PROCESS_PARAMETERS + 0x70 = CommandLine (UNICODE_STRING)
            let mut cmd_us = UnicodeString64::default();
            ReadProcessMemory(
                handle,
                (proc_params_ptr + 0x70) as *const c_void,
                &mut cmd_us as *mut _ as *mut c_void,
                std::mem::size_of::<UnicodeString64>(),
                None,
            )
            .ok()?;

            if cmd_us.length == 0 || cmd_us.buffer == 0 {
                return None;
            }
            let char_len = ((cmd_us.length as usize) / 2).min(2048);
            let mut u16_buf = vec![0u16; char_len];
            ReadProcessMemory(
                handle,
                cmd_us.buffer as *const c_void,
                u16_buf.as_mut_ptr() as *mut c_void,
                char_len * 2,
                None,
            )
            .ok()?;

            let s = decode_utf16_zstr(&u16_buf);
            if s.is_empty() { None } else { Some(s) }
        })();

        let _ = CloseHandle(handle);
        res
    }
}

#[cfg(not(target_pointer_width = "64"))]
pub fn query_process_cmdline(_pid: u32) -> Option<String> {
    None
}

/// 获取程序的友好显示名称（带全局缓存）。
///
/// 例如 `C:\Program Files\Google\Chrome\Application\chrome.exe` -> `"Google Chrome"`；
/// 若 PE 无描述字段则优雅回退到文件名。
pub fn friendly_app_title(exe_path: &str) -> String {
    if exe_path == SYSTEM_EXE || exe_path == UNKNOWN_EXE || exe_path.starts_with("pid:") {
        return display_name(exe_path);
    }
    let key = exe_path.to_lowercase();
    let cache = FRIENDLY_NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }

    let resolved = query_pe_friendly_name(exe_path).unwrap_or_else(|| {
        let base = display_name(exe_path);
        base.strip_suffix(".exe")
            .or_else(|| base.strip_suffix(".EXE"))
            .unwrap_or(&base)
            .to_string()
    });
    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_FRIENDLY_NAME_CACHE {
        guard.clear();
    }
    guard.insert(key, resolved.clone());
    resolved
}

/// 从磁盘上的 `.exe` 读取 PE 版本信息里的 `FileDescription` 或 `ProductName`。
fn query_pe_friendly_name(exe_path: &str) -> Option<String> {
    if !Path::new(exe_path).exists() {
        return None;
    }
    let path_w = HSTRING::from(exe_path);
    unsafe {
        let mut dummy = 0u32;
        let size = GetFileVersionInfoSizeW(PCWSTR(path_w.as_ptr()), Some(&mut dummy));
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(
            PCWSTR(path_w.as_ptr()),
            Some(0),
            size,
            data.as_mut_ptr() as *mut c_void,
        )
        .is_err()
        {
            return None;
        }

        // 读取语言/代码页表；同时追加中文(080404B0)与英文(040904B0)常用兜底
        let mut lang_pages: Vec<(u16, u16)> = Vec::new();
        let mut trans_ptr: *mut c_void = std::ptr::null_mut();
        let mut trans_len: u32 = 0;
        let query_trans = HSTRING::from("\\VarFileInfo\\Translation");
        if VerQueryValueW(
            data.as_ptr() as *const c_void,
            PCWSTR(query_trans.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
            && !trans_ptr.is_null()
            && trans_len >= 4
        {
            let count = (trans_len as usize) / 4;
            let pairs = std::slice::from_raw_parts(trans_ptr as *const u16, count * 2);
            for chunk in pairs.as_chunks::<2>().0 {
                lang_pages.push((chunk[0], chunk[1]));
            }
        }
        lang_pages.push((0x0804, 0x04B0));
        lang_pages.push((0x0409, 0x04B0));
        lang_pages.push((0x0409, 0x04E4));

        for field in ["FileDescription", "ProductName"] {
            for &(lang, cp) in &lang_pages {
                let sub = HSTRING::from(format!(
                    "\\StringFileInfo\\{lang:04x}{cp:04x}\\{field}"
                ));
                let mut val_ptr: *mut c_void = std::ptr::null_mut();
                let mut val_len: u32 = 0;
                if VerQueryValueW(
                    data.as_ptr() as *const c_void,
                    PCWSTR(sub.as_ptr()),
                    &mut val_ptr,
                    &mut val_len,
                )
                .as_bool()
                    && !val_ptr.is_null()
                    && val_len > 1
                {
                    let slice = std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize);
                    let cleaned = decode_utf16_zstr(slice);
                    if is_good_display_title(&cleaned) {
                        return Some(cleaned);
                    }
                }
            }
        }
    }
    None
}

/// 将 PE VersionInfo 返回的 UTF-16 切片在首个 NUL 处安全截断，并剔除控制字符。
fn decode_utf16_zstr(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let raw = String::from_utf16_lossy(&slice[..end]);
    raw.chars()
        .take_while(|c| !c.is_control() && *c != '\u{FFFD}')
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_good_display_title(s: &str) -> bool {
    if s.len() < 2 {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    // 过滤部分程序填的无效占位描述
    !matches!(
        lower.as_str(),
        "todo" | "application" | "unknown" | "executable" | "microsoft windows"
    )
}

/// 尝试提取指定可执行文件的真实 32×32 RGBA 图标（不含默认回退图，方便 UI 共享默认纹理）。
pub fn extract_real_app_icon(exe_path: &str) -> Option<AppIconRgba> {
    if exe_path == SYSTEM_EXE || exe_path == UNKNOWN_EXE || exe_path.starts_with("pid:") {
        return None;
    }
    if Path::new(exe_path).exists() {
        extract_shell_icon_rgba(exe_path)
    } else {
        None
    }
}

/// 生成三种共享默认回退图标之一（System / Unknown / Generic App）。
pub fn make_fallback_icon(kind: FallbackIconKind) -> AppIconRgba {
    match kind {
        FallbackIconKind::System => {
            fallback_icon([0x64, 0x74, 0x8B], [0xE2, 0xE8, 0xF0], FallbackKind::Chip)
        }
        FallbackIconKind::Unknown => {
            fallback_icon([0x47, 0x55, 0x69], [0x94, 0xA3, 0xB8], FallbackKind::Globe)
        }
        FallbackIconKind::GenericApp => {
            fallback_icon([0x33, 0x41, 0x55], [0x38, 0xBD, 0xF8], FallbackKind::App)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FallbackIconKind {
    System,
    Unknown,
    GenericApp,
}

/// 提取指定可执行文件的 32×32 RGBA 图标；提取失败时返回与类型匹配的默认矢量风图标。
#[cfg(test)]
pub fn extract_app_icon(exe_path: &str) -> AppIconRgba {
    if exe_path == SYSTEM_EXE {
        return make_fallback_icon(FallbackIconKind::System);
    }
    if exe_path == UNKNOWN_EXE {
        return make_fallback_icon(FallbackIconKind::Unknown);
    }
    extract_real_app_icon(exe_path).unwrap_or_else(|| make_fallback_icon(FallbackIconKind::GenericApp))
}

fn extract_shell_icon_rgba(exe_path: &str) -> Option<AppIconRgba> {
    let path_w = HSTRING::from(exe_path);
    unsafe {
        let mut shfi = SHFILEINFOW::default();
        let ret = SHGetFileInfoW(
            PCWSTR(path_w.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ret == 0 || shfi.hIcon.is_invalid() {
            return None;
        }
        let result = hicon_to_rgba(shfi.hIcon);
        let _ = DestroyIcon(shfi.hIcon);
        result
    }
}

unsafe fn hicon_to_rgba(hicon: HICON) -> Option<AppIconRgba> {
    unsafe {
        let mut info = ICONINFO::default();
        if GetIconInfo(hicon, &mut info).is_err() {
            return None;
        }
        let color_bmp = info.hbmColor;
        let mask_bmp = info.hbmMask;

        let res = (|| -> Option<AppIconRgba> {
            if color_bmp.is_invalid() {
                return None;
            }
            let mut bm = BITMAP::default();
            let got = GetObjectW(
                HGDIOBJ(color_bmp.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut c_void),
            );
            if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
                return None;
            }

            let w = bm.bmWidth as usize;
            let h = bm.bmHeight as usize;
            let hdc = GetDC(None);
            if hdc.is_invalid() {
                return None;
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut pixels = vec![0u8; w * h * 4];
            let lines = GetDIBits(
                hdc,
                color_bmp,
                0,
                h as u32,
                Some(pixels.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            // 若颜色位图全部 alpha == 0（旧版非 ARGB 图标），读取 mask 位图还原透明度
            let has_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
            let mut mask_pixels = if !has_alpha && !mask_bmp.is_invalid() {
                let mut m = vec![0u8; w * h * 4];
                let mut mask_bmi = bmi;
                let ok = GetDIBits(
                    hdc,
                    mask_bmp,
                    0,
                    h as u32,
                    Some(m.as_mut_ptr() as *mut c_void),
                    &mut mask_bmi,
                    DIB_RGB_COLORS,
                );
                if ok > 0 { Some(m) } else { None }
            } else {
                None
            };

            let _ = ReleaseDC(None, hdc);
            if lines == 0 {
                return None;
            }

            // BGRA -> RGBA
            for (idx, px) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px.swap(0, 2);
                if !has_alpha {
                    if let Some(ref m) = mask_pixels {
                        // mask 中白色(255)为透明，黑色(0)为不透明
                        px[3] = if m[idx * 4] > 127 { 0 } else { 255 };
                    } else {
                        px[3] = 255;
                    }
                }
            }
            let _ = mask_pixels.take();

            Some(AppIconRgba {
                width: w,
                height: h,
                rgba: pixels,
            })
        })();

        if !color_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        }
        if !mask_bmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        }
        res
    }
}

#[derive(Clone, Copy)]
enum FallbackKind {
    App,
    Chip,
    Globe,
}

fn fallback_icon(bg: [u8; 3], fg: [u8; 3], kind: FallbackKind) -> AppIconRgba {
    let s = ICON_DIM as f32;
    let mut px = vec![0u8; ICON_DIM * ICON_DIM * 4];
    for y in 0..ICON_DIM {
        for x in 0..ICON_DIM {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = (fx - s * 0.5).abs() - (s * 0.5 - 7.0);
            let dy = (fy - s * 0.5).abs() - (s * 0.5 - 7.0);
            let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - 5.0;
            let alpha = (0.5 - dist).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let mut rgb = bg;
            let cx = (fx - s * 0.5).abs();
            let cy = (fy - s * 0.5).abs();
            let draw_fg = match kind {
                FallbackKind::Chip => {
                    (cx <= 6.0 && cy <= 6.0 && (cx >= 3.5 || cy >= 3.5)) || (cx <= 1.8 && cy <= 1.8)
                }
                FallbackKind::Globe => {
                    let r = (cx * cx + cy * cy).sqrt();
                    (r - 7.0).abs() <= 1.2 || (cy <= 0.9 && r <= 7.0) || (cx <= 0.9 && r <= 7.0)
                }
                FallbackKind::App => {
                    ((cx >= 4.5 || cy >= 3.5) && cy <= 5.5 && cx <= 6.5)
                        || ((9.0..=23.0).contains(&fx) && (fy - 12.0).abs() <= 1.0)
                }
            };
            if draw_fg {
                rgb = fg;
            }
            let idx = (y * ICON_DIM + x) * 4;
            px[idx] = rgb[0];
            px[idx + 1] = rgb[1];
            px[idx + 2] = rgb[2];
            px[idx + 3] = (alpha * 255.0) as u8;
        }
    }
    AppIconRgba {
        width: ICON_DIM,
        height: ICON_DIM,
        rgba: px,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_icon_for_windows_notepad_or_explorer() {
        let exe = "C:\\Windows\\explorer.exe";
        if Path::new(exe).exists() {
            let icon = extract_app_icon(exe);
            assert!(icon.width >= 16 && icon.height >= 16);
            assert_eq!(icon.rgba.len(), icon.width * icon.height * 4);
            let title = friendly_app_title(exe);
            assert!(!title.is_empty());
            let sig = cached_file_signature(exe);
            assert!(
                matches!(sig, SignatureStatus::Signed(_)),
                "expected explorer.exe to be verified as signed, got {sig:?}"
            );
        }
    }

    #[test]
    fn fallback_icon_has_expected_dimensions() {
        let icon = extract_app_icon(SYSTEM_EXE);
        assert_eq!(icon.width, ICON_DIM);
        assert_eq!(icon.height, ICON_DIM);
        assert_eq!(icon.rgba.len(), ICON_DIM * ICON_DIM * 4);
    }

    #[test]
    fn decode_utf16_stops_at_first_nul_and_control_chars() {
        let mut buf: Vec<u16> = "NVIDIA App".encode_utf16().collect();
        buf.push(0);
        buf.extend("FileVersion".encode_utf16());
        assert_eq!(decode_utf16_zstr(&buf), "NVIDIA App");
    }
}
