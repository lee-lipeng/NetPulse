//! 字节数与速率的人性化格式化及用户输入解析。

pub const KB: f64 = 1024.0;
pub const MB: f64 = 1024.0 * 1024.0;
pub const GB: f64 = 1024.0 * 1024.0 * 1024.0;
pub const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;

/// 速率单位（用于限速输入框选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateUnit {
    KBps,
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

    pub fn multiplier(self) -> f64 {
        match self {
            RateUnit::KBps => KB,
            RateUnit::MBps => MB,
        }
    }

    pub fn decompose(bps: u64) -> (f64, RateUnit) {
        let v = bps as f64;
        if v >= MB {
            (v / MB, RateUnit::MBps)
        } else {
            (v / KB, RateUnit::KBps)
        }
    }
}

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

    pub fn multiplier(self) -> f64 {
        match self {
            SizeUnit::MB => MB,
            SizeUnit::GB => GB,
        }
    }

    pub fn decompose(bytes: u64) -> (f64, SizeUnit) {
        let v = bytes as f64;
        if v >= GB {
            (v / GB, SizeUnit::GB)
        } else {
            (v / MB, SizeUnit::MB)
        }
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

/// 将浮点数整理为简洁的输入框文本（去掉尾部多余 0）。
pub fn format_input_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v.round())
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// 过滤数字输入，仅保留数字和单个小数点。
pub fn sanitize_numeric_input(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut dot = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            out.push(ch);
        } else if (ch == '.' || ch == ',') && !dot {
            dot = true;
            out.push('.');
        }
    }
    out
}

/// 解析限速输入文本为字节/秒；空串返回 `Ok(None)` 表示不限速。
pub fn parse_rate_input(text: &str, unit: RateUnit) -> Result<Option<u64>, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val: f64 = trimmed.replace(',', ".").parse().map_err(|_| ())?;
    if !val.is_finite() || val < 0.0 {
        return Err(());
    }
    Ok(Some((val * unit.multiplier()).round() as u64))
}

/// 解析容量输入文本为字节数（必须大于 0）。
pub fn parse_size_input(text: &str, unit: SizeUnit) -> Result<u64, ()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    let val: f64 = trimmed.replace(',', ".").parse().map_err(|_| ())?;
    if !val.is_finite() || val <= 0.0 {
        return Err(());
    }
    Ok(((val * unit.multiplier()).round() as u64).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            parse_rate_input("1.5", RateUnit::MBps),
            Ok(Some(1_572_864))
        );
        assert_eq!(parse_rate_input("0", RateUnit::KBps), Ok(Some(0)));
        assert!(parse_rate_input("-1", RateUnit::KBps).is_err());
    }
}
