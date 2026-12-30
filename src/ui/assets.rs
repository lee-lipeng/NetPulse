//! 界面资源缓存。GPU 纹理由 UI 线程维护，文件查询通过有界队列异步返回。

mod loader;
use crate::types::SignatureStatus;
use loader::{Asset, Kind, Loader};
use std::collections::{HashMap, HashSet};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::backend::app_meta::{FallbackIconKind, make_fallback_icon};
use crate::backend::sockets::{SYSTEM_EXE, UNKNOWN_EXE};
use crate::icon as app_icon;

const MAX_REAL_APP_ICONS: usize = 128;
const MAX_NEGATIVE_CACHE: usize = 512;
const MAX_SIGNATURES: usize = 512;

struct CachedIconEntry {
    /// `None` 表示已尝试提取但该路径无自定义图标（直接复用共享回退纹理，避免重复访问磁盘）。
    handle: Option<TextureHandle>,
    last_used: u64,
}

/// 缓存应用自身 Logo 及最近可见进程的真实图标纹理。
#[derive(Default)]
pub struct AppAssets {
    brand: Option<TextureHandle>,
    fallback_system: Option<TextureHandle>,
    fallback_unknown: Option<TextureHandle>,
    fallback_generic: Option<TextureHandle>,
    apps: HashMap<String, CachedIconEntry>,
    real_texture_count: usize,
    clock: u64,
    loader: Loader,
    signatures: HashMap<String, SignatureStatus>,
    pending_icons: HashSet<String>,
    pending_signatures: HashSet<String>,
}

impl AppAssets {
    /// 任务排满时保留默认图标，队列消费后会请求下一帧再尝试。
    fn receive_assets(&mut self, ctx: &egui::Context) {
        while let Ok((key, asset)) = self.loader.results.try_recv() {
            match asset {
                Asset::Icon(icon) => {
                    self.pending_icons.remove(&key);
                    if self.real_texture_count >= MAX_REAL_APP_ICONS {
                        self.trim_to_recent(MAX_REAL_APP_ICONS * 3 / 4);
                    }
                    if self.apps.len() >= MAX_NEGATIVE_CACHE {
                        self.apps.retain(|_, value| value.handle.is_some());
                    }
                    let handle = icon.map(|icon| {
                        let img = ColorImage::from_rgba_unmultiplied(
                            [icon.width, icon.height],
                            &icon.rgba,
                        );
                        self.real_texture_count += 1;
                        ctx.load_texture(format!("app-icon:{key}"), img, TextureOptions::LINEAR)
                    });
                    self.apps.insert(
                        key,
                        CachedIconEntry {
                            handle,
                            last_used: self.clock,
                        },
                    );
                }
                Asset::Signature(status) => {
                    self.pending_signatures.remove(&key);
                    if self.signatures.len() >= MAX_SIGNATURES {
                        self.signatures.clear();
                    }
                    self.signatures.insert(key, status);
                }
            }
        }
    }

    pub fn file_signature(
        &mut self,
        ctx: &egui::Context,
        exe_path: &str,
    ) -> Option<SignatureStatus> {
        self.receive_assets(ctx);
        let key = exe_path.to_lowercase();
        if let Some(status) = self.signatures.get(&key) {
            return Some(status.clone());
        }
        if !self.pending_signatures.contains(&key)
            && self.loader.request(ctx, &key, Kind::Signature)
        {
            self.pending_signatures.insert(key);
        }
        None
    }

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

        self.receive_assets(ctx);
        self.clock = self.clock.wrapping_add(1);
        let key = exe_path.to_lowercase();
        if let Some(entry) = self.apps.get_mut(&key) {
            entry.last_used = self.clock;
        } else if !self.pending_icons.contains(&key) && self.loader.request(ctx, &key, Kind::Icon) {
            self.pending_icons.insert(key.clone());
        }
        // 先创建通用纹理，随后可只读借用程序纹理或回退纹理。
        self.fallback_texture(ctx, FallbackIconKind::GenericApp);
        self.apps
            .get(&key)
            .and_then(|entry| entry.handle.as_ref())
            .or(self.fallback_generic.as_ref())
            .expect("通用纹理已初始化")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn missing_files_are_cached_and_requests_are_coalesced() {
        let mut assets = AppAssets::default();
        let ctx = egui::Context::default();
        let key = "pid:123";
        for _ in 0..100 {
            assets.app_texture(&ctx, key);
            assets.file_signature(&ctx, key);
            assert!(assets.pending_icons.len() <= 1 && assets.pending_signatures.len() <= 1);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !assets.pending_icons.is_empty() || !assets.pending_signatures.is_empty() {
            assets.receive_assets(&ctx);
            assert!(Instant::now() < deadline, "后台查询未按时返回");
            std::thread::yield_now();
        }
        assert_eq!(assets.apps.len(), 1);
        assert_eq!(assets.real_texture_count, 0);
        assert_eq!(
            assets.file_signature(&ctx, key),
            Some(SignatureStatus::Unknown)
        );
    }
}
