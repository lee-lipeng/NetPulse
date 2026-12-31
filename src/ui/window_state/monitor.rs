//! 仅查询 eframe 当前持有的原生窗口，避免按标题匹配到其他进程。

use eframe::egui::{Pos2, Rect};
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
    MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::USER_DEFAULT_SCREEN_DPI;

use super::Screen;

pub(super) fn screen(frame: &eframe::Frame, origin: Option<Pos2>) -> Option<Screen> {
    let handle = frame.window_handle().ok()?;
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return None;
    };
    let hwnd = HWND(win.hwnd.get() as _);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // 窗口句柄仅在当前 UI 回调内借用。原屏幕断开时优先采用系统迁移后的显示器。
    let dpi = unsafe {
        let current = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let target = origin
            .map(|p| {
                MonitorFromPoint(
                    POINT {
                        x: p.x as i32,
                        y: p.y as i32,
                    },
                    MONITOR_DEFAULTTONULL,
                )
            })
            .filter(|monitor| !monitor.is_invalid())
            .unwrap_or(current);
        GetMonitorInfoW(target, &mut info).ok().ok()?;
        if current == target {
            GetDpiForWindow(hwnd)
        } else {
            let (mut x, mut y) = (0, 0);
            GetDpiForMonitor(target, MDT_EFFECTIVE_DPI, &mut x, &mut y).ok()?;
            x
        }
    };
    let area = info.rcWork;
    let work = Rect::from_min_max(
        Pos2::new(area.left as f32, area.top as f32),
        Pos2::new(area.right as f32, area.bottom as f32),
    );
    (dpi > 0 && work.is_positive()).then_some(Screen {
        work,
        scale: dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32,
    })
}
