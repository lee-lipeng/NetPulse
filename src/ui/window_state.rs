//! 主窗口的启动与记忆。Windows 最小化时的客户区是临时矩形，不能作为下次启动尺寸。

use eframe::egui::{Pos2, Rect, Vec2, ViewportBuilder, ViewportInfo};
use eframe::{NativeOptions, Storage};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CMONITORS, SPI_GETWORKAREA, SystemParametersInfoW, USER_DEFAULT_SCREEN_DPI,
};

const DEFAULT_SIZE: Vec2 = Vec2::new(1180.0, 740.0);
const MIN_SIZE: Vec2 = Vec2::new(960.0, 580.0);

// 与 eframe 的窗口记录兼容，继续由框架处理多屏位置与 DPI 迁移。
const WINDOW_KEY: &str = "window";

pub(crate) fn native_options(start_hidden: bool) -> NativeOptions {
    NativeOptions {
        viewport: ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size(DEFAULT_SIZE)
            .with_min_inner_size(MIN_SIZE)
            .with_visible(!start_hidden),
        // eframe 在读取旧记录之后调用此钩子。拖动时的最小尺寸约束不会修正初始尺寸。
        window_builder: Some(Box::new(repair_placement)),
        // 自动保存和退出时都可能处于最小化状态，改由 App::save 提交最后的正常窗口。
        persist_window: false,
        ..Default::default()
    }
}

fn usable_size(size: Vec2) -> bool {
    // 逻辑尺寸与物理像素往返时，最小窗口可能少于下限不到一个点。
    size.is_finite() && size.x > MIN_SIZE.x - 1.0 && size.y > MIN_SIZE.y - 1.0
}

fn repair_placement(viewport: ViewportBuilder) -> ViewportBuilder {
    // 多屏位置由 eframe 根据原屏幕的 DPI 换算，不能再用主屏坐标裁剪副屏窗口。
    let single_monitor = unsafe { GetSystemMetrics(SM_CMONITORS) } == 1;
    fit_placement(viewport, primary_work_area(), single_monitor)
}

fn fit_placement(
    mut viewport: ViewportBuilder,
    work_area: Option<Rect>,
    single_monitor: bool,
) -> ViewportBuilder {
    if !viewport.inner_size.is_some_and(usable_size) {
        // 最小化会同时写入临时尺寸和屏幕外坐标，不能沿用其中任何一个。
        viewport.inner_size = Some(DEFAULT_SIZE);
        viewport.position = None;
    }
    viewport.position = viewport.position.filter(|pos| pos.is_finite());
    let Some(area) = work_area else {
        return viewport;
    };
    if viewport.position.is_some() && !single_monitor {
        return viewport;
    }

    // eframe 只按整个屏幕裁剪。首次启动和修复旧记录还需留出任务栏。
    let size = viewport.inner_size.unwrap_or(DEFAULT_SIZE).min(area.size());
    let last_origin = (area.max - size).max(area.min);
    let position = match viewport.position {
        Some(pos) => pos.clamp(area.min, last_origin),
        None => area.min + (last_origin - area.min) * 0.5,
    };
    viewport.min_inner_size = Some(MIN_SIZE.min(area.size()));
    viewport.inner_size = Some(size);
    viewport.position = Some(position);
    viewport
}

fn primary_work_area() -> Option<Rect> {
    let mut area = RECT::default();
    // SPI_GETWORKAREA 仅写入本地 RECT，调用结束后不保留指针。
    let dpi = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut area).cast()),
            Default::default(),
        )
        .ok()?;
        GetDpiForSystem()
    };
    if dpi == 0 || area.right <= area.left || area.bottom <= area.top {
        return None;
    }
    let scale = dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32;
    Some(Rect::from_min_max(
        Pos2::new(area.left as f32, area.top as f32) / scale,
        Pos2::new(area.right as f32, area.bottom as f32) / scale,
    ))
}

/// 字段沿用 eframe 的 WindowSettings 格式，位置使用物理像素，大小使用逻辑点。
#[derive(Default, serde::Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub(super) struct WindowState {
    outer_position_pixels: Option<Pos2>,
    inner_size_points: Option<Vec2>,
    maximized: bool,
}

impl WindowState {
    pub(super) fn observe(&mut self, viewport: &ViewportInfo, pixels_per_point: f32) {
        if viewport.minimized == Some(true) {
            return;
        }
        if viewport.maximized == Some(true) {
            // 最大化只改变状态，不覆盖之后点击“还原”所需的普通窗口矩形。
            self.maximized = true;
            return;
        }
        let (Some(inner), Some(outer)) = (viewport.inner_rect, viewport.outer_rect) else {
            return;
        };
        // 界面缩放不会随应用重启保留，换算到 Windows 的原生逻辑尺寸。
        let native_scale = viewport.native_pixels_per_point.unwrap_or(pixels_per_point);
        let size = inner.size() * (pixels_per_point / native_scale);
        let position = outer.min * pixels_per_point;
        if usable_size(size) && position.is_finite() {
            self.inner_size_points = Some(size.max(MIN_SIZE));
            self.outer_position_pixels = Some(position.round());
            self.maximized = false;
        }
    }

    pub(super) fn save(&self, storage: &mut dyn Storage) {
        // 开机静默启动或一直处于最大化时，没有新的普通窗口矩形，保留原记录。
        if self.inner_size_points.is_some() {
            eframe::set_value(storage, WINDOW_KEY, self);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Rect, pos2, vec2};

    #[derive(Default)]
    struct MemoryStorage(Option<String>);

    impl Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            assert_eq!(key, "window");
            self.0.clone()
        }

        fn set_string(&mut self, key: &str, value: String) {
            assert_eq!(key, "window");
            self.0 = Some(value);
        }

        fn remove_string(&mut self, _: &str) {
            unreachable!()
        }

        fn flush(&mut self) {}
    }

    fn viewport(size: Vec2) -> ViewportInfo {
        let rect = Rect::from_min_size(pos2(-810.0, 40.0), size);
        ViewportInfo {
            inner_rect: Some(rect),
            outer_rect: Some(rect),
            native_pixels_per_point: Some(1.25),
            ..Default::default()
        }
    }

    #[test]
    fn startup_repairs_minimized_and_invalid_legacy_records_before_creation() {
        // 115 DPI 的最小化窗口为 190 × 32 物理像素，框架读取后会把高度提升到 64 点。
        let minimized = vec2(190.0, 32.0) / (115.0 / 96.0);
        for size in [
            minimized,
            minimized.max(Vec2::splat(64.0)),
            vec2(1200.0, 64.0),
            vec2(100.0, 720.0),
            vec2(f32::NAN, 630.0),
        ] {
            let options = native_options(true);
            assert!(!options.persist_window);
            let old = options
                .viewport
                .with_inner_size(size)
                .with_position([-32000.0, -32000.0]);
            let restored = options.window_builder.unwrap()(old);
            let available = primary_work_area().map_or(DEFAULT_SIZE, |area| area.size());
            assert_eq!(restored.inner_size, Some(DEFAULT_SIZE.min(available)));
            assert_eq!(restored.min_inner_size, Some(MIN_SIZE.min(available)));
            assert_ne!(restored.position, Some(pos2(-32000.0, -32000.0)));
            assert_eq!(restored.visible, Some(false));
        }
    }

    #[test]
    fn first_start_and_legacy_recovery_fit_the_work_area() {
        let initial = native_options(false).viewport;
        let small = Rect::from_min_size(pos2(0.0, 40.0), vec2(1024.0, 728.0));
        let first = fit_placement(initial.clone(), Some(small), false);
        assert_eq!(first.inner_size, Some(small.size()));
        assert_eq!(first.position, Some(small.min));

        let legacy = initial
            .with_inner_size([160.0, 28.0])
            .with_position([-32000.0, -32000.0]);
        let large = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let recovered = fit_placement(legacy.clone(), Some(large), false);
        assert_eq!(recovered.inner_size, Some(DEFAULT_SIZE));
        assert_eq!(recovered.position, Some(pos2(370.0, 170.0)));

        let fallback = fit_placement(legacy, None, true);
        assert_eq!(fallback.inner_size, Some(DEFAULT_SIZE));
        assert_eq!(fallback.position, None);
    }

    #[test]
    fn single_screen_keeps_valid_sizes_and_clamps_to_the_taskbar_at_high_dpi() {
        let viewport = native_options(false)
            .viewport
            .with_inner_size([988.0, 622.0])
            .with_position([12.0, 16.0]);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 720.0));
        let restored = fit_placement(viewport.clone(), Some(area), true);
        assert_eq!(restored.inner_size, viewport.inner_size);
        assert_eq!(restored.position, viewport.position);
        let oversized = viewport.clone().with_inner_size([1024.0, 740.0]);
        let repaired = fit_placement(oversized, Some(area), true);
        assert_eq!(repaired.inner_size, Some(area.size()));
        assert_eq!(repaired.position, Some(area.min));

        let scaled = Rect::from_min_size(pos2(32.0, 0.0), vec2(888.0, 528.0));
        let fitted = fit_placement(viewport, Some(scaled), true);
        assert_eq!(fitted.min_inner_size, Some(scaled.size()));
        assert_eq!(fitted.inner_size, Some(scaled.size()));
        assert_eq!(fitted.position, Some(scaled.min));
    }

    #[test]
    fn valid_custom_window_and_secondary_monitor_survive_startup() {
        let position = pos2(-1100.0, 45.0);
        for size in [MIN_SIZE, vec2(1050.0, 635.0), MIN_SIZE - Vec2::splat(0.25)] {
            let options = native_options(false);
            let old = options
                .viewport
                .with_inner_size(size)
                .with_position(position)
                .with_maximized(true);
            let primary = Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 720.0));
            let restored = fit_placement(old, Some(primary), false);
            assert_eq!(restored.inner_size, Some(size));
            assert_eq!(restored.position, Some(position));
            assert_eq!(restored.maximized, Some(true));
        }
    }

    #[test]
    fn autosave_and_exit_keep_the_last_normal_rectangle() {
        let mut storage = MemoryStorage::default();
        let mut state = WindowState::default();
        let size = vec2(1050.0, 635.0);
        state.observe(&viewport(size), 1.25);
        state.save(&mut storage);
        let original = storage.0.clone();
        let mut minimized = viewport(vec2(190.0, 32.0));
        minimized.minimized = Some(true);
        state.observe(&minimized, 1.25);
        state.observe(&ViewportInfo::default(), 1.25);
        state.observe(&viewport(vec2(190.0, 77.0)), 1.25);
        state.save(&mut storage);
        assert_eq!(storage.0, original);
        let persisted: WindowState = eframe::get_value(&storage, "window").unwrap();
        assert_eq!(persisted.inner_size_points, Some(size));
        assert_eq!(persisted.outer_position_pixels, Some(pos2(-1013.0, 50.0)));
        assert!(!persisted.maximized);
    }

    #[test]
    fn maximization_preserves_the_restore_rectangle_and_hidden_start_preserves_storage() {
        let mut storage = MemoryStorage(Some("previous".to_owned()));
        let mut state = WindowState::default();
        state.save(&mut storage);
        assert_eq!(storage.0.as_deref(), Some("previous"));
        state.observe(&viewport(DEFAULT_SIZE), 1.25);
        let mut maximized = viewport(vec2(1536.0, 864.0));
        maximized.maximized = Some(true);
        state.observe(&maximized, 1.25);
        state.observe(
            &ViewportInfo {
                minimized: Some(true),
                ..Default::default()
            },
            1.25,
        );
        state.save(&mut storage);
        let persisted: WindowState = eframe::get_value(&storage, "window").unwrap();
        assert_eq!(persisted.inner_size_points, Some(DEFAULT_SIZE));
        assert!(persisted.maximized);
        state.observe(&viewport(MIN_SIZE), 1.25);
        assert!(!state.maximized);
        assert_eq!(state.inner_size_points, Some(MIN_SIZE));
    }

    #[test]
    fn transient_ui_zoom_does_not_shrink_the_next_window() {
        let mut state = WindowState::default();
        state.observe(&viewport(DEFAULT_SIZE / 2.0), 2.5);
        assert_eq!(state.inner_size_points, Some(DEFAULT_SIZE));
        assert_eq!(state.outer_position_pixels, Some(pos2(-2025.0, 100.0)));
    }
}
