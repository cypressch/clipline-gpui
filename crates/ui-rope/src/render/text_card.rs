//! 正文按排版后的高度居中，特殊内容只改变纸卡上的显示。

use super::{cs, search};
use crate::scale::font as card_font;
use gpui_kit::{prelude::FluentBuilder, *};
use std::net::IpAddr;
use ui_kit::{i18n::{self, Lang}, theme::{Palette, rs, with_alpha}};

#[derive(Debug, PartialEq, Eq)]
enum Paper<'a> {
    Text,
    Sensitive,
    Address(IpAddr),
    Pair(&'a str, &'a str),
}

fn paper(display: &str, sensitive: bool, code: bool, searching: bool) -> Paper<'_> {
    if sensitive {
        return Paper::Sensitive;
    }
    if code || searching {
        return Paper::Text;
    }
    let display = display.trim();
    if let Ok(address) = display.parse() {
        return Paper::Address(address);
    }
    match display.split_once('=') {
        Some((left, right)) if !left.trim().is_empty() && !right.trim().is_empty() => {
            Paper::Pair(left.trim(), right.trim())
        }
        _ => Paper::Text,
    }
}

pub(super) struct TextCard<'a> {
    pub display: String,
    pub sensitive: bool,
    pub code: bool,
    pub json: bool,
    pub snippet: bool,
    pub needle: &'a str,
    pub active: Option<usize>,
    pub top: Pixels,
    pub bottom: Pixels,
    pub lang: Lang,
    pub palette: Palette,
    pub highlight: Rgba,
}

impl TextCard<'_> {
    pub fn render(self, window: &Window) -> AnyElement {
        let p = self.palette;
        let width = cs(156.);
        let available = cs(204.) - self.top - self.bottom;
        let frame = div().absolute().left(cs(12.)).right(cs(12.))
            .top(self.top).bottom(self.bottom).overflow_hidden();
        let paper = paper(&self.display, self.sensitive, self.code || self.json, !self.needle.is_empty());
        let (tag, face) = match paper {
            Paper::Address(address) => (
                Some(if address.is_ipv4() { "IPv4" } else { "IPv6" }),
                with_alpha(p.rope, 42),
            ),
            Paper::Sensitive => (
                Some(i18n::t(self.lang, "card.sensitive")),
                with_alpha(p.accent, 25),
            ),
            Paper::Pair(left, right) => return self.pair(left, right),
            Paper::Text => (None, p.card),
        };
        let font = card_font(13.);
        let line = font * 1.45;
        let padding = if tag.is_some() { cs(6.) } else { px(0.) };
        let tag_height = if tag.is_some() { cs(25.) } else { px(0.) };
        let max_text_height = available - tag_height;
        let height = if self.snippet { (font * 4.35).min(max_text_height) } else { max_text_height };
        // 用实际字形与可用宽度判断，换行后的两行和显式换行使用同一规则。
        let centered = !self.json && window.text_system().shape_text(
            self.display.clone().into(), font, &[window.text_style().to_run(self.display.len())],
            Some(width - padding * 2.), None,
        ).is_ok_and(|lines| lines.iter().map(|layout| layout.size(line).height)
            .fold(px(0.), |sum, height| sum + height) <= height);
        let content = div().w_full()
            .text_size(font).line_height(line).text_color(p.ink)
            .max_h(height).overflow_hidden()
            .when(centered, |d| d.text_center())
            .child(search::marked(self.display, self.needle, self.active, self.highlight));
        frame.flex().flex_col()
            .when(centered, |d| d.justify_center())
            .child(div().w_full().flex_shrink_0()
                .when_some(tag, |d, label| d.px(padding).rounded(rs(6.)).bg(face)
                    .child(div().h(cs(19.)).flex().items_center().justify_center()
                        .text_size(card_font(10.)).text_color(p.ink_soft).child(label)))
                .child(content)
                .when(tag.is_some(), |d| d.pb(cs(6.))))
            .into_any_element()
    }

    fn pair(&self, left: &str, right: &str) -> AnyElement {
        let p = self.palette;
        let divider = cs(22.);
        let inset = self.top.max(self.bottom);
        let height = cs(102.) - inset - divider / 2.;
        let line = card_font(12.) * 1.3;
        let rows = ((height.as_f32() / line.as_f32()) as usize).clamp(1, 2);
        let half = |text: &str| div().h(height).w_full().px(cs(6.))
            .flex().flex_col().justify_center()
            .bg(with_alpha(p.rope, 35)).rounded(rs(5.))
            .child(div().w_full().text_center().text_size(card_font(12.))
                .line_height(line)
                .line_clamp(rows).overflow_hidden().child(text.to_owned()));
        div().absolute().top(inset).left(cs(12.)).right(cs(12.))
            .text_color(p.ink)
            .child(half(left))
            .child(div().h(divider).flex().items_center().gap_2()
                .child(div().flex_1().h(px(1.)).bg(p.rope))
                .child(div().size(cs(19.)).rounded(rs(9.5)).bg(p.peg_bottom)
                    .flex().items_center().justify_center()
                    .text_color(p.card).text_size(card_font(13.)).child("="))
                .child(div().flex_1().h(px(1.)).bg(p.rope)))
            .child(half(right))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Paper, paper};

    #[test]
    fn special_papers_validate_addresses_and_split_at_first_equal() {
        for ip in ["192.0.2.1", "2001:db8::1"] {
            assert!(matches!(paper(ip, false, false, false), Paper::Address(_)));
        }
        assert_eq!(paper("192.0.2.999", false, false, false), Paper::Text);
        assert_eq!(paper("地址 = 示例=a=b", false, false, false), Paper::Pair("地址", "示例=a=b"));
        assert_eq!(paper("地址 =", false, false, false), Paper::Text);
        assert_eq!(paper("let address = host", false, true, false), Paper::Text);
        assert_eq!(paper("地址 = 示例", false, false, true), Paper::Text);
        assert_eq!(paper("地址 = 示例", true, false, false), Paper::Sensitive);
    }
}
