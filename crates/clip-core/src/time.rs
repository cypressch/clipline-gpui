//! 公历日期换算、分组与显示，时钟和 UTC 偏移由调用方提供。

/// 本地日期序号（1970-01-01 本地时间为 0）。
pub fn local_day(timestamp_ms: i64, offset_secs: i64) -> i64 {
    (timestamp_ms + offset_secs * 1000).div_euclid(86_400_000)
}

/// 今天（本地）的日期序号。
pub fn today(now_ms: i64, offset_secs: i64) -> i64 {
    local_day(now_ms, offset_secs)
}

/// 日期序号的展示文案：今天 / 昨天 / M 月 D 日 / YYYY-MM-DD。
pub fn day_label(day: i64, now_ms: i64, offset_secs: i64) -> String {
    let today = today(now_ms, offset_secs);
    if day == today {
        return "今天".to_string();
    }
    if day == today - 1 {
        return "昨天".to_string();
    }
    let (year, month, date) = civil_from_days(day);
    if year == civil_from_days(today).0 {
        format!("{month} 月 {date} 日")
    } else {
        format!("{year}-{month:02}-{date:02}")
    }
}

/// 本地「年月日 时分」文案，用于卡片时间提示。
pub fn day_and_time(timestamp_ms: i64, now_ms: i64, offset_secs: i64) -> String {
    let day = local_day(timestamp_ms, offset_secs);
    let seconds = (timestamp_ms + offset_secs * 1000).div_euclid(1000);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    format!(
        "{} {:02}:{:02}",
        day_label(day, now_ms, offset_secs),
        hour,
        minute
    )
}

pub fn month_day_time(timestamp_ms: i64, offset_secs: i64) -> String {
    let local = timestamp_ms.div_euclid(1000).saturating_add(offset_secs);
    let (_, month, day) = civil_from_days(local.div_euclid(86_400));
    let minute = local.rem_euclid(86_400) / 60;
    format!("{month:02}-{day:02} {:02}:{:02}", minute / 60, minute % 60)
}

/// 本地绝对时间，用于需要保留年份的卡片元数据。
pub fn date_and_time(timestamp_ms: i64, offset_secs: i64) -> String {
    let day = local_day(timestamp_ms, offset_secs);
    let (year, month, date) = civil_from_days(day);
    let minute = (timestamp_ms.div_euclid(1000) + offset_secs).rem_euclid(86_400) / 60;
    format!("{year:04}-{month:02}-{date:02} {:02}:{:02}", minute / 60, minute % 60)
}

/// 把「年月日 时分秒」算成 Unix 秒（按 UTC 解释，仅用于求偏移）。
pub fn civil_to_unix_seconds(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> i64 {
    let days = days_from_civil(year, month, day);
    days * 86_400 + hour * 3600 + minute * 60 + second
}

/// 公历日期转「1970-01-01 起的天数」（Howard Hinnant 算法）。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 「1970-01-01 起的天数」转公历日期。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_time_keeps_year_across_local_midnight() {
        let at = civil_to_unix_seconds(2026, 1, 1, 0, 30, 0) * 1000;
        assert_eq!(date_and_time(at, -3600), "2025-12-31 23:30");
        assert_eq!(date_and_time(at, 3600), "2026-01-01 01:30");
    }

    /// 1970-01-01 必须算成 0 天。
    #[test]
    fn epoch_is_day_zero() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn labels_keep_their_text_across_local_midnight_and_new_year() {
        let jan_1 = civil_to_unix_seconds(2025, 1, 1, 0, 0, 0) * 1000;
        let now = jan_1 - 60_000;
        let offset = 3600;
        assert_eq!(day_and_time(now, now, offset), "今天 00:59");
        assert_eq!(day_and_time(jan_1 - 3_600_001, now, offset), "昨天 23:59");
        assert_eq!(
            day_and_time(jan_1 - 176_400_000, now, offset),
            "2024-12-30 00:00"
        );
        assert_eq!(
            day_and_time(jan_1 + 86_400_000, now, offset),
            "1 月 2 日 01:00"
        );
    }

    /// 闰年与跨年边界。
    #[test]
    fn leap_and_year_boundary() {
        assert_eq!(days_from_civil(2024, 2, 29), 19_782);
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(
            civil_from_days(days_from_civil(2025, 12, 31)),
            (2025, 12, 31)
        );
    }
}
