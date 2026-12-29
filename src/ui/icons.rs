//! 程序图标 GPU 纹理缓存（按 exe_path 懒加载，每个程序仅提取一次）。

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::backend::app_meta::extract_app_icon;
use crate::icon as app_icon;

/// 缓存应用自身 Logo 及所有出现过的进程真实图标纹理。
#[derive(Default)]
pub struct IconCache {
    brand: Option<TextureHandle>,
    apps: HashMap<String, TextureHandle>,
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
        let key = exe_path.to_lowercase();
        self.apps.entry(key.clone()).or_insert_with(|| {
            let icon = extract_app_icon(exe_path);
            let img = ColorImage::from_rgba_unmultiplied([icon.width, icon.height], &icon.rgba);
            ctx.load_texture(format!("app-icon:{key}"), img, TextureOptions::LINEAR)
        })
    }
}
