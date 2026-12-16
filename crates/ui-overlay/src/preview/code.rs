use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::{HighlightStyle, SharedString};
use std::ops::Range;

/// 解析语言 ID 对应的语义着色区间并套上 GPUI 主题色。
///
/// 着色本身走 `clip_core::code::highlight`（syntect 正则/scope），
/// 这里只负责把语义名（keyword/string/comment…）换成当前明暗主题的颜色。
pub(super) fn styles(body: SharedString, language: String, dark: bool) -> Vec<(Range<usize>, HighlightStyle)> {
    let theme = if dark { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    clip_core::code::highlight(&language, &body)
        .into_iter()
        .filter_map(|(range, name)| {
            let style = theme.style(name)?;
            (style.color.is_some() && range.start < range.end).then_some((range, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_preview_produces_colors_for_highlighted_languages() {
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
            ("erb", "<%# note %><%= 'hello' %>\n"),
            ("elixir", "# note\ndefmodule Demo do\n  def message, do: \"hello\"\nend\n"),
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
            ("csharp", "// note\npublic class Demo { public string Name { get; set; } }\n"),
            ("tsx", "// note\nexport const Demo = () => <div>hello</div>;\n"),
            ("astro", "<div class=\"demo\">hello</div>\n"),
            ("ejs", "<%# note %><%= 'hello' %>\n"),
            ("jsdoc", "// note\n/** @param {string} message */\nfunction demo(message) { return message; }\n"),
        ];
        for (id, sample) in samples {
            for dark in [false, true] {
                assert!(!styles(sample.into(), id.into(), dark).is_empty(), "{id}: dark={dark}");
            }
        }
    }
}
