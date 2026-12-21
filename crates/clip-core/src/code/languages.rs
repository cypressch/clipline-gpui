//! Syntect 语法清单：产品里可手动选择、可着色、可自动识别的语言共用同一份真源。

#[cfg(test)]
use std::collections::HashSet;
use std::sync::LazyLock;

use syntect::parsing::{SyntaxReference, SyntaxSet};

#[cfg(test)]
use super::syntax_cache::syntax_set;

/// 手动选择器里排在前面、也有稳定 ID 的常用语言。旧版存下的 ID 通过别名继续可用。
#[cfg(test)]
const CURATED: &[(&str, &str)] = &[
    ("bash", "bash"),
    ("c", "c"),
    ("cpp", "cpp"),
    ("csharp", "cs"),
    ("css", "css"),
    ("diff", "diff"),
    ("dockerfile", "dockerfile"),
    ("elixir", "elixir"),
    ("erb", "erb"),
    ("go", "go"),
    ("graphql", "graphql"),
    ("html", "html"),
    ("java", "java"),
    ("javascript", "javascript"),
    ("json", "json"),
    ("kotlin", "kotlin"),
    ("lua", "lua"),
    ("make", "make"),
    ("markdown", "markdown"),
    ("php", "php"),
    ("python", "python"),
    ("ruby", "ruby"),
    ("rust", "rust"),
    ("scala", "scala"),
    ("sql", "sql"),
    ("svelte", "svelte"),
    ("swift", "swift"),
    ("toml", "toml"),
    ("typescript", "typescript"),
    ("tsx", "tsx"),
    ("vue", "vue"),
    ("xml", "xml"),
    ("yaml", "yaml"),
    ("zig", "zig"),
    ("cmake", "cmake"),
    ("dart", "dart"),
    ("r", "r"),
    ("perl", "perl"),
    ("haskell", "haskell"),
    ("protobuf", "protobuf"),
    ("clojure", "clojure"),
    ("erlang", "erlang"),
    ("fortran", "f90"),
    ("julia", "jl"),
    ("latex", "latex"),
    ("nim", "nim"),
    ("nix", "nix"),
    ("ocaml", "ml"),
    ("pascal", "pas"),
    ("scss", "scss"),
    ("sass", "sass"),
    ("solidity", "sol"),
    ("terraform", "tf"),
    ("groovy", "groovy"),
    ("ini", "ini"),
    ("awk", "awk"),
    ("ada", "ada"),
    ("d", "d"),
    ("fsharp", "fs"),
    ("assembly", "asm"),
    ("matlab", "matlab"),
    ("qml", "qml"),
    ("puppet", "pp"),
    ("rego", "rego"),
    ("robot", "robot"),
    ("sml", "sml"),
    ("tcl", "tcl"),
    ("textile", "textile"),
    ("verilog", "v"),
    ("systemverilog", "sv"),
    ("wgsl", "wgsl"),
    ("glsl", "glsl"),
    ("nginx", "nginx"),
    ("vim", "vim"),
];

/// 旧版代码标记或手写 ID 的兜底映射；新选择器只产出 CURATED 或自动生成的稳定 ID。
const ALIASES: &[(&str, &str)] = &[
    ("astro", "HTML"),
    ("ejs", "HTML (Rails)"),
    ("jsdoc", "JavaScript"),
    ("c++", "C++"),
    ("cs", "C#"),
    ("c#", "C#"),
    ("sh", "Bourne Again Shell (bash)"),
    ("shell", "Bourne Again Shell (bash)"),
    ("py", "Python"),
    ("js", "JavaScript"),
    ("ts", "TypeScript"),
    ("yml", "YAML"),
    ("md", "Markdown"),
    ("rs", "Rust"),
    ("kt", "Kotlin"),
    ("golang", "Go"),
    ("html5", "HTML"),
    ("objc", "Objective-C"),
    ("proto", "Protocol Buffer"),
    ("docker", "Dockerfile"),
    ("rb", "Ruby"),
    ("cc", "C++"),
    ("hpp", "C++"),
];

/// 输出态、结果态等不是语言，避免把 199 个语法全部塞进语言选择器。
#[cfg(test)]
const NOT_LANGUAGES: &[&str] = &[
    "Plain Text",
    "Cargo Build Results",
    "DMD Output",
    "Elm Compile Messages",
    "GFortran Build Results",
    "LaTeX Log",
    "Make Output",
    "R Console",
    "Strace",
    "Command Help",
    "Highlight non-printables",
    "Navigational Bar SV",
    "TestBox",
    "MediawikerPanel",
    "CpuInfo",
    "MemInfo",
    "SSH Common",
    "SSH Crypto",
    "Git Common",
    "CFML Script",
    "CFML Script (Tags)",
];

/// 一种可着色的语言或格式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageInfo {
    /// 存储、同步和筛选使用的稳定标识。
    pub id: String,
    /// 选择器显示名（来自语法名）。
    pub label: String,
    syntax_name: String,
}

// 清单由锁定的 two-face 语法集生成，测试检查顺序、ID 和名称。
static LANGUAGES: LazyLock<Vec<LanguageInfo>> = LazyLock::new(|| {
    include_str!("language-catalog.tsv")
        .lines()
        .map(|line| {
            let (id, name) = line.split_once('\t').expect("语言清单需包含 ID 和名称");
            LanguageInfo {
                id: id.into(),
                label: name.into(),
                syntax_name: name.into(),
            }
        })
        .collect()
});

#[cfg(test)]
fn generate_catalog() -> Vec<LanguageInfo> {
    let syntaxes = syntax_set();
    let mut entries = Vec::new();
    let mut included = HashSet::new();
    for &(id, token) in CURATED {
        if let Some(syntax) = syntaxes.find_syntax_by_token(token)
            && included.insert(syntax.name.clone())
        {
            entries.push(LanguageInfo {
                id: id.to_string(),
                label: syntax.name.clone(),
                syntax_name: syntax.name.clone(),
            });
        }
    }
    let mut rest: Vec<&SyntaxReference> = syntaxes
        .syntaxes()
        .iter()
        .filter(|syntax| !included.contains(&syntax.name) && !NOT_LANGUAGES.contains(&syntax.name.as_str()))
        .collect();
    rest.sort_by_key(|syntax| syntax.name.to_lowercase());
    for syntax in rest {
        let mut id = slug(&syntax.name);
        if id.is_empty() {
            id = syntax.file_extensions.first().cloned().unwrap_or_default();
        }
        if id.is_empty() {
            continue;
        }
        let base = id.clone();
        let mut suffix = 2;
        while entries.iter().any(|entry| entry.id == id) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        entries.push(LanguageInfo {
            id,
            label: syntax.name.clone(),
            syntax_name: syntax.name.clone(),
        });
    }
    entries
}

#[cfg(test)]
fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() {
            dash = true;
        }
    }
    out
}

/// 供界面语言选择器使用的完整语言清单。
pub fn languages() -> &'static [LanguageInfo] {
    &LANGUAGES
}

/// 可着色语言显示名；未知或未登记的语言返回 None。
pub fn language_label(id: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|entry| entry.id == id)
        .or_else(|| {
            let syntax_name = ALIASES.iter().find(|(alias, _)| *alias == id).map(|(_, name)| *name)?;
            LANGUAGES.iter().find(|entry| entry.syntax_name == syntax_name)
        })
        .map(|entry| entry.label.as_str())
}

/// 按存储 ID 或旧别名找到 syntect 语法；未知/纯文本返回 None。
pub(super) fn resolve_syntax<'a>(syntaxes: &'a SyntaxSet, id: &str) -> Option<&'a SyntaxReference> {
    if let Some(entry) = LANGUAGES.iter().find(|entry| entry.id == id) {
        return syntaxes.find_syntax_by_name(&entry.syntax_name);
    }
    if let Some((_, name)) = ALIASES.iter().find(|(alias, _)| *alias == id) {
        return syntaxes.find_syntax_by_name(name);
    }
    syntaxes
        .find_syntax_by_token(id)
        .filter(|syntax| syntax.name != "Plain Text")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_list_is_unique_and_resolves_every_entry() {
        let syntaxes = syntax_set();
        let list = languages();
        assert_eq!(list, generate_catalog());
        let mut ids = HashSet::new();
        for entry in list {
            assert!(ids.insert(entry.id.as_str()), "重复语言 ID: {}", entry.id);
            assert!(resolve_syntax(&syntaxes, &entry.id).is_some(), "{} 无法解析", entry.id);
            assert!(!entry.label.is_empty());
        }
    }

    #[test]
    fn legacy_language_ids_still_resolve() {
        let syntaxes = syntax_set();
        for id in [
            "astro", "ejs", "jsdoc", "csharp", "c++", "cs", "sh", "py", "js", "ts", "yml", "md", "rs", "kt",
            "xml", "rust", "cpp", "java", "python", "typescript", "bash", "toml", "yaml", "sql", "css", "html",
        ] {
            assert!(resolve_syntax(&syntaxes, id).is_some(), "旧 ID {id} 应仍可着色");
        }
        assert!(resolve_syntax(&syntaxes, "no-such-language").is_none());
        assert!(resolve_syntax(&syntaxes, "text").is_none());
    }
}
