//! 横竖纸卡共用的粗体语言印记。

use super::*;

fn abbreviation(language: &str) -> String {
    if language.is_empty() {
        return "CODE".into();
    }
    let label = clip_core::code::language_label(language).unwrap_or(language);
    let short = match label {
        "JavaScript" => "JS",
        "TypeScript" => "TS",
        "JavaScript (JSX)" => "JSX",
        "TypeScriptReact" => "TSX",
        "Python" => "PY",
        "Markdown" => "MD",
        "PowerShell" => "PS",
        "Kotlin" => "KT",
        "Swift" => "SWFT",
        "Dockerfile" => "DOCK",
        "GraphQL" => "GQL",
        "Objective-C" => "ObjC",
        "Objective-C++" => "OC++",
        other => other,
    };
    short.chars().flat_map(char::to_uppercase).take(4).collect()
}

pub(super) fn mark(language: &str, p: Palette, scale: f32, left: Pixels, top: Pixels) -> Div {
    div().absolute().left(left).top(top).h(px(18. * scale)).px(px(4. * scale))
        .flex().items_center().rounded(rs(4.)).bg(p.card)
        .text_color(p.accent).text_size(px(13. * scale))
        .font_family("Arial Black").font_weight(FontWeight::BLACK)
        .child(abbreviation(language))
}

#[cfg(test)]
mod tests {
    use super::abbreviation;

    #[test]
    fn display_marks_are_short_for_every_supported_language() {
        assert_eq!(abbreviation("javascript"), "JS");
        assert_eq!(abbreviation("cpp"), "C++");
        assert_eq!(abbreviation(""), "CODE");
        for language in clip_core::code::languages() {
            let short = abbreviation(&language.id);
            assert!((1..=4).contains(&short.chars().count()), "{}", language.id);
        }
    }
}
