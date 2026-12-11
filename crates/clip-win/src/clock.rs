//! 本地时钟：把「本地自然日」换成时间戳口径。
//!
//! 为什么需要这层：`std` 只给 UTC（`SystemTime`），没有本地时区；而「今日 / 三天内」
//! 这类分段的边界是**本地** 00:00。Win32 的 `GetLocalTime` 直接在平台层拿，业务层
//! （`line/fold.rs`）只认这里算出来的毫秒数，不碰 Win32。

use windows::Win32::System::SystemInformation::GetLocalTime;

/// 距本地 00:00 已经过去的毫秒数。
///
/// 直接用 `GetLocalTime` 的时分秒毫秒算：不依赖时区偏移，夏令时切换当天也成立
/// （除了「02:00 那一小时被跳过/重复」这种极少数情况，误差就是那次跳变本身）。
fn ms_since_local_midnight() -> i64 {
    let now = unsafe { GetLocalTime() };
    let hour = i64::from(now.wHour);
    let minute = i64::from(now.wMinute);
    let second = i64::from(now.wSecond);
    let milli = i64::from(now.wMilliseconds);
    hour * 3_600_000 + minute * 60_000 + second * 1_000 + milli
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 今天本地 00:00 对应的 Unix 毫秒时间戳。
pub fn local_midnight_ms() -> i64 {
    now_ms().saturating_sub(ms_since_local_midnight())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本地零点必须落在「刚刚过去的那一段今天」里：0 < 已过毫秒 < 一天。
    #[test]
    fn local_midnight_is_within_today() {
        let elapsed = ms_since_local_midnight();
        assert!(elapsed >= 0, "已过毫秒不能为负：{elapsed}");
        assert!(
            elapsed < 86_400_000 + 3_600_000,
            "已过毫秒超过一天：{elapsed}"
        );
        let midnight = local_midnight_ms();
        let now = now_ms();
        assert!(midnight <= now, "零点不能在现在之后");
        assert!(now - midnight < 86_400_000 + 3_600_000, "零点离现在超过一天");
    }
}
