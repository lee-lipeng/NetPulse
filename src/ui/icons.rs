//! 程序图标 GPU 纹理缓存（按 exe_path 懒加载 + 共享回退纹理 + LRU 容量上限）。
//!
//! 关键优化：
//! - System / Unknown / 无图标程序全局仅共享 3 张默认回退 GPU 纹理，避免重复上传；
//! - 为真实程序图标设置 LRU 上限（128 张），防止长驻多日后 GPU 纹理显存只增不减；
//! - 窗口隐藏到托盘时按最近访问时间修剪旧纹理。

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::backend::app_meta::{FallbackIconKind, extract_real_app_icon, make_fallback_icon};
use crate::backend::sockets::{SYSTEM_EXE, UNKNOWN_EXE};
use crate::icon as app_icon;

const MAX_REAL_APP_ICONS: usize = 128;
const MAX_NEGATIVE_CACHE: usize = 512;

struct CachedIconEntry {
    /// `None` 表示已尝试提取但该路径无自定义图标（直接复用共享回退纹理，避免重复访问磁盘）。
    handle: Option<TextureHandle>,
    last_used: u64,
}

/// 缓存应用自身 Logo 及最近可见进程的真实图标纹理。
#[derive(Default)]
pub struct IconCache {
    brand: Option<TextureHandle>,
    fallback_system: Option<TextureHandle>,
    fallback_unknown: Option<TextureHandle>,
    fallback_generic: Option<TextureHandle>,
    apps: HashMap<String, CachedIconEntry>,
    real_texture_count: usize,
    clock: u64,
}

impl IconCache {
    pub fn brand_texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        self.brand.get_or_insert_with(|| {
            let rgba = app_icon::rgba();
            let img = ColorImage::from_rgba_unmultiplied(
                [app_icon::SIZE as usize, app_icon::SIZE as usize],
                &rgba,
            );
            ctx.load_texture("netpulse-brand-icon", img, TextureOptions::LINEAR)
        })
    }

    pub fn app_texture(&mut self, ctx: &egui::Context, exe_path: &str) -> &TextureHandle {
        if exe_path == SYSTEM_EXE {
            return self.fallback_texture(ctx, FallbackIconKind::System);
        }
        if exe_path == UNKNOWN_EXE {
            return self.fallback_texture(ctx, FallbackIconKind::Unknown);
        }

        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        let key = exe_path.to_lowercase();

        if let Some(entry) = self.apps.get_mut(&key) {
            entry.last_used = now;
        } else {
            if self.real_texture_count >= MAX_REAL_APP_ICONS {
                self.trim_to_recent(MAX_REAL_APP_ICONS - 32);
            } else if self.apps.len() >= MAX_NEGATIVE_CACHE {
                self.apps.retain(|_, v| v.handle.is_some());
            }

            let handle = extract_real_app_icon(exe_path).map(|icon| {
                let img = ColorImage::from_rgba_unmultiplied([icon.width, icon.height], &icon.rgba);
                self.real_texture_count += 1;
                ctx.load_texture(format!("app-icon:{key}"), img, TextureOptions::LINEAR)
            });
            self.apps.insert(
                key.clone(),
                CachedIconEntry {
                    handle,
                    last_used: now,
                },
            );
        }

        if self.apps.get(&key).and_then(|e| e.handle.as_ref()).is_some() {
            return self
                .apps
                .get(&key)
                .and_then(|e| e.handle.as_ref())
                .expect("verified icon handle exists");
        }
        self.fallback_texture(ctx, FallbackIconKind::GenericApp)
    }

    /// 仅保留最近访问过的至多 `keep_real` 张真实程序图标纹理，释放冷门进程的 GPU 纹理。
    pub fn trim_to_recent(&mut self, keep_real: usize) {
        if self.real_texture_count <= keep_real {
            return;
        }
        let mut real_keys: Vec<(String, u64)> = self
            .apps
            .iter()
            .filter_map(|(k, v)| v.handle.as_ref().map(|_| (k.clone(), v.last_used)))
            .collect();
        if real_keys.len() <= keep_real {
            self.real_texture_count = real_keys.len();
            return;
        }
        real_keys.sort_unstable_by_key(|&(_, ts)| ts);
        let remove_count = real_keys.len() - keep_real;
        for (k, _) in real_keys.into_iter().take(remove_count) {
            if self.apps.remove(&k).and_then(|e| e.handle).is_some() {
                self.real_texture_count = self.real_texture_count.saturating_sub(1);
            }
        }
    }

    fn fallback_texture(&mut self, ctx: &egui::Context, kind: FallbackIconKind) -> &TextureHandle {
        let (slot, name) = match kind {
            FallbackIconKind::System => (&mut self.fallback_system, "netpulse-fallback-system"),
            FallbackIconKind::Unknown => (&mut self.fallback_unknown, "netpulse-fallback-unknown"),
            FallbackIconKind::GenericApp => (&mut self.fallback_generic, "netpulse-fallback-app"),
        };
        slot.get_or_insert_with(|| {
            let icon = make_fallback_icon(kind);
            let img = ColorImage::from_rgba_unmultiplied([icon.width, icon.height], &icon.rgba);
            ctx.load_texture(name, img, TextureOptions::LINEAR)
        })
    }
}
