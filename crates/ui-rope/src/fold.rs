//! 时间分段：今日 / 三天内 / 一周内 / 更早前。
//!
//! 稿（`design/clipline-rope/date-fold.html` v4）的口径：
//! - **今日** = 本地自然日 00:00 起（不是「24 小时内」，否则午夜会跳段）
//! - **三天内** = 今天之前 3 天（不含今日），否则今日与三天内永远重叠
//! - **一周内** = 3~7 天前
//! - **更早前** = 7 天以前
//!
//! 四段是**互斥单选**：`LineView.selected_date` 只存一个值，互斥由结构保证，
//! 不靠遍历清空集合。右侧三张时间札只列后三段（今日在绳上，不需要抽屉把手）。

use clip_win::clock;

/// 一天的毫秒数（本地自然日按 24h 折算，夏令时那次跳变忽略）。
const DAY: i64 = 86_400_000;

/// 卡片宽 / 节距（与 `wind::PITCH` 同口径，这里只为了不跨模块拿 f32）。

/// 时间札最右那张的右缘距窗口右边。
///
/// 用户 2026-11-29：「右边三个堆叠卡片整体左移动 3px」→ 10 → 13；
/// 绳结跟着札一起左移（结 = 札左缘 − 缝 − 结宽），卡片排右缘 = 结，所以卡片区也少 3。
const FOLD_RIGHT_MARGIN: f32 = 13.0;
/// 绳结左缘距最近那张札的左缘（给结留的缝）。
const KNOT_GAP: f32 = 24.0;
/// 绳结宽。
const KNOT_W: f32 = 18.0;
/// 今日牌宽度（定宽：牌子宽要参与居中公式，不能跟着文案变）。
pub(super) const BOARD_W: f32 = 360.0;
/// 今日牌高。
///
/// 用户 2026-11-29：「晾衣绳上的卡片有点太高了，高度再降个 5px」→ 36 → 31。
pub(super) const BOARD_H: f32 = 31.0;
/// 今日牌顶部距窗口上沿。
///
/// 多选吊牌是 `top = −30`、高 24（卡片顶 ≈ 84），占 y 54~78；牌底必须停在这条线之上。
/// 用户 2026-11-29：「11px 余量压缩到 3px」→ 牌底 = 54 − 3 = 51，牌高 31，所以 top = 20。
pub(super) const BOARD_TOP: f32 = 20.0;

/// 一段时间范围。`Today` 是底座，另外三段是右侧三张时间札。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Range {
    /// 今天（本地自然日）。
    Today,
    /// 三天内（今天之前 3 天，不含今日）。
    Recent,
    /// 一周内（3~7 天前）。
    Week,
    /// 更早前（7 天以前）。
    Older,
}

impl Range {
    /// 范围文案 key（牌子与时间札共用）。
    pub(super) fn label(self, lang: ui_kit::i18n::Lang) -> &'static str {
        match self {
            Range::Today => ui_kit::i18n::t(lang, "rope.dock.today"),
            Range::Recent => ui_kit::i18n::t(lang, "rope.dock.within3"),
            Range::Week => ui_kit::i18n::t(lang, "rope.dock.within_week"),
            Range::Older => ui_kit::i18n::t(lang, "rope.dock.older"),
        }
    }

    /// 右侧三张时间札的固定顺序（不包含今日）。
    pub(super) fn all() -> [Range; 3] {
        [Range::Recent, Range::Week, Range::Older]
    }

    /// 这一段的色相：时间札顶部色带、牌子的左缘竖条与圆点共用。
    ///
    /// 三段取现有八色里最贴近「热度」的三个：三天内砖红最烫、一周内琥珀、更早前石墨。
    /// 今日没有自己的色（用主题 accent）。
    pub(super) fn tint(self) -> Option<u32> {
        match self {
            Range::Today => None,
            Range::Recent => Some(0xC0553B),
            Range::Week => Some(0xC08A2E),
            Range::Older => Some(0x4A4E56),
        }
    }

    /// 用作元素 id 的稳定 key（不要用中英文文案，切语言会变）。
    pub(super) fn key(self) -> &'static str {
        match self {
            Range::Today => "today",
            Range::Recent => "recent",
            Range::Week => "week",
            Range::Older => "older",
        }
    }

    /// 时间札上的日期范围：三天内 `11-26 → 11-28`、一周内 `11-23 → 11-26`、更早前 `11-21 之前`。
    ///
    /// 今日不写日期（牌子上写「今日卡片」）。`midnight_ms` 是今天本地 00:00。
    pub(super) fn date_span(self, midnight_ms: i64) -> String {
        let today = midnight_ms.div_euclid(DAY);
        match self {
            Range::Today => String::new(),
            Range::Recent => format!("{} → {}", month_day(today - 3), month_day(today - 1)),
            Range::Week => format!("{} → {}", month_day(today - 7), month_day(today - 4)),
            Range::Older => ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, "rope.dock.older_than_date").replace("{date}", &month_day(today - 8)),
        }
    }
}

/// 按时间戳判断落在哪一段。`midnight_ms` 传今天本地 00:00。
pub(super) fn range_of_at(ts: i64, midnight_ms: i64) -> Range {
    if ts >= midnight_ms {
        Range::Today
    } else if ts >= midnight_ms - 3 * DAY {
        Range::Recent
    } else if ts >= midnight_ms - 7 * DAY {
        Range::Week
    } else {
        Range::Older
    }
}

/// 按时间戳判断落在哪一段（自己取今天本地 00:00）。
pub(super) fn range_of(ts: i64) -> Range {
    range_of_at(ts, clock::local_midnight_ms())
}

/// 卡片排右缘：按日期有札时就是**绳结中心**（卡片滑到结的中间就消失）；
/// 没札时退回窗口右边距 `edge_pad`。
///
/// 用户 2026-11-29：「左边卡片消失在结正中间，那条下垂的细线现在在结左边」
/// —— 上一版取的是结的左缘，所以消失线落在结的左边；现在取 `结左缘 + KNOT_W/2`，
/// 卡片正好滑到结里一半才没，绳子从结中穿过的那条中线就是消失线。
pub(super) fn card_stage_right(window_w: f32, n: usize, edge_pad: f32) -> f32 {
    match knot_left(window_w, n) {
        Some(knot) => knot + KNOT_W / 2.0,
        None => window_w - edge_pad,
    }
}

/// 时间札左缘（i 从 0 = 最左那张起）。
///
/// 三张札是**右对齐**排的：最右那张的右缘距窗口右边 `FOLD_RIGHT_MARGIN`。
/// 用户 2026-11-29：「三张堆叠卡片可以向右移动一些」—— 旧实现右侧实际空出 44px
/// （24 基准 + 20 节距），现在只有 10px，跟普通卡片排的右边距一致。
pub(super) fn fold_left(window_w: f32, n: usize, index: usize) -> f32 {
    let from_right = (n - 1 - index) as f32;
    window_w - FOLD_RIGHT_MARGIN - super::scale::cs(180.).as_f32() - from_right * clip_core::scale::pitch()
}

/// 绳结左缘：在最近那张札的左边，先让出 `KNOT_GAP` 的缝，再减自己的宽。
///
/// `n == 0` 时没有札也没有结（凭空一个结像故障）。
pub(super) fn knot_left(window_w: f32, n: usize) -> Option<f32> {
    (n > 0).then(|| fold_left(window_w, n, 0) - KNOT_GAP - KNOT_W)
}

/// 今日牌的水平位置：**居中于屏幕**（用户 2026-11-29：「这个居中显示是以屏幕长度来计算，
/// 而不是左边卡片计算」—— 右侧有札时内容区变窄，按内容区居中就会偏左）。
pub(super) fn board_left(window_w: f32) -> f32 {
    (window_w - BOARD_W) / 2.0
}

/// 公历日期：把「自 1970-01-01 起的天数」换成 (年, 月, 日)。
///
/// Howard Hinnant 的 civil_from_days：纯整数运算，不查表、不依赖时区。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `11-26` 这样的月日文案。
fn month_day(day: i64) -> String {
    let (_, month, date) = civil_from_days(day);
    format!("{month:02}-{date:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 四段的边界：今天 00:00 起算，三天内不含今日，一周内不含前两者。
    #[test]
    fn ranges_split_on_local_midnight() {
        let midnight = 1_700_000_000_000 - (1_700_000_000_000 % DAY); // 任意一天的 00:00
        assert_eq!(range_of_at(midnight, midnight), Range::Today, "零点整属于今日");
        assert_eq!(range_of_at(midnight + DAY - 1, midnight), Range::Today);
        assert_eq!(range_of_at(midnight - 1, midnight), Range::Recent, "昨天 23:59 是三天内");
        assert_eq!(range_of_at(midnight - 3 * DAY, midnight), Range::Recent, "三天整仍是三天内");
        assert_eq!(range_of_at(midnight - 3 * DAY - 1, midnight), Range::Week);
        assert_eq!(range_of_at(midnight - 7 * DAY, midnight), Range::Week, "七天整仍是周内");
        assert_eq!(range_of_at(midnight - 7 * DAY - 1, midnight), Range::Older);
    }

    /// 日期范围文案：三天内是 [前 3 天, 昨天]，更早前是「前 8 天之前」。
    #[test]
    fn date_span_reads_like_the_draft() {
        // 2023-11-14 是 1970-01-01 之后的第 19675 天（2024-01-01 = 19723）。
        let midnight = 19_675 * DAY;
        assert_eq!(Range::Today.date_span(midnight), "");
        assert_eq!(Range::Recent.date_span(midnight), "11-11 → 11-13");
        assert_eq!(Range::Week.date_span(midnight), "11-07 → 11-10");
        assert_eq!(Range::Older.date_span(midnight), "11-06 之前");
    }

    /// 公历换算：闰年、月末、年末三处都不能错（错一天札上的日期就是错的）。
    #[test]
    fn civil_dates_handle_month_and_leap_boundaries() {
        assert_eq!(month_day(0), "01-01", "1970-01-01");
        assert_eq!(month_day(19_782), "02-29", "2024-02-29 是闰日");
        assert_eq!(month_day(19_783), "03-01");
        assert_eq!(month_day(19_722), "12-31", "跨年也要对");
        assert_eq!(month_day(19_725), "01-03", "2024-01-01 = 19723，+2 是 01-03");
    }

    /// 布局：札右对齐贴右边距、绳结在札左侧 24px 的缝上、卡片排的消失边界就是结的左缘。
    #[test]
    fn fold_stack_sits_right_and_the_knot_divides() {
        let window = 1726.0;
        let edge_pad = 10.0;
        // 一张札：右缘 1716（= 1726 − 10），左缘 1536。
        assert_eq!(fold_left(window, 1, 0), 1533.0);
        // 两张札：最左那张再往左退一个节距。
        assert_eq!(fold_left(window, 2, 0), 1333.0);
        assert_eq!(fold_left(window, 2, 1), 1533.0);
        // 结在札左边：留 24 的缝、自己宽 18。
        assert_eq!(knot_left(window, 1), Some(1491.0));
        assert_eq!(knot_left(window, 0), None, "没札就不画结");
        // 卡片排右缘 = 结中心（卡片滑到结里一半才消失），结宽 18 → 半宽 9。
        assert_eq!(card_stage_right(window, 1, edge_pad), 1500.0);
        assert_eq!(card_stage_right(window, 0, edge_pad), 1716.0, "没札时只留右边距（edge_pad 10）");
    }

    /// 牌子居中于**屏幕**（用户 2026-11-29：「以屏幕长度来计算，而不是左边卡片计算」）。
    #[test]
    fn board_centers_on_the_screen() {
        let window = 1726.0;
        let left = board_left(window);
        assert_eq!(left + BOARD_W / 2.0, window / 2.0, "牌心 = 屏幕中纤");
        // 右侧有三张札时也不会向右偏移（这是旧公式的毛病）。
        assert_eq!(BOARD_W, 360.0);
        // 牌底必须高于多选吊牌的上沿：吊牌 top = −30、卡片顶 ≈ 84 → 吊牌顶 ≈ 54。
        // 牌底离多选吊牌上沿只剩 3px（用户 2026-11-29：11 → 3）—— 再往上就贴住了。
        assert_eq!(BOARD_TOP + BOARD_H, 51.0, "牌底 51，吊牌顶 54，间隙 3");
        assert!(BOARD_TOP + BOARD_H < 54.0, "牌底 {} 不能压到吊牌", BOARD_TOP + BOARD_H);
    }
}
