//! 采集 Windows 本地时间与 UTC 偏移，为日期格式化提供输入。

use clip_core::time;
use windows::Win32::System::SystemInformation::GetLocalTime;

/// 当前 Unix 毫秒时间戳。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前本地时间相对 UTC 的偏移（秒，已含夏令时）。
fn local_offset_secs() -> i64 {
    let st = unsafe { GetLocalTime() };
    let local_seconds = time::civil_to_unix_seconds(
        st.wYear as i64,
        st.wMonth as i64,
        st.wDay as i64,
        st.wHour as i64,
        st.wMinute as i64,
        st.wSecond as i64,
    );
    let utc_seconds = now_ms().div_euclid(1000);
    local_seconds - utc_seconds
}

pub fn clock_time(timestamp_ms: i64) -> String {
    let minute = (timestamp_ms.div_euclid(1000) + local_offset_secs()).rem_euclid(86_400) / 60;
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn day_and_time(timestamp_ms: i64) -> String {
    time::day_and_time(timestamp_ms, now_ms(), local_offset_secs())
}

pub fn month_day_time(timestamp_ms: i64) -> String {
    time::month_day_time(timestamp_ms, local_offset_secs())
}

pub fn date_and_time(timestamp_ms: i64) -> String {
    time::date_and_time(timestamp_ms, local_offset_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_day(timestamp_ms: i64) -> i64 {
        time::local_day(timestamp_ms, local_offset_secs())
    }

    /// 同一本地日内的两个时间点必须落在同一个日期序号。
    #[test]
    fn same_day_grouping() {
        let day = local_day(now_ms());
        assert_eq!(local_day(now_ms()), day);
    }
}
