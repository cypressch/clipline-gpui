//! 时间范围折叠：三日内 / 一周内 / 更早前。


/// 折叠范围：三日内 / 一周内 / 更早前。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Range {
    /// 最近三天。
    Recent,
    /// 三到七天。
    Week,
    /// 七天以前。
    Older,
}

impl Range {
    /// 范围的中英文文案 key。
    pub(super) fn label(self, lang: crate::shell::i18n::Lang) -> &'static str {
        match self {
            Range::Recent => crate::shell::i18n::t(lang, "within3"),
            Range::Week => crate::shell::i18n::t(lang, "within_week"),
            Range::Older => crate::shell::i18n::t(lang, "older"),
        }
    }

    /// 三个范围的固定顺序（右侧展示顺序）。
    pub(super) fn all() -> [Range; 3] {
        [Range::Recent, Range::Week, Range::Older]
    }
}

/// 当前 Unix 毫秒时间戳。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 按时间戳判断落在哪个折叠范围。
pub(super) fn range_of(ts: i64) -> Range {
    let age = now_ms().saturating_sub(ts).max(0);
    if age <= 3 * 86_400_000 {
        Range::Recent
    } else if age <= 7 * 86_400_000 {
        Range::Week
    } else {
        Range::Older
    }
}

