//! Windows 全局单实例保护与二次启动唤醒机制。
//!
//! 防止同时运行两个 WinDivert 实例导致数据包重复捕获、流量翻倍与限速互相干扰。

use std::sync::OnceLock;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{PCWSTR, w};

const INSTANCE_MUTEX: PCWSTR = w!("Global\\NetPulseSingleInstanceMutex");
const SHOW_EVENT: PCWSTR = w!("Global\\NetPulseShowWindowEvent");

static SHOW_EVENT_HANDLE: OnceLock<usize> = OnceLock::new();

/// 进程生命周期内持有的单实例互斥句柄。
pub struct InstanceLock {
    #[allow(dead_code)]
    handle: HANDLE,
}

/// 尝试获取单实例锁。
/// - 若已存在运行实例，则向其发送“显示窗口”信号并返回 `None`。
/// - 否则创建监听事件并返回 `Some(InstanceLock)`。
pub fn acquire(wait_for_prev: bool) -> Option<InstanceLock> {
    let attempts = if wait_for_prev { 25 } else { 1 };
    for idx in 0..attempts {
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, INSTANCE_MUTEX) else {
                return None;
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
                if wait_for_prev && idx + 1 < attempts {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                }
                request_show();
                return None;
            }
            if let Ok(event) = CreateEventW(None, false, false, SHOW_EVENT) {
                let _ = SHOW_EVENT_HANDLE.set(event.0 as usize);
            }
            return Some(InstanceLock { handle });
        }
    }
    None
}

/// 在后台线程监听其他实例发来的唤醒请求。
pub fn on_show_request(on_request: impl Fn() + Send + 'static) {
    let Some(&raw) = SHOW_EVENT_HANDLE.get() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("netpulse-show-listener".into())
        .spawn(move || {
            let event = HANDLE(raw as *mut _);
            while unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0 {
                on_request();
            }
        });
}

fn request_show() {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, SHOW_EVENT) {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(event);
            let _ = windows::Win32::Foundation::CloseHandle(event);
        }
    }
}
