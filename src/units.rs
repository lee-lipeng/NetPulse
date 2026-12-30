//! 字节数与速率的人性化格式化及用户输入解析。

use serde::Deserialize;
use std::num::NonZeroU32;
use std::sync::LazyLock;

pub const KB: f64 = 1024.0;
pub const MB: f64 = KB * KB;
pub const GB: f64 = MB * KB;
pub const TB: f64 = GB * KB;

/// 速率单位（用于限速输入框选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum RateUnit {
    #[serde(rename = "KB/s")]
    KBps,
    #[serde(rename = "MB/s")]
    MBps,
}

impl RateUnit {
    pub const ALL: [RateUnit; 2] = [RateUnit::KBps, RateUnit::MBps];

    pub fn label(self) -> &'static str {
        match self {
            RateUnit::KBps => "KB/s",
            RateUnit::MBps => "MB/s",
        }
    }

    fn multiplier(self) -> u64 {
        match self {
            RateUnit::KBps => KB as u64,
            RateUnit::MBps => MB as u64,
        }
    }

    pub fn decompose(bps: u64) -> (String, RateUnit) {
        let unit = if bps >= Self::MBps.multiplier() {
            Self::MBps
        } else {
            Self::KBps
        };
        (format_quantity(bps, unit.multiplier()), unit)
    }
}

/// 规则窗口与底栏共用预设。配置只描述数值和单位，显示文案从实际限速派生。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatePreset {
    pub amount: NonZeroU32,
    pub unit: RateUnit,
    pub quick: bool,
}

impl RatePreset {
    pub fn bytes_per_second(&self) -> u64 {
        u64::from(self.amount.get()) * self.unit.multiplier()
    }
}

pub static RATE_PRESETS: LazyLock<Vec<RatePreset>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/rate-presets.json")).expect("内置限速预设格式错误")
});

/// 容量单位（用于流量阈值配额输入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    MB,
    GB,
}

impl SizeUnit {
    pub const ALL: [SizeUnit; 2] = [SizeUnit::MB, SizeUnit::GB];

    pub fn label(self) -> &'static str {
        match self {
            SizeUnit::MB => "MB",
            SizeUnit::GB => "GB",
        }
    }

    fn multiplier(self) -> u64 {
        match self {
            SizeUnit::MB => MB as u64,
            SizeUnit::GB => GB as u64,
        }
    }

    pub fn decompose(bytes: u64) -> (String, SizeUnit) {
        let unit = if bytes >= Self::GB.multiplier() {
            Self::GB
        } else {
            Self::MB
        };
        (format_quantity(bytes, unit.multiplier()), unit)
    }
}

/// 将字节数格式化为易读字符串（固定紧凑精度，避免表格跳动）。
pub fn format_bytes(bytes: u64) -> String {
    let v = bytes as f64;
    if v >= TB {
        format!("{:.2} TB", v / TB)
    } else if v >= GB {
        format!("{:.2} GB", v / GB)
    } else if v >= MB {
        format!("{:.1} MB", v / MB)
    } else if v >= KB {
        format!("{:.1} KB", v / KB)
    } else {
        format!("{bytes} B")
    }
}

/// 将每秒字节数格式化为速率字符串。
pub fn format_rate(bps: u64) -> String {
    let (num, unit) = format_rate_parts(bps);
    format!("{num} {unit}")
}

/// 将每秒字节数拆分为 `(数值文本, 单位文本)`，便于大号主读数与单位分层排版。
pub fn format_rate_parts(bps: u64) -> (String, &'static str) {
    if bps == 0 {
        return ("0".to_string(), "B/s");
    }
    let v = bps as f64;
    if v >= GB {
        (format!("{:.2}", v / GB), "GB/s")
    } else if v >= MB {
        (format!("{:.2}", v / MB), "MB/s")
    } else if v >= KB {
        (format!("{:.1}", v / KB), "KB/s")
    } else {
        (bps.to_string(), "B/s")
    }
}

/// 表格窄列专用紧凑速率格式（如 `10M`、`500K`、`1.5M`），防止双向限速+配额在管控状态列截断。
pub fn format_rate_compact(bps: u64) -> String {
    let v = bps as f64;
    let fmt_num = |n: f64| -> String {
        if (n - n.round()).abs() < 0.05 {
            format!("{:.0}", n.round())
        } else {
            format!("{n:.1}")
        }
    };
    if v >= GB {
        format!("{}G", fmt_num(v / GB))
    } else if v >= MB {
        format!("{}M", fmt_num(v / MB))
    } else if v >= KB {
        format!("{}K", fmt_num(v / KB))
    } else {
        format!("{bps}B")
    }
}

/// 小数分辨率高于一个字节，确保打开规则并原样保存时字节数不漂移。
fn format_quantity(bytes: u64, unit: u64) -> String {
    let whole = bytes / unit;
    let remainder = bytes % unit;
    if remainder == 0 {
        return whole.to_string();
    }
    let digits = unit.ilog10() + 1;
    let scaled = u128::from(remainder) * 10u128.pow(digits);
    let fraction = (scaled + u128::from(unit / 2)) / u128::from(unit);
    let decimal = format!("{fraction:0width$}", width = digits as usize);
    format!("{whole}.{}", decimal.trim_end_matches('0'))
}

/// 仅接受非负十进制数。原样校验粘贴内容，避免把负号、重复小数点或指数静默删除。
fn parse_quantity(text: &str, unit: u64) -> Result<u64, ()> {
    let (whole, fraction) = text.split_once(['.', ',']).unwrap_or((text, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(());
    }
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u64>().map_err(|_| ())?
    };
    let bytes = whole.checked_mul(unit).ok_or(())?;
    if fraction.is_empty() {
        return Ok(bytes);
    }

    // 单位是 2 的幂。半字节的舍入边界至多有 log2(unit) + 1 位小数，约分后再乘避免溢出。
    let digits = (fraction.len() as u32).min(unit.trailing_zeros() + 1);
    let shared_bits = digits.min(unit.trailing_zeros());
    let denominator = 10u128.pow(digits) >> shared_bits;
    let numerator = fraction[..digits as usize]
        .parse::<u128>()
        .map_err(|_| ())?
        * u128::from(unit >> shared_bits);
    let increment = (numerator + denominator / 2) / denominator;
    let total = bytes
        .checked_add(u64::try_from(increment).map_err(|_| ())?)
        .ok_or(())?;
    // 正数不能因舍入而意外成为阻断方向的显式 0。
    if total == 0 && fraction.bytes().any(|b| b != b'0') {
        return Err(());
    }
    Ok(total)
}

/// 空串表示不限速，显式 0 表示阻断该方向。
pub fn parse_rate_input(text: &str, unit: RateUnit) -> Result<Option<u64>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        parse_quantity(trimmed, unit.multiplier()).map(Some)
    }
}

/// 容量配额必须大于 0。
pub fn parse_size_input(text: &str, unit: SizeUnit) -> Result<u64, ()> {
    let bytes = parse_quantity(text.trim(), unit.multiplier())?;
    (bytes > 0).then_some(bytes).ok_or(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_presets_are_sorted_and_agree_with_manual_input() {
        let mut previous = 0;
        assert!(RATE_PRESETS.iter().any(|preset| preset.quick));
        for preset in RATE_PRESETS.iter() {
            let value = preset.bytes_per_second();
            assert!(value > previous);
            assert_eq!(
                parse_rate_input(&preset.amount.to_string(), preset.unit),
                Ok(Some(value))
            );
            assert_eq!(
                RateUnit::decompose(value),
                (preset.amount.to_string(), preset.unit)
            );
            previous = value;
        }
    }

    #[test]
    fn rule_values_round_trip_to_the_exact_byte() {
        for bytes in (1..=4096).chain([1_048_575, 1_048_577, 1_073_741_825, u64::MAX]) {
            let (text, unit) = RateUnit::decompose(bytes);
            assert_eq!(parse_rate_input(&text, unit), Ok(Some(bytes)));
            let (text, unit) = SizeUnit::decompose(bytes);
            assert_eq!(parse_size_input(&text, unit), Ok(bytes));
        }
    }

    #[test]
    fn rejects_ambiguous_numbers_overflow_and_accidental_blocking() {
        for input in [
            "-1",
            "1e3",
            "1.2.3",
            "0..1",
            "NaN",
            "∞",
            ".",
            "0.000000000001",
            "18446744073709551616",
        ] {
            assert!(parse_rate_input(input, RateUnit::KBps).is_err(), "{input}");
            assert!(parse_size_input(input, SizeUnit::GB).is_err(), "{input}");
        }
        assert_eq!(parse_rate_input(" 1,5 ", RateUnit::KBps), Ok(Some(1536)));
        assert_eq!(
            parse_rate_input("0.00048828125", RateUnit::KBps),
            Ok(Some(1))
        );
        assert_eq!(
            parse_rate_input("0.00048828124999", RateUnit::KBps),
            Err(())
        );
        assert!(parse_size_input("0", SizeUnit::MB).is_err());
    }

    #[test]
    fn format_bytes_scales_cleanly() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn format_rate_scales_cleanly() {
        assert_eq!(format_rate(0), "0 B/s");
        assert_eq!(format_rate(1024), "1.0 KB/s");
        assert_eq!(format_rate(2 * 1024 * 1024), "2.00 MB/s");
    }

    #[test]
    fn parse_rate_handles_empty_and_decimal() {
        assert_eq!(parse_rate_input("", RateUnit::MBps), Ok(None));
        assert_eq!(parse_rate_input("1.5", RateUnit::MBps), Ok(Some(1_572_864)));
        assert_eq!(parse_rate_input("0", RateUnit::KBps), Ok(Some(0)));
        assert!(parse_rate_input("-1", RateUnit::KBps).is_err());
    }
}
