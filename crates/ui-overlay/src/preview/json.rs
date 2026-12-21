//! 预览快照中的 JSON 文本与词法着色区间。
use std::{ops::Range, rc::Rc};

use clip_core::model::Kind;
use gpui_kit::*;
use serde_json::Value;
use ui_kit::{i18n::{self, Lang}, theme};

const MAX_BYTES: usize = 1024 * 1024;
const FOLD_LIMIT: usize = 400;
const EDGE_LINES: usize = 200;
const FOLD_ROW_HEIGHT: f32 = 24.;

pub fn recognize(kind: Kind, text: &str) -> Option<Value> {
    if kind != Kind::Text || text.len() > MAX_BYTES {
        return None;
    }
    let text = text.trim();
    if !text.starts_with(['{', '[']) {
        return None;
    }
    let value = serde_json::from_str::<Value>(text).ok()?;
    (value.is_object() || value.is_array()).then_some(value)
}

pub fn serialize(value: &Value, pretty: bool) -> String {
    // Value 已通过解析；序列化到内存不会遇到 I/O 错误或未知键类型。
    if pretty { serde_json::to_string_pretty(value) } else { serde_json::to_string(value) }
        .expect("JSON Value serializes to a String")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Key,
    String,
    Number,
    Boolean,
    Null,
    Punctuation,
}

struct Line {
    text: SharedString,
    spans: Vec<(Range<usize>, Token)>,
}

impl Line {
    // 输入来自 serde_json 的格式化结果，转义和多字节字符不会跨行。
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut spans = Vec::new();
        let mut end = 0;
        while end < bytes.len() {
            let start = end;
            end += 1;
            let token = match bytes[start] {
                b' ' => continue,
                b'"' => {
                    while end < bytes.len() {
                        let b = bytes[end];
                        end += 1;
                        if b == b'"' { break; }
                        if b == b'\\' { end += 1; }
                    }
                    if bytes[end..].first() == Some(&b':') { Token::Key } else { Token::String }
                }
                b'-' | b'0'..=b'9' => {
                    while matches!(bytes.get(end), Some(b'0'..=b'9' | b'e' | b'E' | b'.' | b'+' | b'-')) {
                        end += 1;
                    }
                    Token::Number
                }
                b't' | b'f' => {
                    end = start + if bytes[start] == b't' { 4 } else { 5 };
                    Token::Boolean
                }
                b'n' => {
                    end = start + 4;
                    Token::Null
                }
                _ => Token::Punctuation,
            };
            spans.push((start..end, token));
        }
        Self { text: text.into(), spans }
    }

    fn styled(&self) -> StyledText {
        let colors = theme::json_palette();
        StyledText::new(self.text.clone()).with_highlights(self.spans.iter().map(|(range, token)| {
            let color = match token {
                Token::Key => colors.key,
                Token::String => colors.string,
                Token::Number => colors.number,
                Token::Boolean | Token::Null => colors.literal,
                Token::Punctuation => colors.punctuation,
            };
            (range.clone(), HighlightStyle { color: Some(color.into()), ..Default::default() })
        }))
    }
}

pub(super) struct Snapshot {
    pub compact: String,
    pub pretty: String,
    lines: Rc<[Line]>,
    longest: usize,
}

fn colorize(pretty: &str) -> (Rc<[Line]>, usize) {
    let mut widest = 0;
    let mut longest = 0;
    let lines = pretty.lines().enumerate().map(|(index, text)| {
        // 等宽字形的回退字体可能用双格（中文、emoji）；用字节长度选择宽度测量行。
        if text.len() > widest {
            widest = text.len();
            longest = index;
        }
        Line::new(text)
    }).collect::<Vec<_>>().into();
    (lines, longest)
}

fn hidden_lines(total: usize) -> usize {
    if total > FOLD_LIMIT { total - 2 * EDGE_LINES } else { 0 }
}

impl Snapshot {
    pub(super) fn new(kind: Kind, body: &str) -> Option<Self> {
        let value = recognize(kind, body)?;
        let pretty = serialize(&value, true);
        let compact = serialize(&value, false);
        let (lines, longest) = colorize(&pretty);
        Some(Self { compact, pretty, lines, longest })
    }

    pub(super) fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn render(
        &self,
        expanded: bool,
        font_size: f32,
        lang: Lang,
        toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> UniformList {
        let lines = self.lines.clone();
        let hidden = hidden_lines(lines.len());
        let folded = hidden > 0 && !expanded;
        let count = if folded { lines.len() - hidden + 1 } else { lines.len() + usize::from(hidden > 0) };
        let toggle = Rc::new(toggle);
        let label: SharedString = if folded {
            i18n::t(lang, "preview.json_expand").replace("{n}", &hidden.to_string()).into()
        } else {
            i18n::t(lang, "preview.json_collapse").into()
        };
        let fold_index = EDGE_LINES;
        let measured = if folded && (fold_index..fold_index + hidden).contains(&self.longest) {
            0
        } else if hidden > 0 && self.longest >= fold_index {
            self.longest + 1 - if folded { hidden } else { 0 }
        } else {
            self.longest
        };
        let row_height = px((font_size * 1.5).max(FOLD_ROW_HEIGHT));
        uniform_list("preview-json-rows", count, move |range, _, _| {
            range.map(|row| {
                let base = div().h(row_height).flex().items_center().px(px(6.));
                if hidden > 0 && row == fold_index {
                    let toggle = toggle.clone();
                    return base.child(div().id("preview-json-fold").h(px(FOLD_ROW_HEIGHT)).px_2()
                        .flex().items_center().bg(rgb(0xF3EEEA)).text_color(rgb(0x6F666B))
                        .text_xs().cursor_pointer().hover(|s| s.bg(rgb(0xEBE2DA)))
                        .child(label.clone()).on_click(move |event, window, cx| toggle(event, window, cx)))
                        .into_any_element();
                }
                let index = if hidden > 0 && row > fold_index {
                    row - 1 + if folded { hidden } else { 0 }
                } else { row };
                base.child(lines[index].styled()).into_any_element()
            }).collect::<Vec<_>>()
        })
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(measured))
        .overflow_hidden().pr(px(10.)).pb(px(10.))
        .flex_1().min_w(px(0.)).min_h(px(0.))
        .bg(rgb(0xFFFDFB)).font_family("Consolas").text_size(px(font_size)).whitespace_nowrap()
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Line, MAX_BYTES, Snapshot, Token, colorize, hidden_lines, recognize};

    #[test]
    fn json_recognition_checks_kind_bytes_prefix_and_object_or_array() {
        let boundary = format!("[\"{}\"]", "a".repeat(MAX_BYTES - 4));
        assert_eq!(boundary.len(), MAX_BYTES);
        assert!(recognize(Kind::Text, &boundary).is_some());
        assert!(recognize(Kind::Text, &(boundary + " ")).is_none());
        assert!(recognize(Kind::File, "{}").is_none());
        assert!(recognize(Kind::Text, "prefix {}").is_none());
        assert!(recognize(Kind::Text, "42").is_none());
        assert!(recognize(Kind::Text, r#""value""#).is_none());
        assert!(recognize(Kind::Text, "{invalid}").is_none());
        assert!(recognize(Kind::Text, "\u{feff} {} \n").is_none());
        assert!(recognize(Kind::Text, " \r\n [ {} ] \t").is_some());
    }

    #[test]
    fn json_serialization_is_byte_exact_and_all_six_tokens_are_colored() {
        let snapshot = Snapshot::new(Kind::Text, r#"{ "键": ["中\u6587", [true, null, -2.5]] }"#).unwrap();
        assert_eq!(snapshot.compact, r#"{"键":["中文",[true,null,-2.5]]}"#);
        assert_eq!(snapshot.pretty, "{\n  \"键\": [\n    \"中文\",\n    [\n      true,\n      null,\n      -2.5\n    ]\n  ]\n}");
        let line = Line::new(r#""键": ["含\"冒号:",true,null,-2.5e-1]"#);
        let tokens: Vec<_> = line.spans.iter().map(|(range, token)| (&line.text[range.clone()], *token)).collect();
        assert_eq!(tokens, [
            (r#""键""#, Token::Key), (":", Token::Punctuation), ("[", Token::Punctuation),
            (r#""含\"冒号:""#, Token::String), (",", Token::Punctuation), ("true", Token::Boolean),
            (",", Token::Punctuation), ("null", Token::Null), (",", Token::Punctuation),
            ("-2.5e-1", Token::Number), ("]", Token::Punctuation),
        ]);
    }

    #[test]
    fn json_folding_starts_after_400_pretty_lines() {
        for (total, hidden) in [(399, 0), (400, 0), (401, 1)] {
            let raw = format!("[{}]", vec!["0"; total - 2].join(","));
            let snapshot = Snapshot::new(Kind::Text, &raw).unwrap();
            assert_eq!(snapshot.line_count(), total);
            assert_eq!(hidden_lines(snapshot.line_count()), hidden);
        }
    }

    #[test]
    fn json_colorize_one_mib() {
        let _ = super::theme::json_palette();
        let mut pretty = serde_json::to_string_pretty(&vec!["中文😀"; 65_535]).unwrap();
        assert!(pretty.len() < MAX_BYTES);
        let last_quote = pretty.rfind('"').unwrap();
        pretty.insert_str(last_quote, &"a".repeat(MAX_BYTES - pretty.len()));
        assert_eq!(pretty.len(), MAX_BYTES);
        assert!(recognize(Kind::Text, &pretty).is_some());
        let mut timings = Vec::new();
        for _ in 0..7 {
            let start = std::time::Instant::now();
            let (lines, _) = colorize(std::hint::black_box(&pretty));
            timings.push(start.elapsed().as_secs_f64() * 1000.);
            assert_eq!(lines.len(), 65_537);
            assert_eq!(lines.iter().map(|line| line.spans.len()).sum::<usize>(), 131_071);
        }
        timings.sort_by(f64::total_cmp);
        eprintln!("JSON_COLOR_1MIB ms min={:.3} median={:.3} max={:.3} samples={timings:?}", timings[0], timings[3], timings[6]);
    }
}
