//! 预览快照的统计与展示。

use clip_core::model::{ClipItem, Kind};
use gpui_kit::*;
use ui_kit::{i18n::{Lang, t}, theme::Palette};

pub struct CardTimes {
    created: String,
    modified: String,
}

impl CardTimes {
    pub fn new(item: &ClipItem, updated_at: Option<i64>) -> Self {
        Self {
            created: display_time(Some(created_at(item))),
            modified: display_time(updated_at),
        }
    }
}

fn created_at(item: &ClipItem) -> i64 {
    // 现行 UID 的十六进制前缀是生成时刻，复制置前只改排序时间 ts。
    // 旧卡没有可识别的 UID 时，沿用已有的记录时间。
    let mut parts = item.uid.split('-');
    if let (Some(time), Some(salt), Some(seq), None) = (parts.next(), parts.next(), parts.next(), parts.next())
        && u32::from_str_radix(salt, 16).is_ok_and(|salt| salt <= 0xfffff)
        && u64::from_str_radix(seq, 16).is_ok()
        && let Ok(time) = i64::from_str_radix(time, 16)
        && (946_684_800_000..4_102_444_800_000).contains(&time)
    {
        return time;
    }
    item.ts
}

fn display_time(at: Option<i64>) -> String {
    at.filter(|&at| at > 0).map_or_else(|| "–".into(), clip_win::timefmt::date_and_time)
}

pub enum ContentStats {
    Text { chars: usize, lines: usize },
    Files(usize),
    Image,
}

impl ContentStats {
    pub fn new(item: &ClipItem, body: &str) -> Self {
        match item.kind {
            Kind::Image => Self::Image,
            Kind::File => Self::Files(item.files.len()),
            _ => Self::text(body),
        }
    }

    fn text(body: &str) -> Self {
        let (mut chars, mut breaks) = (0, 0);
        for c in body.chars() {
            chars += 1;
            breaks += usize::from(c == '\n');
        }
        Self::Text { chars, lines: (breaks + usize::from(!body.ends_with('\n'))).max(1) }
    }

    fn label(&self, lang: Lang) -> Option<String> {
        match *self {
            Self::Text { chars, lines } => Some(t(lang, "preview.text_stats")
                .replace("{chars}", &group(chars)).replace("{lines}", &group(lines))),
            Self::Files(count) => Some(t(lang, "preview.file_stats").replace("{n}", &group(count))),
            Self::Image => None,
        }
    }
}

fn group(n: impl ToString) -> String {
    let value = n.to_string();
    let mut grouped = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index != 0 && (value.len() - index).is_multiple_of(3) {
            grouped.push('\u{202f}');
        }
        grouped.push(ch);
    }
    grouped
}

fn count(lang: Lang, n: u64) -> String {
    if n == 0 { t(lang, "preview.no_copies").into() }
    else { t(lang, "preview.copy_count").replace("{n}", &group(n)) }
}

fn recent(lang: Lang, at: Option<i64>, now: i64) -> String {
    let Some(at) = at else { return "–".into() };
    let elapsed = now.saturating_sub(at) / 1000;
    match elapsed {
        ..=59 => t(lang, "preview.just_now").into(),
        60..=3599 => t(lang, "preview.minutes").replace("{n}", &(elapsed / 60).to_string()),
        3600..=86399 => t(lang, "preview.hours").replace("{n}", &(elapsed / 3600).to_string()),
        _ => clip_win::timefmt::month_day_time(at),
    }
}

pub fn render(item: &ClipItem, stats: &ContentStats, times: &CardTimes, lang: Lang, palette: Palette, narrow: bool) -> Stateful<Div> {
    let entries = [
        ("preview.copies_label", Some(count(lang, item.paste_count))),
        ("preview.recent_label", Some(recent(lang, item.last_pasted_at, clip_win::clock::now_ms()))),
        ("preview.created_label", Some(times.created.clone())),
        ("preview.modified_label", Some(times.modified.clone())),
        ("preview.stats_label", stats.label(lang)),
    ];
    let mut panel = div().id("preview-info").flex().flex_shrink_0().border_color(rgb(0xE7DFD8));
    panel = if narrow {
        panel.border_t_1().flex_wrap().gap_x(px(12.)).gap_y(px(4.)).py(px(6.))
    } else {
        panel.w(px(208.)).min_h(px(0.)).border_l_1().flex_col().gap(px(8.))
            .px(px(16.)).py(px(8.)).overflow_y_scroll()
    };
    for (label, value) in entries {
        if let Some(value) = value {
            panel = panel.child(div().flex_shrink_0().text_xs().text_color(palette.ink)
                .child(div().text_color(palette.ink_soft).child(t(lang, label)))
                .child(div().truncate().child(value)));
        }
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::{ContentStats, count, created_at, group, recent};
    use clip_core::model::{ClipItem, Kind};

    #[test]
    fn creation_time_survives_copy_to_front_for_timestamped_ids() {
        let created = 1_800_000_000_000;
        let promoted = created + 60_000;
        let mut item = ClipItem::fresh(1, Kind::Text, String::new(), None, Vec::new(), promoted, None, None);
        item.uid = format!("{created:x}-abc-1");
        assert_eq!(created_at(&item), created);
        item.uid = "legacy-card".into();
        assert_eq!(created_at(&item), promoted);
    }

    #[test]
    fn text_stats_count_unicode_scalars_and_keep_one_empty_line() {
        let lang = ui_kit::i18n::resolve("zh");
        assert_eq!(ContentStats::text("").label(lang).unwrap(), "0 字符 · 1 行");
        assert_eq!(ContentStats::text("汉😀\r\n字\n").label(lang).unwrap(), "6 字符 · 2 行");
        assert_eq!(group(123_456_789), "123\u{202f}456\u{202f}789");
    }

    #[test]
    fn copy_labels_cover_zero_and_four_time_bands() {
        let lang = ui_kit::i18n::resolve("zh");
        let at = 1_800_000_000_000;
        assert_eq!(count(lang, 0), "还没复制过");
        assert_eq!(count(lang, 3), "3 次");
        assert_eq!(recent(lang, Some(at), at + 59_999), "刚刚");
        assert_eq!(recent(lang, Some(at), at + 60_000), "1 分钟前");
        assert_eq!(recent(lang, Some(at), at + 3_600_000), "1 小时前");
        assert_eq!(recent(lang, Some(at), at + 86_400_000), clip_win::timefmt::month_day_time(at));
    }
}
