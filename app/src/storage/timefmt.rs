//! 本地日期与时间格式化。
//!
//! 不引入 chrono：用 GetLocalTime 取本地时间算出与 UTC 的偏移，
//! 再用 Howard Hinnant 的 civil_from_days 把天数换成「年-月-日」。
//! 只做日期分组标签，够用就好。

use windows::Win32::System::SystemInformation::GetLocalTime;

/// 当前 Unix 毫秒时间戳。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前本地时间相对 UTC 的偏移（毫秒，已含夏令时）。
fn local_offset_ms() -> i64 {
    let st = unsafe { GetLocalTime() };
    let local_seconds = civil_to_unix_seconds(
        st.wYear as i64,
        st.wMonth as i64,
        st.wDay as i64,
        st.wHour as i64,
        st.wMinute as i64,
        st.wSecond as i64,
    );
    let utc_seconds = now_ms().div_euclid(1000);
    (local_seconds - utc_seconds) * 1000
}

/// 本地日期序号（1970-01-01 本地时间为 0）。
pub fn local_day(timestamp_ms: i64) -> i64 {
    (timestamp_ms + local_offset_ms()).div_euclid(86_400_000)
}

/// 今天（本地）的日期序号。
pub fn today() -> i64 {
    local_day(now_ms())
}

/// 日期序号的展示文案：今天 / 昨天 / M 月 D 日 / YYYY-MM-DD。
pub fn day_label(day: i64) -> String {
    let today = today();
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
pub fn day_and_time(timestamp_ms: i64) -> String {
    let day = local_day(timestamp_ms);
    let seconds = (timestamp_ms + local_offset_ms()).div_euclid(1000);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    format!("{} {:02}:{:02}", day_label(day), hour, minute)
}

/// 把「年月日 时分秒」算成 Unix 秒（按 UTC 解释，仅用于求偏移）。
fn civil_to_unix_seconds(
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

    /// 1970-01-01 必须算成 0 天。
    #[test]
    fn epoch_is_day_zero() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    /// 闰年与跨年边界。
    #[test]
    fn leap_and_year_boundary() {
        assert_eq!(days_from_civil(2024, 2, 29), 19_782);
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(days_from_civil(2025, 12, 31)), (2025, 12, 31));
    }

    /// 同一本地日内的两个时间点必须落在同一个日期序号。
    #[test]
    fn same_day_grouping() {
        let day = local_day(now_ms());
        assert_eq!(local_day(now_ms()), day);
    }
}
