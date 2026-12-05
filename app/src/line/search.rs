//! 搜索命中使用原文 UTF-8 字节区间；渲染只消费快照，不查库。
use gpui_kit::{HighlightStyle, Rgba, StyledText};
use std::ops::Range;

pub(super) fn ranges(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() { return Vec::new(); }
    text.to_ascii_lowercase().match_indices(&needle.to_ascii_lowercase())
        .map(|(i, s)| i..i + s.len()).collect()
}

pub(super) fn snippet(text: &str, hit: &Range<usize>, budget: usize) -> String {
    let start = text[..hit.start].char_indices().rev().nth(budget / 5)
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let room = budget.saturating_sub(text[start..hit.end].chars().count());
    let end = text[hit.end..].char_indices().nth(room).map_or(text.len(), |(i, _)| hit.end + i);
    let before = text[start..hit.start].replace(['\r', '\n', '\t'], " ");
    let after = text[hit.end..end].replace(['\r', '\n', '\t'], " ");
    format!("{}{before}{}{after}{}", if start > 0 { "…" } else { "" }, &text[hit.clone()], if end < text.len() { "…" } else { "" })
}

pub(super) fn marked(text: String, needle: &str, active: Option<usize>, color: Rgba) -> StyledText {
    let spans = ranges(&text, needle).into_iter().enumerate()
        .map(|(i, span)| (span, active == Some(i)));
    marked_spans(text, spans, color)
}

pub(super) fn marked_spans(text: String, spans: impl IntoIterator<Item = (Range<usize>, bool)>, color: Rgba) -> StyledText {
    StyledText::new(text).with_highlights(spans.into_iter().map(|(span, current)| {
        (span, HighlightStyle {
            background_color: Some(crate::shell::theme::with_alpha(color, if current { 148 } else { 87 }).into()),
            ..Default::default()
        })
    }))
}

pub(super) fn navigate(hits: &[(usize, u64, usize)], current: Option<(u64, usize)>, step: i32) -> Option<(usize, u64, usize)> {
    let total = hits.iter().map(|row| row.2).sum::<usize>() as i64;
    if total == 0 { return None; }
    let mut offset = 0;
    let mut found = None;
    for &(_, id, count) in hits {
        if let Some((_, n)) = current.filter(|(current_id, _)| *current_id == id) {
            found = Some(offset + n.min(count - 1) as i64);
            break;
        }
        offset += count as i64;
    }
    let mut next = (found.unwrap_or(if step > 0 { -1 } else { 0 }) + i64::from(step)).rem_euclid(total);
    for &(index, id, count) in hits {
        if next < count as i64 { return Some((index, id, next as usize)); }
        next -= count as i64;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_finishes_current_card_and_wraps() {
        let hits = [(0, 10, 2), (6, 20, 1)];
        assert_eq!(navigate(&hits, None, 1), Some((0, 10, 0)));
        assert_eq!(navigate(&hits, Some((10, 0)), 1), Some((0, 10, 1)));
        assert_eq!(navigate(&hits, Some((10, 1)), 1), Some((6, 20, 0)));
        assert_eq!(navigate(&hits, None, -1), Some((6, 20, 0)));
    }

    #[test]
    fn matches_keep_original_utf8_boundaries_and_deep_context() {
        let text = format!("{}命中Aa 后面 Aa", "剪".repeat(120));
        let hits = ranges(&text, "aa");
        assert_eq!(hits.len(), 2);
        assert_eq!(&text[hits[0].clone()], "Aa");
        let part = snippet(&text, &hits[0], 16);
        assert!(part.starts_with('…'));
        assert!(!ranges(&part, "aa").is_empty());
        assert!(ranges(&text, "").is_empty());
    }
}
