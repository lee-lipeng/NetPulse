//! 自动加载 Windows 原生现代中文字体，避免中文乱码且不增大二进制体积。

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

const CJK_FONT_KEY: &str = "netpulse-system-cjk";

/// 依次尝试加载清晰现代的 Windows 系统字体（优先微软雅黑 UI / 微软雅黑 / 黑体）。
pub fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Some((font_bytes, path)) = load_windows_cjk_font() {
        tracing::info!("loaded system CJK font: {}", path.display());
        fonts.font_data.insert(
            CJK_FONT_KEY.to_owned(),
            Arc::new(FontData::from_owned(font_bytes)),
        );
        // 作为回退字体追加在后方，保持西文与数字由 egui 原生现代字体渲染
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push(CJK_FONT_KEY.to_owned());
        }
    } else {
        tracing::warn!("no Windows CJK system font found; Chinese glyphs may not render");
    }

    ctx.set_fonts(fonts);
}

fn load_windows_cjk_font() -> Option<(Vec<u8>, PathBuf)> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let fonts_dir = PathBuf::from(windir).join("Fonts");
    let candidates = [
        "msyh.ttc",
        "msyh.ttf",
        "msyhl.ttc",
        "simhei.ttf",
        "simsun.ttc",
        "Deng.ttf",
    ];
    for name in candidates {
        let p = fonts_dir.join(name);
        if let Ok(bytes) = std::fs::read(&p) && !bytes.is_empty() {
            return Some((bytes, p));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_windows_cjk_font_and_lays_out_chinese() {
        let loaded = load_windows_cjk_font();
        assert!(loaded.is_some(), "expected a Windows CJK system font");

        let ctx = egui::Context::default();
        install_system_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();

        let width = ctx.fonts_mut(|f| {
            f.layout_no_wrap(
                "流量监控限速".to_owned(),
                egui::FontId::proportional(16.0),
                egui::Color32::WHITE,
            )
            .size()
            .x
        });
        // 6 个中文全角字符在 16pt 下宽度应显著大于豆腐块宽度
        assert!(width > 70.0, "unexpected Chinese text layout width: {width}");
    }
}
