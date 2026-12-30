//! NetPulse 品牌图标渲染器（Geist 瑞士极简 · Pulse Monolith 脉冲方碑）。
//!
//! 采用 4×4 超采样抗锯齿（MSAA）有向距离场（SDF）纯数学绘制，与 `assets/netpulse.svg`
//! 及多分辨率 Windows 图标 `assets/netpulse.ico` 严格保持 1:1 几何一致：
//! - 黑曜石圆角方碑底座（#1B1B20 → #09090B）+ 顶部柔和内高光描边 + 克制翡翠微光
//! - 单笔网络脉搏折线（兼具抽象 N 字标与实时脉搏意象），由纯净亮白过渡至翡翠青
//! - 末端实心实时脉冲圆点，并对 ≤24px 托盘微尺寸做光学加粗补偿

/// 应用主窗口与内置标题栏默认图标分辨率（128×128，高 DPI 下依然锐利）。
pub const SIZE: u32 = 128;

/// 系统托盘专用分辨率（32×32，匹配 Windows 100%~200% DPI 托盘直出）。
pub const TRAY_SIZE: u32 = 32;

const BG_TOP: [f32; 3] = [0x1B as f32, 0x1B as f32, 0x20 as f32];
const BG_BOTTOM: [f32; 3] = [0x09 as f32, 0x09 as f32, 0x0B as f32];
const PULSE_WHITE: [f32; 3] = [0xF4 as f32, 0xF4 as f32, 0xF5 as f32];
const PULSE_EMERALD: [f32; 3] = [0x2D as f32, 0xD4 as f32, 0xBF as f32];

/// 归一化 64×64 设计坐标系中的脉搏折线控制点。
const PULSE_POINTS: [(f32, f32); 6] = [
    (11.5, 36.5),
    (19.5, 36.5),
    (26.5, 17.5),
    (35.5, 46.5),
    (41.5, 30.5),
    (46.5, 30.5),
];

/// 生成默认 `SIZE × SIZE`（128×128）的 RGBA8 像素数据。
pub fn rgba() -> Vec<u8> {
    render_rgba(SIZE)
}

/// 生成系统托盘专用的 `TRAY_SIZE × TRAY_SIZE`（32×32）RGBA8 像素数据。
pub fn tray_rgba() -> Vec<u8> {
    render_rgba(TRAY_SIZE)
}

/// 按任意目标像素尺寸生成 4×4 超采样抗锯齿 RGBA8 品牌图标。
pub fn render_rgba(size: u32) -> Vec<u8> {
    let size = size.max(1);
    let mut px = vec![0u8; (size * size * 4) as usize];
    let inv_size = 64.0 / size as f32;

    // 托盘极小尺寸做轻微光学加粗，保证 16×16 下脉搏折线与圆点依然清晰可辨
    let stroke_half = if size <= 24 { 2.85 } else { 2.45 };
    let dot_radius = if size <= 24 { 3.85 } else { 3.4 };

    const SAMPLES: [f32; 4] = [0.125, 0.375, 0.625, 0.875];

    for y in 0..size {
        for x in 0..size {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            for &sy in &SAMPLES {
                let uy = (y as f32 + sy) * inv_size;
                for &sx in &SAMPLES {
                    let ux = (x as f32 + sx) * inv_size;
                    let [r, g, b, a] = sample_design_space(ux, uy, stroke_half, dot_radius);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            if acc_a > 1e-4 {
                let inv_a = 1.0 / acc_a;
                px[idx] = (acc_r * inv_a).clamp(0.0, 255.0).round() as u8;
                px[idx + 1] = (acc_g * inv_a).clamp(0.0, 255.0).round() as u8;
                px[idx + 2] = (acc_b * inv_a).clamp(0.0, 255.0).round() as u8;
                px[idx + 3] = ((acc_a / 16.0) * 255.0).clamp(0.0, 255.0).round() as u8;
            }
        }
    }

    px
}

/// 在 64×64 规范设计坐标系中对单点采样 `[R, G, B, Alpha(0..1)]`。
fn sample_design_space(x: f32, y: f32, stroke_half: f32, dot_radius: f32) -> [f32; 4] {
    let rect_dist = rounded_rect_sdf(x, y, 32.0, 32.0, 30.0, 30.0, 14.5);
    if rect_dist > 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }

    // 1. 黑曜石垂直微渐变底座
    let grad_t = ((y - 2.0) / 60.0).clamp(0.0, 1.0);
    let mut rgb = lerp3(BG_TOP, BG_BOTTOM, grad_t);

    // 2. 右偏中上极克制的翡翠环境微光（最大 20% 混合）
    let gx = (x - 43.52) / 28.16;
    let gy = (y - 29.44) / 28.16;
    let glow_d = (gx * gx + gy * gy).sqrt();
    if glow_d < 1.0 {
        let glow_alpha = 0.20 * (1.0 - glow_d) * (1.0 - glow_d);
        rgb = blend_over(rgb, PULSE_EMERALD, glow_alpha);
    }

    // 3. 1.5px 顶部强、底部弱的精致内高光描边
    if rect_dist > -1.5 {
        let rim_alpha = 0.22 + (0.04 - 0.22) * grad_t;
        rgb = blend_over(rgb, [255.0, 255.0, 255.0], rim_alpha);
    }

    // 4. 单笔网络脉搏折线（胶囊线段并集）
    let mut min_seg = f32::INFINITY;
    for pair in PULSE_POINTS.windows(2) {
        let d = segment_dist(x, y, pair[0].0, pair[0].1, pair[1].0, pair[1].1);
        if d < min_seg {
            min_seg = d;
        }
    }
    if min_seg <= stroke_half {
        // 水平平滑过渡：左半段至峰值纯净亮白（x<=32.9），右半段过渡至翡翠青（x>=44.3）
        let color_t = ((x - 32.9) / (44.3 - 32.9)).clamp(0.0, 1.0);
        rgb = lerp3(PULSE_WHITE, PULSE_EMERALD, color_t);
    }

    // 5. 右侧末端实时信号圆点
    let dx = x - 51.5;
    let dy = y - 30.5;
    if dx * dx + dy * dy <= dot_radius * dot_radius {
        rgb = PULSE_EMERALD;
    }

    [rgb[0], rgb[1], rgb[2], 1.0]
}

fn rounded_rect_sdf(x: f32, y: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let dx = (x - cx).abs() - (half_w - r);
    let dy = (y - cy).abs() - (half_h - r);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - r
}

fn segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let apx = px - ax;
    let apy = py - ay;
    let denom = abx * abx + aby * aby;
    let t = if denom > 1e-6 {
        ((apx * abx + apy * aby) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn blend_over(dst: [f32; 3], src: [f32; 3], alpha: f32) -> [f32; 3] {
    let a = alpha.clamp(0.0, 1.0);
    [
        dst[0] * (1.0 - a) + src[0] * a,
        dst[1] * (1.0 - a) + src[1] * a,
        dst[2] * (1.0 - a) + src[2] * a,
    ]
}

/// 将指定分辨率集合编码为符合 Windows 规范的 32bpp BGRA 多尺寸 `.ico` 字节流。
#[cfg(test)]
pub fn encode_ico(sizes: &[u32]) -> Vec<u8> {
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &s in sizes {
        images.push((s, encode_dib_entry(s, &render_rgba(s))));
    }

    let count = images.len() as u16;
    let header_len = 6 + 16 * images.len();
    let total_len: usize = header_len + images.iter().map(|(_, d)| d.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);

    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    // ICONDIRENTRY[]
    let mut offset = header_len as u32;
    for (s, data) in &images {
        let dim = if *s >= 256 { 0u8 } else { *s as u8 };
        out.push(dim);
        out.push(dim);
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }

    for (_, data) in images {
        out.extend_from_slice(&data);
    }
    out
}

#[cfg(test)]
fn encode_dib_entry(size: u32, rgba: &[u8]) -> Vec<u8> {
    let xor_bytes = (size * size * 4) as usize;
    let and_stride = (size.div_ceil(32) * 4) as usize;
    let and_bytes = and_stride * size as usize;
    let mut dib = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());

    // XOR 32bpp BGRA 位图（自底向上扫描行）
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            dib.push(rgba[idx + 2]); // B
            dib.push(rgba[idx + 1]); // G
            dib.push(rgba[idx]); // R
            dib.push(rgba[idx + 3]); // A
        }
    }

    // AND 1bpp 透明掩码（自底向上，每行按 4 字节对齐）
    for y in (0..size).rev() {
        let mut row = vec![0u8; and_stride];
        for x in 0..size {
            let alpha = rgba[((y * size + x) * 4 + 3) as usize];
            if alpha == 0 {
                row[(x / 8) as usize] |= 1 << (7 - (x % 8));
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_pulse_monolith_cleanly_across_sizes() {
        for size in [16u32, 32, 64, 128] {
            let data = render_rgba(size);
            assert_eq!(data.len(), (size * size * 4) as usize);

            // 四角圆角外应完全透明
            assert_eq!(
                data[3], 0,
                "top-left corner should be transparent at {size}px"
            );

            // 图标内部应包含亮白脉搏段与翡翠信号色
            let has_white = data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 200 && p[0] > 210 && p[1] > 210 && p[2] > 210);
            let has_emerald = data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 200 && p[1] > 180 && p[2] > 150 && p[0] < 90);
            assert!(has_white, "missing white pulse stroke at {size}px");
            assert!(has_emerald, "missing emerald pulse accent at {size}px");
        }
    }

    #[test]
    fn ico_encoder_produces_valid_multires_container() {
        let sizes = [16, 24, 32, 48, 64, 128, 256];
        let ico = encode_ico(&sizes);
        assert!(ico.len() > 6 + 16 * sizes.len());
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, sizes.len() as u8, 0]);
    }

    /// 按 `src/icon.rs` 的 4×4 超采样 SDF 渲染重新导出多分辨率 `assets/netpulse.ico`。
    /// 修改图标设计后可执行：`cargo test icon::tests::export_windows_ico_asset -- --ignored`
    #[test]
    #[ignore = "手动导出图标时会写入 assets 目录"]
    fn export_windows_ico_asset() {
        let sizes = [16, 24, 32, 48, 64, 128, 256];
        let ico = encode_ico(&sizes);
        let out_dir = std::path::Path::new("assets");
        std::fs::create_dir_all(out_dir).expect("create assets dir");
        std::fs::write(out_dir.join("netpulse.ico"), ico).expect("write assets/netpulse.ico");
    }
}
