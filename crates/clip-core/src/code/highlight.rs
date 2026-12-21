//! Syntect 着色：把 TextMate scope 映射成主题高亮名，不保留语法树。

use std::collections::HashMap;
use std::ops::Range;

use syntect::parsing::{ParseState, Scope, ScopeStack};
use syntect::util::LinesWithEndings;

use super::{languages::resolve_syntax, syntax_cache::syntax_set};

/// 预览正文的着色上限；超过后走等宽纯文本，保证原文仍可完整复制。
pub const MAX_HIGHLIGHT_BYTES: usize = 64 * 1024;
const MAX_SPAN_BYTES: usize = 256 * 1024;

pub type HighlightSpan = (Range<usize>, &'static str);

/// 返回按字节排序、互不重叠的语义高亮区间；未知语言或超限返回空。
pub fn highlight(language: &str, text: &str) -> Vec<HighlightSpan> {
    highlight_until_cancelled(language, text, || false)
}

/// 逐行检查取消状态。取消或超过区间预算时放弃整份着色。
pub fn highlight_until_cancelled(
    language: &str,
    text: &str,
    cancelled: impl Fn() -> bool,
) -> Vec<HighlightSpan> {
    if text.len() > MAX_HIGHLIGHT_BYTES || cancelled() {
        return Vec::new();
    }
    let syntaxes = syntax_set();
    let Some(syntax) = resolve_syntax(&syntaxes, language) else {
        return Vec::new();
    };
    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut names = HashMap::<Scope, Option<&'static str>>::new();
    let mut highlights: Vec<HighlightSpan> = Vec::new();
    let mut offset = 0usize;

    let max_spans = MAX_SPAN_BYTES / size_of::<HighlightSpan>();
    let mut push = |range: Range<usize>, stack: &ScopeStack, out: &mut Vec<HighlightSpan>| {
        if range.is_empty() || range.end > text.len() {
            return true;
        }
        if !text.is_char_boundary(range.start) || !text.is_char_boundary(range.end) {
            return true;
        }
        let name = stack
            .scopes
            .iter()
            .rev()
            .find_map(|scope| *names.entry(*scope).or_insert_with(|| semantic_name(*scope)));
        let Some(name) = name else { return true };
        // 相邻同色区间合并，减少 StyledText 的区间数量。
        if let Some((last, last_name)) = out.last_mut()
            && last.end == range.start
            && *last_name == name
        {
            last.end = range.end;
            return true;
        }
        if out.len() == out.capacity() {
            if out.len() >= max_spans {
                return false;
            }
            let next = (out.capacity() * 2).clamp(64, max_spans);
            out.reserve_exact(next - out.len());
        }
        out.push((range, name));
        true
    };

    for line in LinesWithEndings::from(text) {
        if cancelled() {
            return Vec::new();
        }
        let Ok(operations) = parser.parse_line(line, &syntaxes) else {
            offset += line.len();
            continue;
        };
        let mut cursor = 0usize;
        for (index, operation) in operations {
            if index > line.len() || !line.is_char_boundary(index) {
                continue;
            }
            if index > cursor {
                if !push(offset + cursor..offset + index, &stack, &mut highlights) {
                    return Vec::new();
                }
                cursor = index;
            }
            let _ = stack.apply(&operation);
        }
        if cursor < line.len() && !push(offset + cursor..offset + line.len(), &stack, &mut highlights) {
            return Vec::new();
        }
        offset += line.len();
    }
    highlights
}

/// TextMate scope 到 gpui 主题高亮名的映射；容器 scope 返回 None 让外层决定。
fn semantic_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let is = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };

    if is("punctuation.definition.string")
        || is("punctuation.definition.comment")
        || is("invalid")
        || is("meta")
        || is("source")
        || is("text")
    {
        return None;
    }
    let name = if is("comment.block.documentation") || is("comment.line.documentation") {
        "comment.doc"
    } else if is("comment") {
        "comment"
    } else if is("constant.character.escape") {
        "string.escape"
    } else if is("string.regexp") {
        "string.regex"
    } else if is("string") {
        "string"
    } else if is("constant.numeric") {
        "number"
    } else if is("constant.language.boolean") {
        "boolean"
    } else if is("constant") || is("support.constant") || is("entity.name.constant") {
        "constant"
    } else if is("keyword.operator") {
        "operator"
    } else if is("keyword.control.import") || is("meta.preprocessor") {
        "preproc"
    } else if is("keyword") || is("storage.modifier") {
        "keyword"
    } else if is("storage.type") {
        if [
            "class",
            "enum",
            "function",
            "impl",
            "interface",
            "module",
            "namespace",
            "struct",
            "trait",
            "type",
            "let",
            "var",
            "const",
        ]
        .iter()
        .any(|word| scope.contains(word))
        {
            "keyword"
        } else {
            "type"
        }
    } else if is("entity.name.function")
        || is("support.function")
        || is("variable.function")
        || is("meta.function-call")
        || is("support.macro")
    {
        "function"
    } else if is("entity.name.type")
        || is("entity.name.class")
        || is("entity.name.struct")
        || is("entity.name.enum")
        || is("entity.name.trait")
        || is("entity.name.interface")
        || is("entity.other.inherited-class")
        || is("support.type")
        || is("support.class")
    {
        "type"
    } else if is("entity.name.tag") {
        "tag"
    } else if is("entity.other.attribute-name") {
        "attribute"
    } else if is("entity.name.label") {
        "label"
    } else if is("entity.name.section") || is("markup.heading") {
        "title"
    } else if is("variable.language") {
        "variable.special"
    } else if is("variable.other.member")
        || is("variable.other.property")
        || is("support.variable.property")
        || is("meta.mapping.key")
    {
        "property"
    } else if is("variable") {
        "variable"
    } else if is("markup.bold") {
        "emphasis.strong"
    } else if is("markup.italic") {
        "emphasis"
    } else if is("markup.underline.link") {
        "link_uri"
    } else if is("markup.inserted") {
        "string"
    } else if is("markup.deleted") {
        "constant"
    } else if is("markup.changed") {
        "number"
    } else if is("markup.raw") {
        "text.literal"
    } else if is("markup.list") {
        "punctuation.list_marker"
    } else if is("punctuation.section") || is("punctuation.definition.block") {
        "punctuation.bracket"
    } else if is("punctuation.separator") || is("punctuation.terminator") {
        "punctuation.delimiter"
    } else if is("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_colored(language: &str, sample: &str) {
        let styles = highlight(language, sample);
        assert!(!styles.is_empty(), "{language} 应产生着色区间");
        let mut last = 0;
        for (range, name) in &styles {
            assert!(range.start >= last && range.start < range.end, "{language} 区间应有序且非空: {range:?}");
            assert!(sample.is_char_boundary(range.start) && sample.is_char_boundary(range.end), "{language} 区间落在字符边界");
            assert!(!name.is_empty());
            last = range.end;
        }
        assert!(last <= sample.len());
    }

    #[test]
    fn common_languages_and_legacy_ids_highlight() {
        let samples = [
            ("rust", "// note\nfn main() { let x = \"hello\"; }\n"),
            ("c", "// note\nint main(void) { const char *x = \"hello\"; }\n"),
            ("cpp", "// note\nint main() { auto x = \"hello\"; }\n"),
            ("java", "// note\nclass Demo { String x = \"hello\"; }\n"),
            ("python", "# note\ndef demo():\n    return \"hello\"\n"),
            ("go", "// note\npackage main\nvar x = \"hello\"\n"),
            ("javascript", "// note\nconst x = \"hello\";\n"),
            ("typescript", "// note\nconst x: string = \"hello\";\n"),
            ("bash", "# note\nif true; then printf \"hello\"; fi\n"),
            ("lua", "-- note\nlocal x = \"hello\"\n"),
            ("ruby", "# note\ndef demo; \"hello\"; end\n"),
            ("sql", "-- note\nSELECT 'hello';\n"),
            ("yaml", "# note\nmessage: \"hello\"\n"),
            ("toml", "# note\n[demo]\nmessage = \"hello\"\n"),
            ("css", "/* note */\n.demo { content: 'hello'; }\n"),
            ("diff", "diff --git a/demo b/demo\n--- a/demo\n+++ b/demo\n@@ -1 +1 @@\n-old\n+new\n"),
            ("elixir", "# note\ndefmodule Demo do\n  def message, do: \"hello\"\nend\n"),
            ("erb", "<%# note %><%= 'hello' %>\n"),
            ("html", "<!-- note -->\n<a href=\"/demo\">hello</a>\n"),
            ("kotlin", "// note\nfun message(): String = \"hello\"\n"),
            ("make", "# note\nall:\n\t@echo \"hello\"\n"),
            ("markdown", "# Demo\n\n<!-- note -->\n\n```text\nhello\n```\n"),
            ("php", "<?php\n// note\nfunction demo() { return \"hello\"; }\n"),
            ("scala", "// note\nobject Demo { val message = \"hello\" }\n"),
            ("svelte", "<script>const msg = 'hello';</script>\n<p>{msg}</p>\n"),
            ("zig", "// note\npub fn message() []const u8 { return \"hello\"; }\n"),
            ("xml", "<?xml version=\"1.0\"?>\n<entry key=\"demo\">值</entry>\n"),
            ("json", "{\"message\": \"hello\", \"count\": 2}\n"),
            ("astro", "<div class=\"demo\">hello</div>\n"),
            ("csharp", "// note\npublic class Demo { public string Name { get; set; } }\n"),
            ("tsx", "// note\nexport const Demo = () => <div>hello</div>;\n"),
        ];
        for (language, sample) in samples {
            assert_colored(language, sample);
        }
    }

    #[test]
    fn unknown_language_and_large_text_fall_back_to_plain() {
        assert!(highlight("no-such-language", "fn main() {}\n").is_empty());
        assert!(highlight("rust", "").is_empty());
        let large = format!("fn main() {{\n}}\n{}", "x".repeat(MAX_HIGHLIGHT_BYTES));
        assert!(highlight("rust", &large).is_empty());
    }

    #[test]
    fn unicode_ranges_stay_on_char_boundaries() {
        let sample = "// 中文注释 🧪\nconst 名称 = \"值\";\n";
        let styles = highlight("javascript", sample);
        assert!(!styles.is_empty());
        for (range, _) in styles {
            assert!(sample.is_char_boundary(range.start));
            assert!(sample.is_char_boundary(range.end));
        }
    }

    #[test]
    fn dense_highlight_and_cancelled_highlight_fall_back_to_plain() {
        let dense = "let x=1;\n".repeat(4000);
        assert!(dense.len() < MAX_HIGHLIGHT_BYTES);
        assert!(highlight("rust", &dense).is_empty());
        assert!(highlight("rust", "let x=1;\n").capacity() * size_of::<HighlightSpan>() <= MAX_SPAN_BYTES);
        let checks = std::cell::Cell::new(0);
        let result = highlight_until_cancelled("rust", "let x=1;\nlet y=2;\n", || {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        });
        assert!(result.is_empty());
        assert_eq!(checks.get(), 3);
    }
}
