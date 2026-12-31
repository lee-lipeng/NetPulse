//! 窗口记忆保存用户选择的正常尺寸，工作区和 DPI 变化只影响当前显示的矩形。

mod monitor;

use eframe::egui::{self, Pos2, Rect, Vec2, ViewportBuilder, ViewportCommand, ViewportInfo};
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
        // 主界面采用纯色填充，省去全屏逐像素的渐变抖动计算。
        dithering: false,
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
    // 创建前无法从逻辑坐标唯一反推出混合 DPI 的目标屏，此时由首帧按物理位置校正。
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
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct WindowState {
    outer_position_pixels: Option<Pos2>,
    inner_size_points: Option<Vec2>,
    maximized: bool,
}

impl WindowState {
    fn save(&self, storage: &mut dyn Storage) {
        // 开机静默启动或一直处于最大化时，没有新的普通窗口矩形，保留原记录。
        if self.inner_size_points.is_some() {
            eframe::set_value(storage, WINDOW_KEY, self);
        }
    }
}

/// 工作区和窗口原点均使用虚拟桌面物理像素，负坐标也是有效位置。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Screen {
    work: Rect,
    scale: f32,
}

impl Screen {
    fn minimum(self) -> Vec2 {
        (MIN_SIZE * self.scale).round().min(self.work.size())
    }

    fn fit(self, position: Option<Pos2>, size: Vec2) -> Rect {
        let size = (size * self.scale).round().min(self.work.size());
        let last = (self.work.max - size).max(self.work.min);
        let origin = position
            .unwrap_or_else(|| self.work.center() - size * 0.5)
            .round()
            .clamp(self.work.min, last);
        Rect::from_min_size(origin, size)
    }
}

#[derive(Default)]
pub(super) struct WindowPlacement {
    saved: WindowState,
    screen: Option<Screen>,
    restoring: bool,
    last_correction: Option<(Rect, Rect)>,
}

impl WindowPlacement {
    pub(super) fn load(storage: Option<&dyn Storage>) -> Self {
        let saved = storage
            .and_then(|s| eframe::get_value::<WindowState>(s, WINDOW_KEY))
            .filter(|s| s.inner_size_points.is_some_and(usable_size))
            .unwrap_or_default();
        Self {
            saved: WindowState {
                outer_position_pixels: saved.outer_position_pixels.filter(|p| p.is_finite()),
                ..saved
            },
            ..Default::default()
        }
    }

    pub(super) fn suspend(&mut self) {
        self.restoring = true;
        self.last_correction = None;
    }

    pub(super) fn update(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let first = self.screen.is_none();
        let origin = self
            .saved
            .outer_position_pixels
            .filter(|_| first || (self.restoring && !self.saved.maximized));
        let Some(screen) = monitor::screen(frame, origin) else {
            return;
        };
        let changed = self.screen != Some(screen);
        let scale = ctx.pixels_per_point();
        let correction = ctx.input(|i| self.reconcile(i.viewport(), scale, screen));
        // 不能在 ctx.input 的读锁中写入视口命令。先更新最小值，才能缩到小屏任务栏以内。
        if changed && self.screen == Some(screen) {
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(screen.minimum() / scale));
        }
        if let Some(rect) = correction {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(rect.size() / scale));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(rect.min / scale));
        }
    }

    fn reconcile(&mut self, viewport: &ViewportInfo, scale: f32, screen: Screen) -> Option<Rect> {
        if viewport.minimized == Some(true) {
            self.suspend();
            return None;
        }
        let previous = self.screen;
        let mut preferred = self.saved.inner_size_points.unwrap_or(DEFAULT_SIZE);
        if viewport.maximized == Some(true) {
            self.screen = Some(screen);
            // 最大化后可通过系统快捷键跨屏移动，还原时应留在新屏，保留原来的正常尺寸。
            if previous.is_some_and(|old| old != screen)
                && self
                    .saved
                    .outer_position_pixels
                    .is_some_and(|p| !screen.work.contains(p))
            {
                self.saved.outer_position_pixels = Some(screen.fit(None, preferred).min);
            }
            self.saved.maximized = true;
            self.suspend();
            return None;
        }
        let inner = viewport.inner_rect?;
        let current = Rect::from_min_size(
            (viewport.outer_rect?.min * scale).round(),
            (inner.size() * scale).round(),
        );
        if !current.is_finite() {
            return None;
        }
        // 启动初期视口信息可能不完整，取得有效矩形后才能结束首次恢复。
        self.screen = Some(screen);
        let resume = previous.is_none() || self.restoring || self.saved.maximized;
        self.saved.maximized = false;
        let min = screen.minimum();
        let too_small = current.width() + 1.0 < min.x || current.height() + 1.0 < min.y;
        let too_large =
            current.width() > screen.work.width() || current.height() > screen.work.height();
        // 仅在环境切换或尺寸失效时重新定位，普通拖动时允许用户将窗口跨屏摆放。
        let origin = if resume || (too_small && previous == Some(screen)) {
            self.saved.outer_position_pixels
        } else {
            Some(current.min)
        };
        let fitted = screen.fit(origin, preferred);
        if (resume || previous != Some(screen) || too_small || too_large) && current != fitted {
            // 平台若拒绝调整，避免同一对矩形互相触发无限重绘。
            let change = (current, fitted);
            if self.last_correction.replace(change) != Some(change) {
                self.saved.outer_position_pixels = Some(fitted.min);
                self.restoring = true;
                return Some(fitted);
            }
            return None;
        }
        self.last_correction = None;
        self.restoring = false;
        // 分轴记录用户调整。小屏只裁掉高度时，拖动宽度不应覆盖原先的高度，反之亦然。
        let logical = (inner.size() * (scale / screen.scale)).max(MIN_SIZE);
        if current.width() != fitted.width() {
            preferred.x = logical.x;
        }
        if current.height() != fitted.height() {
            preferred.y = logical.y;
        }
        self.saved.inner_size_points = Some(preferred);
        self.saved.outer_position_pixels = Some(current.min);
        None
    }

    pub(super) fn save(&self, storage: &mut dyn Storage) {
        self.saved.save(storage);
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

    fn active_window() -> (WindowPlacement, Screen) {
        let screen = Screen {
            work: Rect::from_min_size(pos2(-2560.0, 0.0), vec2(5120.0, 1440.0)),
            scale: 1.25,
        };
        let placement = WindowPlacement {
            screen: Some(screen),
            ..Default::default()
        };
        (placement, screen)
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
        let (mut state, screen) = active_window();
        let size = vec2(1050.0, 635.0);
        state.reconcile(&viewport(size), 1.25, screen);
        state.save(&mut storage);
        let original = storage.0.clone();
        let mut minimized = viewport(vec2(190.0, 32.0));
        minimized.minimized = Some(true);
        state.reconcile(&minimized, 1.25, screen);
        state.reconcile(&ViewportInfo::default(), 1.25, screen);
        state.reconcile(&viewport(vec2(190.0, 77.0)), 1.25, screen);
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
        let (mut state, screen) = active_window();
        state.save(&mut storage);
        assert_eq!(storage.0.as_deref(), Some("previous"));
        state.reconcile(&viewport(DEFAULT_SIZE), 1.25, screen);
        let mut maximized = viewport(vec2(1536.0, 864.0));
        maximized.maximized = Some(true);
        state.reconcile(&maximized, 1.25, screen);
        state.reconcile(
            &ViewportInfo {
                minimized: Some(true),
                ..Default::default()
            },
            1.25,
            screen,
        );
        state.save(&mut storage);
        let persisted: WindowState = eframe::get_value(&storage, "window").unwrap();
        assert_eq!(persisted.inner_size_points, Some(DEFAULT_SIZE));
        assert!(persisted.maximized);
        state.reconcile(&viewport(DEFAULT_SIZE), 1.25, screen);
        assert!(!state.saved.maximized);
        assert_eq!(state.saved.inner_size_points, Some(DEFAULT_SIZE));
        state.reconcile(&viewport(MIN_SIZE), 1.25, screen);
        assert_eq!(state.saved.inner_size_points, Some(MIN_SIZE));
    }

    #[test]
    fn transient_ui_zoom_does_not_shrink_the_next_window() {
        let (mut state, screen) = active_window();
        state.reconcile(&viewport(DEFAULT_SIZE / 2.0), 2.5, screen);
        assert_eq!(state.saved.inner_size_points, Some(DEFAULT_SIZE));
        assert_eq!(
            state.saved.outer_position_pixels,
            Some(pos2(-2025.0, 100.0))
        );
    }

    fn measured(bounds: Rect, screen: Screen) -> ViewportInfo {
        let logical = bounds / screen.scale;
        ViewportInfo {
            inner_rect: Some(logical),
            outer_rect: Some(logical),
            native_pixels_per_point: Some(screen.scale),
            ..Default::default()
        }
    }

    #[test]
    fn missing_startup_bounds_do_not_discard_the_saved_rectangle() {
        let (_, screen) = active_window();
        let mut storage = MemoryStorage::default();
        let saved = WindowState {
            outer_position_pixels: Some(pos2(-1700.0, 40.0)),
            inner_size_points: Some(vec2(988.0, 622.0)),
            maximized: false,
        };
        saved.save(&mut storage);
        let mut placement = WindowPlacement::load(Some(&storage));
        assert!(
            placement
                .reconcile(&ViewportInfo::default(), screen.scale, screen)
                .is_none()
        );
        let view = viewport(DEFAULT_SIZE);
        let expected = screen.fit(
            saved.outer_position_pixels,
            saved.inner_size_points.unwrap(),
        );
        assert_eq!(
            placement.reconcile(&view, screen.scale, screen),
            Some(expected)
        );
        assert!(placement.reconcile(&view, screen.scale, screen).is_none());
        assert_eq!(placement.saved.inner_size_points, saved.inner_size_points);
    }

    #[test]
    fn resizing_one_axis_preserves_the_other_clipped_axis() {
        let large = Screen {
            work: Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1032.0)),
            scale: 1.0,
        };
        for (work, resized, expected) in [
            (
                vec2(1366.0, 550.0),
                vec2(1040.0, 550.0),
                vec2(1040.0, 740.0),
            ),
            (vec2(900.0, 940.0), vec2(900.0, 680.0), vec2(1180.0, 680.0)),
        ] {
            let screen = Screen {
                work: Rect::from_min_size(Pos2::ZERO, work),
                scale: 1.0,
            };
            let mut state = WindowPlacement::default();
            let first = screen.fit(None, DEFAULT_SIZE);
            state.reconcile(&measured(first, screen), 1.0, screen);
            let view = measured(Rect::from_min_size(first.min, resized), screen);
            assert!(state.reconcile(&view, 1.0, screen).is_none());
            assert_eq!(state.saved.inner_size_points, Some(expected));
            assert_eq!(state.reconcile(&view, 1.0, large).unwrap().size(), expected);
        }
    }

    #[test]
    fn moving_a_maximized_window_restores_it_on_the_new_monitor() {
        let (mut state, first) = active_window();
        let second = Screen {
            work: Rect::from_min_size(pos2(2560.0, 0.0), vec2(1920.0, 1032.0)),
            scale: 1.0,
        };
        let size = vec2(1008.0, 632.0);
        state.reconcile(&viewport(size), first.scale, first);
        for screen in [first, second] {
            let mut view = measured(screen.work, screen);
            view.maximized = Some(true);
            assert!(state.reconcile(&view, screen.scale, screen).is_none());
        }
        let restored = state
            .reconcile(&viewport(size), second.scale, second)
            .unwrap();
        assert_eq!(restored, second.fit(None, size));
        assert!(!state.saved.maximized);
    }

    #[test]
    fn tray_dpi_changes_restore_custom_size_without_recording_a_clipped_size() {
        let normal = Screen {
            work: Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1032.0)),
            scale: 1.0,
        };
        let size = vec2(1008.0, 596.0);
        let origin = pos2(44.0, 32.0);
        let mut placement = WindowPlacement {
            screen: Some(normal),
            ..Default::default()
        };
        let initial = measured(Rect::from_min_size(origin, size), normal);
        assert!(placement.reconcile(&initial, 1.0, normal).is_none());
        for scale in [1.25, 1.5, 1.75, 2.0] {
            placement.suspend();
            let screen = Screen {
                work: Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0 - 48.0 * scale)),
                scale,
            };
            let tiny = measured(
                Rect::from_min_size(Pos2::ZERO, vec2(160.0, 28.0) * scale),
                screen,
            );
            let target = placement.reconcile(&tiny, scale, screen).unwrap();
            assert!(screen.work.contains_rect(target));
            assert_eq!(target.size(), (size * scale).min(screen.work.size()));
            assert!(placement.reconcile(&tiny, scale, screen).is_none());
            assert!(
                placement
                    .reconcile(&measured(target, screen), scale, screen)
                    .is_none()
            );
            let mut storage = MemoryStorage::default();
            placement.save(&mut storage);
            placement = WindowPlacement::load(Some(&storage));
            assert_eq!(placement.saved.inner_size_points, Some(size));
            let original = placement
                .reconcile(&measured(target, normal), 1.0, normal)
                .unwrap();
            assert_eq!(original.size(), size);
            assert!(
                placement
                    .reconcile(&measured(original, normal), 1.0, normal)
                    .is_none()
            );
        }
    }

    #[test]
    fn smaller_secondary_monitor_and_unmaximize_preserve_normal_preference() {
        let mut placement = WindowPlacement::default();
        placement.saved.inner_size_points = Some(DEFAULT_SIZE);
        placement.saved.outer_position_pixels = Some(pos2(-1250.0, 15.0));
        let screen = Screen {
            work: Rect::from_min_max(pos2(-1280.0, 40.0), pos2(0.0, 720.0)),
            scale: 1.5,
        };
        let mut view = measured(screen.work, screen);
        view.maximized = Some(true);
        assert!(placement.reconcile(&view, screen.scale, screen).is_none());
        assert!(placement.saved.maximized);
        view.maximized = Some(false);
        assert!(placement.reconcile(&view, screen.scale, screen).is_none());
        assert!(!placement.saved.maximized);
        assert_eq!(placement.saved.inner_size_points, Some(DEFAULT_SIZE));
        assert_eq!(placement.saved.outer_position_pixels, Some(screen.work.min));
        let primary = Screen {
            work: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 560.0)),
            scale: 1.0,
        };
        let repaired = placement.reconcile(&view, 1.0, primary).unwrap();
        assert_eq!(repaired, primary.work);
    }

    #[test]
    fn moving_between_monitors_does_not_snap_back_or_change_zoom() {
        let primary = Screen {
            work: Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1032.0)),
            scale: 1.0,
        };
        let secondary = Screen {
            work: Rect::from_min_size(pos2(-2560.0, 0.0), vec2(2560.0, 1400.0)),
            scale: 1.5,
        };
        let mut placement = WindowPlacement {
            screen: Some(primary),
            ..Default::default()
        };
        let first = primary.fit(None, DEFAULT_SIZE);
        placement.reconcile(&measured(first, primary), 1.0, primary);
        let moved = Rect::from_min_size(pos2(-1900.0, 30.0), DEFAULT_SIZE);
        let view = measured(moved, secondary);
        let target = placement
            .reconcile(&view, secondary.scale, secondary)
            .unwrap();
        assert_eq!(target.min, moved.min);
        assert_eq!(target.size(), DEFAULT_SIZE * secondary.scale);
        assert!(
            placement
                .reconcile(&measured(target, secondary), secondary.scale, secondary)
                .is_none()
        );
        let dragging = target.translate(vec2(-800.0, 0.0));
        assert!(
            placement
                .reconcile(&measured(dragging, secondary), secondary.scale, secondary)
                .is_none()
        );
    }
}
