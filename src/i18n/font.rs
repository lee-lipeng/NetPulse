//! 自动加载 Windows 原生现代中文字体，避免中文乱码且不增大二进制体积。
//!
//! 优先通过 Win32 只读共享内存映射（`CreateFileMappingW` + `MapViewOfFile`）零拷贝挂载系统字库：
//! - 避免把 18+ MB 的 `msyh.ttc` 全量读入进程私有堆以及被 `epaint` 二次深拷贝；
//! - 由操作系统按需缺页加载实际使用的少量字形页，并作为系统只读共享页复用。

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

const CJK_FONT_KEY: &str = "netpulse-system-cjk";

enum LoadedFont {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}

/// 依次尝试加载清晰现代的 Windows 系统字体（优先微软雅黑 / 黑体 / 宋体）。
pub fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Some((loaded, path)) = load_windows_cjk_font() {
        tracing::info!("loaded system CJK font: {}", path.display());
        let font_data = match loaded {
            LoadedFont::Static(bytes) => FontData::from_static(bytes),
            LoadedFont::Owned(bytes) => FontData::from_owned(bytes),
        };
        fonts
            .font_data
            .insert(CJK_FONT_KEY.to_owned(), Arc::new(font_data));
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

fn load_windows_cjk_font() -> Option<(LoadedFont, PathBuf)> {
    // 同一进程生命周期内仅映射一次只读系统字库视图
    static MAPPED_FONT: OnceLock<Option<(&'static [u8], PathBuf)>> = OnceLock::new();
    if let Some((bytes, path)) = MAPPED_FONT.get_or_init(try_mmap_windows_cjk_font) {
        return Some((LoadedFont::Static(bytes), path.clone()));
    }

    // 极端环境下回退为常规文件读取
    for p in candidate_font_paths() {
        if let Ok(bytes) = std::fs::read(&p)
            && !bytes.is_empty()
        {
            return Some((LoadedFont::Owned(bytes), p));
        }
    }
    None
}

fn candidate_font_paths() -> Vec<PathBuf> {
    let Some(windir) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")) else {
        return Vec::new();
    };
    let fonts_dir = PathBuf::from(windir).join("Fonts");
    [
        "msyh.ttc",
        "msyh.ttf",
        "msyhl.ttc",
        "simhei.ttf",
        "simsun.ttc",
        "Deng.ttf",
    ]
    .into_iter()
    .map(|name| fonts_dir.join(name))
    .collect()
}

#[cfg(windows)]
fn try_mmap_windows_cjk_font() -> Option<(&'static [u8], PathBuf)> {
    for path in candidate_font_paths() {
        if let Some(slice) = mmap_readonly_file(&path) {
            return Some((slice, path));
        }
    }
    None
}

#[cfg(not(windows))]
fn try_mmap_windows_cjk_font() -> Option<(&'static [u8], PathBuf)> {
    None
}

/// 将只读系统字体文件映射为进程生命周期内常驻的共享只读切片（0 私有提交内存）。
#[cfg(windows)]
fn mmap_readonly_file(path: &Path) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
    };
    use windows::core::PCWSTR;

    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if len == 0 {
        return None;
    }

    unsafe {
        let mapping = CreateFileMappingW(
            HANDLE(file.as_raw_handle()),
            None,
            PAGE_READONLY,
            0,
            0,
            PCWSTR::null(),
        )
        .ok()?;

        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len);
        // 关闭文件句柄与映射对象句柄不影响已建立的内存视图（由 OS 在进程退出时统一回收）
        let _ = CloseHandle(mapping);
        drop(file);

        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(view.Value as *const u8, len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_windows_cjk_font_and_lays_out_chinese() {
        let loaded = load_windows_cjk_font();
        assert!(loaded.is_some(), "expected a Windows CJK system font");
        #[cfg(windows)]
        assert!(
            matches!(loaded, Some((LoadedFont::Static(_), _))),
            "expected Windows CJK font to be zero-copy memory-mapped"
        );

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
        assert!(
            width > 70.0,
            "unexpected Chinese text layout width: {width}"
        );
    }
}
