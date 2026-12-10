//! 剪贴板历史的保留期计算。

/// 返回过期筛选的毫秒边界，保留期为零时不限制。
pub fn retention_cutoff(now_ms: i64, retention_days: u32) -> Option<i64> {
    (retention_days != 0).then(|| now_ms - i64::from(retention_days) * 86_400_000)
}
