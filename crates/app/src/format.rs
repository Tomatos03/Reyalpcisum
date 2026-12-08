//! 数值展示格式化。

/// Unix 毫秒转成 `YYYY-MM-DD`（UTC）；`0` 表示接口未提供。
///
/// 时间戳只用于展示创建/更新时间，不需要本地时区精度。
pub(super) fn format_date(millis: u64) -> Option<String> {
    if millis == 0 {
        return None;
    }
    let (year, month, day) = civil_from_days((millis / 86_400_000) as i64);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Howard Hinnant 的 civil-from-days 算法，避免引入日期库。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

/// 数量简写：小于 1000 原样显示，达到 1000 起使用国际通用的 K/M/B/T 后缀。
///
/// 保留一位小数并去掉多余的 `.0`；四舍五入后进位到下一单位时自动升级，
/// 例如 `999` → `999`、`1_500` → `1.5K`、`999_950` → `1M`。
pub(super) fn format_count(value: u64) -> String {
    const UNITS: [(u64, &str); 4] = [
        (1_000_000_000_000, "T"),
        (1_000_000_000, "B"),
        (1_000_000, "M"),
        (1_000, "K"),
    ];
    if value < 1_000 {
        return value.to_string();
    }

    // 从 K 开始向上找当前数值对应的最大单位。
    let mut index = UNITS.len() - 1;
    while index > 0 && value >= UNITS[index - 1].0 {
        index -= 1;
    }
    let mut unit = UNITS[index].0;
    let mut suffix = UNITS[index].1;
    let mut tenths = value.saturating_mul(10).saturating_add(unit / 2) / unit;

    // 999_950 四舍五入后会变成 1000.0K，改用更大的单位显示为 1M。
    if tenths >= 10_000 && index > 0 {
        index -= 1;
        unit = UNITS[index].0;
        suffix = UNITS[index].1;
        tenths = value.saturating_mul(10).saturating_add(unit / 2) / unit;
    }

    if tenths.is_multiple_of(10) {
        format!("{}{suffix}", tenths / 10)
    } else {
        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests {
    use super::{format_count, format_date};

    #[test]
    fn keeps_counts_below_one_thousand_verbatim() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
    }

    #[test]
    fn abbreviates_with_international_units() {
        assert_eq!(format_count(1_000), "1K");
        assert_eq!(format_count(1_500), "1.5K");
        assert_eq!(format_count(12_000), "12K");
        assert_eq!(format_count(123_456), "123.5K");
        assert_eq!(format_count(1_234_567), "1.2M");
        assert_eq!(format_count(1_234_567_890), "1.2B");
    }

    #[test]
    fn promotes_unit_when_rounding_reaches_next_scale() {
        assert_eq!(format_count(999_949), "999.9K");
        assert_eq!(format_count(999_950), "1M");
    }

    #[test]
    fn formats_playlist_timestamps_as_utc_dates() {
        assert_eq!(format_date(0), None);
        assert_eq!(
            format_date(1_407_747_901_072).as_deref(),
            Some("2014-08-11")
        );
        assert_eq!(
            format_date(1_796_174_564_867).as_deref(),
            Some("2026-12-02")
        );
    }
}
