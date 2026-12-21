//! 代码识别：先用廉价结构特征筛掉普通文本，再用候选语言做 syntect 着色验证。
//!
//! 剪贴板里没有可靠的语言声明，检测只决定「像不像代码」和「可能是哪种语言」；
//! 证据不足时返回语言未知，不把普通句子、日志、笔记硬塞进代码筛选。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{LazyLock, Mutex};

use syntect::parsing::{ParseState, ScopeStack};
use syntect::util::LinesWithEndings;

use crate::model::Kind;
use super::languages::resolve_syntax;
use super::syntax_cache::syntax_set;

/// 只检测较短的完整输入；超过后保留原文与既有类型，交手动标记。
pub const MAX_DETECT_BYTES: usize = 16 * 1024;
/// 结构评分达到该值才进入语言验证/归类。
const CODE_SCORE_MIN: usize = 3;
/// syntect 验证只看前缀，避免 16 KiB 大输入拖慢数据库装载。
const VERIFY_PREFIX_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detection {
    Text,
    Code(Option<String>),
}

/// 产品调用入口：普通文字返回 None，代码返回 Some(语言 ID / 未知空串)。
pub fn detect_language(kind: Kind, text: &str) -> Option<String> {
    match detect(kind, text) {
        Detection::Text => None,
        Detection::Code(language) => Some(language.unwrap_or_default()),
    }
}

pub fn detect(kind: Kind, text: &str) -> Detection {
    if kind != Kind::Text || text.len() > MAX_DETECT_BYTES {
        return Detection::Text;
    }
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Detection::Text;
    }
    cached(trimmed)
}

fn cached(text: &str) -> Detection {
    static CACHE: LazyLock<Mutex<HashMap<(usize, u64), Detection>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    const LIMIT: usize = 2048;
    let key = (text.len(), hash(text));
    if let Ok(cache) = CACHE.lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit.clone();
    }
    let result = detect_uncached(text);
    if let Ok(mut cache) = CACHE.lock() {
        if cache.len() >= LIMIT {
            cache.clear();
        }
        cache.insert(key, result.clone());
    }
    result
}

fn hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn detect_uncached(text: &str) -> Detection {
    // 有效 JSON 对象/数组继续走既有 JSON 预览，不参与自动代码归类。
    if text.starts_with(['{', '['])
        && matches!(
            serde_json::from_str::<serde_json::Value>(text),
            Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
        )
    {
        return Detection::Text;
    }
    if looks_like_url_or_color(text) {
        return Detection::Text;
    }
    if text.starts_with("<?php") && text.len() > 5 {
        return Detection::Code(Some("php".into()));
    }
    if let Some(result) = detect_markup(text) {
        return result;
    }
    if let Some(language) = shebang_language(text) {
        return Detection::Code(Some(language.into()));
    }
    if looks_like_diff(text) {
        return Detection::Code(Some("diff".into()));
    }
    if let Some(language) = single_line_sql(text) {
        return Detection::Code(Some(language.into()));
    }

    let features = Features::new(text);
    if features.non_empty == 0 {
        return Detection::Text;
    }
    let candidates = ranked_candidates(&features);
    if features.non_empty == 1 {
        return detect_single_line(text, &features, &candidates);
    }

    let config = detect_config(&features);
    let score = features.generic_score() + config.map_or(0, |(_, bonus)| bonus);
    if features.rejected_by_prose(score) {
        return Detection::Text;
    }
    if let Some((language, _)) = config {
        if verify(language, text).is_some_and(|score| score.is_code()) {
            return Detection::Code(Some(language.into()));
        }
        return if score >= CODE_SCORE_MIN { Detection::Code(None) } else { Detection::Text };
    }
    if score < CODE_SCORE_MIN {
        // 结构分不够，但明确的语言标记 + syntect 验证通过时仍收下，兼容单行方法体等片段。
        if let Some((id, rule_score)) = candidates.first().copied()
            && rule_score >= 6
            && verify(id, text).is_some_and(|score| score.is_code())
        {
            return Detection::Code(Some(id.into()));
        }
        return Detection::Text;
    }
    match choose_language(text, &candidates) {
        Some(language) => Detection::Code(Some(language.into())),
        // 结构线索刚过线又没有语言验证通过时（如函数头配普通文字），不硬归代码。
        None if score >= CODE_SCORE_MIN + 3 => Detection::Code(None),
        None => Detection::Text,
    }
}

fn detect_single_line(text: &str, features: &Features<'_>, candidates: &[(&'static str, usize)]) -> Detection {
    let line = text.trim();
    if features.rejected_by_prose(0) {
        return Detection::Text;
    }
    if let Some((id, rule_score)) = candidates.first().copied()
        && rule_score >= 4
        && has_code_punctuation(line)
        && verify(id, text).is_some_and(|score| score.is_code())
    {
        return Detection::Code(Some(id.into()));
    }
    if looks_like_declaration(line) {
        let top = candidates.first().copied();
        let second = candidates.get(1).map_or(0, |(_, score)| *score);
        let language = top.filter(|(_, score)| *score >= 3 && *score > second).map(|(id, _)| id);
        let language = language.filter(|id| verify(id, text).is_some_and(|s| s.is_code()));
        return Detection::Code(language.map(str::to_owned));
    }
    Detection::Text
}

fn choose_language(text: &str, candidates: &[(&'static str, usize)]) -> Option<String> {
    // 候选按规则分从高到低排列；同分时保持规则表里的常用语言优先级。
    // 首个通过 syntect 验证的即为结果。
    for &(id, rule_score) in candidates.iter().take(2) {
        if rule_score >= 2 && verify(id, text).is_some_and(|score| score.is_code()) {
            return Some(id.to_owned());
        }
    }
    None
}

fn detect_config(features: &Features<'_>) -> Option<(&'static str, usize)> {
    if features.log_lines >= 2 && features.log_lines * 2 >= features.non_empty {
        return None;
    }
    if features.has_braces {
        return None;
    }
    if features.section_lines >= 1 && features.eq_kv_lines >= 1 {
        let language = if features.eq_value_typed { "toml" } else { "ini" };
        return Some((language, 4));
    }
    if features.colon_kv_lines >= 2 || (features.colon_kv_lines >= 1 && features.indented_colon_child) {
        return Some(("yaml", 3));
    }
    if features.tab_recipe_lines >= 1 && features.lines.iter().any(|line| line.trim_end().ends_with(':')) {
        return Some(("make", 3));
    }
    if features.dockerfile_lines >= 2 {
        return Some(("dockerfile", 3));
    }
    None
}

fn verify(language: &str, text: &str) -> Option<SyntaxScore> {
    let syntaxes = syntax_set();
    let syntax = resolve_syntax(&syntaxes, language)?;
    let sample = verify_prefix(text);
    Some(score_syntax(&syntaxes, syntax, sample))
}

fn verify_prefix(text: &str) -> &str {
    if text.len() <= VERIFY_PREFIX_BYTES {
        return text;
    }
    let mut end = VERIFY_PREFIX_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    if let Some(newline) = head.rfind('\n')
        && newline > end / 2
    {
        return &head[..newline];
    }
    head
}

#[derive(Default)]
struct SyntaxScore {
    nonws: usize,
    invalid: usize,
    strong_bytes: usize,
    strong_tokens: usize,
}

impl SyntaxScore {
    fn is_code(&self) -> bool {
        self.nonws > 0
            && self.strong_tokens >= 2
            && self.strong_bytes * 3 >= self.nonws
            && self.invalid * 4 <= self.nonws
    }
}

fn score_syntax(syntaxes: &syntect::parsing::SyntaxSet, syntax: &syntect::parsing::SyntaxReference, text: &str) -> SyntaxScore {
    let markup = matches!(
        syntax.name.as_str(),
        "XML" | "HTML" | "HTML (Rails)" | "HTML (Jinja2)" | "HTML (Twig)" | "Vue Component" | "Svelte"
    );
    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut cache = HashMap::new();
    let mut score = SyntaxScore { nonws: text.bytes().filter(|b| !b.is_ascii_whitespace()).count(), ..Default::default() };
    let mut classify = |stack: &ScopeStack, slice: &str, score: &mut SyntaxScore| {
        if slice.trim().is_empty() {
            return;
        }
        // 容器/标点 scope 忽略后继续向外找语义 scope（例如 string 外层的 string）。
        let class = stack.scopes.iter().rev().find_map(|scope| {
            let class = *cache.entry(*scope).or_insert_with(|| scope_class(&scope.build_string(), markup));
            (class != ScopeClass::Ignore).then_some(class)
        });
        let bytes = slice.bytes().filter(|b| !b.is_ascii_whitespace()).count();
        match class {
            Some(ScopeClass::Invalid) => score.invalid += bytes,
            Some(ScopeClass::Strong) => {
                score.strong_bytes += bytes;
                score.strong_tokens += 1;
            }
            Some(ScopeClass::Ignore) | None => {}
        }
    };
    for line in LinesWithEndings::from(text) {
        let Ok(operations) = parser.parse_line(line, syntaxes) else { continue };
        let mut cursor = 0usize;
        for (index, operation) in operations {
            if index > line.len() || !line.is_char_boundary(index) {
                continue;
            }
            if index > cursor {
                classify(&stack, &line[cursor..index], &mut score);
                cursor = index;
            }
            let _ = stack.apply(&operation);
        }
        if cursor < line.len() {
            classify(&stack, &line[cursor..], &mut score);
        }
    }
    score
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeClass {
    Strong,
    Invalid,
    Ignore,
}

fn scope_class(scope: &str, markup: bool) -> ScopeClass {
    let is = |prefix: &str| scope == prefix || scope.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('.'));
    if is("invalid") {
        return ScopeClass::Invalid;
    }
    // source/text/meta 与标点是容器 scope，不能把整段正文算成代码 token；
    // 返回 Ignore 让调用方继续向外找 string/keyword 等语义 scope。
    if is("punctuation.definition.string") || is("punctuation.definition.comment") || is("comment") || is("source")
        || is("text") || is("meta") || is("punctuation")
        || is("constant") && !is("constant.other.color") && !is("constant.numeric") && !is("constant.language") && !is("constant.character")
        || is("variable") && !is("variable.declaration") && !is("variable.function")
    {
        return ScopeClass::Ignore;
    }
    if is("string") || is("constant.numeric") || is("constant.language") || is("constant.character") || is("constant.other.color")
        || is("keyword") || is("storage") || is("variable.function") || is("variable.declaration")
        || is("support.function") || is("support.type") || is("support.class") || is("support.constant") || is("support.macro")
        || is("entity.name.function") || is("entity.name.type") || is("entity.name.class") || is("entity.name.struct")
        || is("entity.name.enum") || is("entity.name.interface") || is("entity.name.namespace") || is("entity.name.constant")
        || is("entity.name.field") || is("entity.name.query") || is("entity.name.fragment")
        || is("entity.name.mutation") || is("entity.name.subscription") || is("variable.parameter")
        || is("entity.name.label") || is("entity.name.section") || is("entity.other.attribute-name")
        || (markup && (is("entity.name.tag") || is("entity.other")))
    {
        return ScopeClass::Strong;
    }
    ScopeClass::Ignore
}

#[derive(Default)]
struct Features<'a> {
    lines: Vec<&'a str>,
    lower: String,
    words: HashSet<String>,
    non_empty: usize,
    prose_lines: usize,
    bullet_lines: usize,
    log_lines: usize,
    indent_lines: usize,
    indented_after_code: usize,
    semicolon_lines: usize,
    brace_end_lines: usize,
    assign_lines: usize,
    call_lines: usize,
    decl_any: bool,
    section_lines: usize,
    eq_kv_lines: usize,
    eq_value_typed: bool,
    colon_kv_lines: usize,
    indented_colon_child: bool,
    tab_recipe_lines: usize,
    dockerfile_lines: usize,
    has_braces: bool,
    cjk_chars: usize,
    cjk_punct: usize,
}

impl<'a> Features<'a> {
    fn new(text: &'a str) -> Self {
        let mut f = Self { lines: text.lines().collect(), lower: text.to_ascii_lowercase(), ..Default::default() };
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let byte = bytes[i];
            if byte.is_ascii_alphabetic() || byte == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                f.words.insert(text[start..i].to_ascii_lowercase());
            } else {
                i += 1;
            }
        }
        f.cjk_chars = text.chars().filter(|ch| ('\u{4e00}'..='\u{9fff}').contains(ch)).count();
        f.cjk_punct = text.chars().filter(|ch| "，。！？；：".contains(*ch)).count();
        f.has_braces = text.contains('{') || text.contains('}');
        let docker_instructions = ["from ", "run ", "copy ", "add ", "workdir ", "cmd ", "entrypoint ", "env ", "expose ", "volume ", "label ", "user ", "arg ", "onbuild ", "healthcheck "];
        let mut prev_nonempty = "";
        let mut first_docker = false;
        let mut docker_distinct = HashSet::new();
        for (index, raw) in f.lines.iter().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            f.non_empty += 1;
            let has_code_symbol = line.bytes().any(|b| matches!(b, b'{' | b'}' | b';' | b'=' | b'(' | b')' | b'[' | b']' | b'<' | b'>'));
            let letters = line.chars().filter(|ch| ch.is_alphabetic()).count();
            let cjk = line.chars().filter(|ch| ('\u{4e00}'..='\u{9fff}').contains(ch)).count();
            if !has_code_symbol
                && ((line.ends_with(['.', '!', '?']) && letters >= 12)
                    || (cjk >= 4 && line.chars().any(|ch| "，。！？；".contains(ch))))
            {
                f.prose_lines += 1;
            }
            let trimmed_lower = line.to_ascii_lowercase();
            if trimmed_lower.starts_with("- ") || trimmed_lower.starts_with("* ") || trimmed_lower.starts_with("• ") {
                f.bullet_lines += 1;
            }
            if looks_like_bullet_number(line) {
                f.bullet_lines += 1;
            }
            if is_log_line(line) {
                f.log_lines += 1;
            }
            if line.ends_with(';') {
                f.semicolon_lines += 1;
            }
            if line.ends_with('{') || line == "}" || line.ends_with('}') {
                f.brace_end_lines += 1;
            }
            if raw.starts_with([' ', '\t']) {
                f.indent_lines += 1;
                if prev_nonempty.ends_with(['{', ':']) {
                    f.indented_after_code += 1;
                }
            }
            if raw.starts_with('\t') && prev_nonempty.ends_with(':') {
                f.tab_recipe_lines += 1;
            }
            let declaration = looks_like_declaration(line);
            if declaration {
                f.decl_any = true;
            }
            if has_assignment(line) {
                f.assign_lines += 1;
            }
            if !declaration && looks_like_call(line) {
                f.call_lines += 1;
            }
            if let Some(value) = eq_kv_value(line) {
                f.eq_kv_lines += 1;
                let value = value.trim();
                if value.starts_with(['"', '\'', '[', '{']) || matches!(value, "true" | "false")
                {
                    f.eq_value_typed = true;
                }
            }
            if let Some((key, value)) = colon_kv(line) {
                if value.is_some() || f.lines.get(index + 1).is_some_and(|next| next.starts_with([' ', '\t']) && !next.trim().is_empty()) {
                    f.colon_kv_lines += 1;
                }
                let _ = key;
                if value.is_none() && f.lines.get(index + 1).is_some_and(|next| next.starts_with([' ', '\t']) && colon_kv(next.trim()).is_some_and(|(_, v)| v.is_some())) {
                    f.indented_colon_child = true;
                }
            }
            if line.starts_with('[') && line.ends_with(']') && line.len() > 2 && line[1..line.len() - 1].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) {
                f.section_lines += 1;
            }
            if docker_instructions.iter().any(|prefix| trimmed_lower.starts_with(prefix)) {
                if trimmed_lower.starts_with("from ") && index == f.lines.iter().position(|line| !line.trim().is_empty()).unwrap_or(0) {
                    first_docker = true;
                }
                if let Some(first) = trimmed_lower.split_whitespace().next() {
                    docker_distinct.insert(first.to_owned());
                }
                f.dockerfile_lines += 1;
            }
            prev_nonempty = line;
        }
        if !first_docker && !docker_distinct.contains("from") || docker_distinct.len() < 2 {
            f.dockerfile_lines = 0;
        }
        f
    }

    fn generic_score(&self) -> usize {
        let mut score = 0usize;
        if self.lower.contains('{') && self.lower.contains('}') {
            score += 4;
        } else if self.lower.contains('{') || self.lower.contains('}') {
            score += 2;
        }
        score += self.semicolon_lines.min(3) * 2;
        score += self.brace_end_lines.min(3);
        let mut ops = 0;
        for op in ["=>", "::", "->", ":=", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/="] {
            if self.lower.contains(op) {
                ops += 1;
            }
        }
        score += ops.min(3) * 2;
        if self.lower.contains("#include") || self.lower.contains("#define") {
            score += 4;
        }
        if self.decl_any {
            score += 3;
        }
        score += self.assign_lines.min(2);
        score += self.call_lines.min(1);
        if self.lower.contains("//") || self.lower.contains("/*") {
            score += 1;
        }
        if self.indent_lines >= 2 {
            score += 1;
        }
        if self.indented_after_code >= 1 {
            score += 1;
        }
        if self.tab_recipe_lines >= 1 {
            score += 3;
        }
        if self.lower.contains("$(") || self.lower.contains("${") || self.lower.contains("$var") {
            score += 2;
        }
        let keyword_hits = ["class", "struct", "interface", "enum", "impl", "return", "const", "let", "var", "public", "private", "package", "import"]
            .iter()
            .filter(|word| self.words.contains(**word))
            .count();
        if score > 0 {
            score += keyword_hits.min(3);
        }
        score
    }

    fn rejected_by_prose(&self, score: usize) -> bool {
        if self.non_empty == 0 {
            return true;
        }
        if self.log_lines >= 2 && self.log_lines * 2 >= self.non_empty {
            return true;
        }
        if self.bullet_lines >= 2 && score < 5 {
            return true;
        }
        if self.prose_lines >= 2 && self.prose_lines * 2 >= self.non_empty && score < 8 {
            return true;
        }
        if self.prose_lines >= 1 && self.non_empty <= 2 && score < 4 {
            return true;
        }
        if self.cjk_chars >= 8 && self.cjk_punct >= 1 && score < 4 {
            return true;
        }
        false
    }
}

fn looks_like_bullet_number(line: &str) -> bool {
    let mut digits = 0;
    for (index, ch) in line.char_indices() {
        if ch.is_ascii_digit() {
            digits += 1;
            continue;
        }
        if index == 0 || digits == 0 {
            return false;
        }
        return ch == '.' || ch == ')' && line[index + ch.len_utf8()..].starts_with(' ');
    }
    false
}

fn is_log_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let digits = |range: Range<usize>| bytes.get(range).is_some_and(|part| part.iter().all(u8::is_ascii_digit));
    if bytes.len() >= 10 && digits(0..4) && bytes[4] == b'-' && digits(5..7) && bytes[7] == b'-' && digits(8..10) {
        return true;
    }
    if bytes.len() >= 9 && bytes[0] == b'[' && bytes.get(1..4).is_some_and(|part| part.iter().all(u8::is_ascii_digit)) && bytes[4] == b'-' {
        return true;
    }
    if bytes.len() >= 8 && digits(0..2) && bytes[2] == b':' && digits(3..5) && bytes[5] == b':' {
        return true;
    }
    let upper = line.trim_start();
    ["INFO ", "WARN ", "ERROR ", "DEBUG ", "TRACE "].iter().any(|level| upper.starts_with(level))
}

fn has_assignment(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (i, byte) in bytes.iter().enumerate() {
        if *byte != b'=' {
            continue;
        }
        let prev = i.checked_sub(1).and_then(|i| bytes.get(i)).copied();
        let next = bytes.get(i + 1).copied();
        if matches!(prev, Some(b'=' | b'!' | b'<' | b'>' | b':')) || matches!(next, Some(b'=' | b'>')) {
            continue;
        }
        if i > 0 && next != Some(b' ') && prev != Some(b' ') {
            continue;
        }
        return true;
    }
    false
}

fn looks_like_call(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (i, byte) in bytes.iter().enumerate() {
        if *byte != b'(' {
            continue;
        }
        if i == 0 {
            return false;
        }
        let mut start = i;
        while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'_' | b'.' | b'!' | b':')) {
            start -= 1;
        }
        if start < i && bytes[start].is_ascii_alphabetic() && line[i..].contains(')') {
            return true;
        }
    }
    false
}

fn looks_like_declaration(line: &str) -> bool {
    let line = line.trim();
    let Some(open) = line.find('(') else { return false };
    if !line.contains(')') {
        return false;
    }
    let head = line[..open].trim_end();
    let Some(name) = head.split_whitespace().last() else { return false };
    if !is_identifier(name) {
        return false;
    }
    let before = head[..head.len() - name.len()].trim();
    if before.is_empty() {
        return false;
    }
    let first = before.split_whitespace().next().unwrap_or("").trim_end_matches([':', '&', '*']);
    if matches!(first, "if" | "for" | "while" | "switch" | "catch" | "return" | "new" | "else" | "throw" | "case" | "when") {
        return false;
    }
    if before.contains(['=', ';', '"', '\'', '!']) {
        return false;
    }
    true
}

fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn has_code_punctuation(line: &str) -> bool {
    line.bytes().any(|b| matches!(b, b'{' | b'}' | b';' | b'=' | b'(' | b')' | b'[' | b']' | b'<' | b'>' | b':' | b'.'))
}

fn looks_like_url_or_color(text: &str) -> bool {
    let trimmed = text.trim();
    if !trimmed.contains(char::is_whitespace) && (trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 4 && bytes[0] == b'#' && matches!(bytes.len(), 4 | 7 | 9) && bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return true;
    }
    false
}

fn shebang_language(text: &str) -> Option<&'static str> {
    let first = text.lines().next()?.trim();
    let rest = first.strip_prefix("#!")?;
    if rest.trim().is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let interpreters = [
        ("python", "python"),
        ("bash", "bash"),
        ("zsh", "bash"),
        ("/sh", "bash"),
        (" sh", "bash"),
        ("node", "javascript"),
        ("deno", "typescript"),
        ("ruby", "ruby"),
        ("perl", "perl"),
        ("php", "php"),
        ("lua", "lua"),
        ("awk", "awk"),
        ("elixir", "elixir"),
        ("escript", "erlang"),
    ];
    interpreters
        .iter()
        .find(|(needle, _)| lower.contains(needle))
        .map(|(_, language)| *language)
}

fn looks_like_diff(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first().is_some_and(|line| line.starts_with("diff --git ")) {
        return true;
    }
    let has_minus = lines.iter().any(|line| line.starts_with("--- "));
    let has_plus = lines.iter().any(|line| line.starts_with("+++ "));
    let has_hunk = lines.iter().any(|line| line.starts_with("@@ "));
    has_minus && has_plus && has_hunk
}

fn single_line_sql(text: &str) -> Option<&'static str> {
    let line = text.trim();
    if line.contains('\n') || !line.ends_with(';') {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    let starts = ["select ", "insert into ", "update ", "delete from ", "create table ", "alter table ", "drop table ", "with "]
        .iter()
        .any(|prefix| lower.starts_with(prefix));
    (starts && verify("sql", line).is_some_and(|score| score.is_code())).then_some("sql")
}

fn detect_markup(text: &str) -> Option<Detection> {
    if !text.starts_with('<') {
        return None;
    }
    if text.to_ascii_lowercase().starts_with("<!doctype") {
        // 保留旧规则：带 DTD 的片段不自动归类，避免外部实体/占位片段误判。
        return Some(Detection::Text);
    }
    if roxmltree::Document::parse(text).is_ok() {
        let language = markup_language(text);
        return Some(Detection::Code(Some(language.into())));
    }
    if scan_markup_fragment(text) {
        let language = markup_language(text);
        return Some(Detection::Code(Some(language.into())));
    }
    Some(Detection::Text)
}

fn markup_language(text: &str) -> &'static str {
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        if after.starts_with('?') || after.starts_with('!') {
            rest = after;
            continue;
        }
        let close = after.starts_with('/');
        let name_start = if close { 1 } else { 0 };
        let name: String = after[name_start..]
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':'))
            .collect();
        if !name.is_empty() {
            let lower = name.to_ascii_lowercase();
            return if HTML_TAGS.contains(&lower.as_str()) { "html" } else { "xml" };
        }
        rest = after;
    }
    "xml"
}

const HTML_TAGS: &[&str] = &[
    "html", "head", "body", "div", "span", "a", "p", "img", "br", "meta", "link", "script", "style", "input", "button", "form", "table",
    "ul", "ol", "li", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "header", "footer", "nav", "main", "canvas", "video", "audio",
];

/// 校验 XML/HTML 片段：标签名、属性引号、配对与尾部非空白都检查。
fn scan_markup_fragment(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut seen = false;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            if stack.is_empty() {
                if !text[i..].chars().next().is_some_and(char::is_whitespace) {
                    return false;
                }
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            } else {
                match text[i..].find('<') {
                    Some(next) => i += next,
                    None => return false,
                }
            }
            continue;
        }
        if text[i..].starts_with("<!--") {
            let Some(end) = text[i + 4..].find("-->") else { return false };
            i += 4 + end + 3;
            continue;
        }
        if text[i..].starts_with("<![CDATA[") && !stack.is_empty() {
            let Some(end) = text[i + 9..].find("]]>") else { return false };
            i += 9 + end + 3;
            continue;
        }
        if text[i..].starts_with("<!") || text[i..].starts_with("<?") {
            return false;
        }
        let closing = text[i..].starts_with("</");
        let name_start = i + if closing { 2 } else { 1 };
        let mut cursor = name_start;
        while cursor < bytes.len() && (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'-' | b'_' | b':' | b'.')) {
            cursor += 1;
        }
        if cursor == name_start || !bytes[name_start].is_ascii_alphabetic() {
            return false;
        }
        let name = text[name_start..cursor].to_owned();
        let mut quote = None;
        let mut gt = None;
        let mut attr_seen = false;
        while cursor < bytes.len() {
            let byte = bytes[cursor];
            match quote {
                Some(q) => {
                    if byte == q {
                        quote = None;
                    }
                    cursor += 1;
                }
                None => {
                    if byte == b'"' || byte == b'\'' {
                        quote = Some(byte);
                        attr_seen = true;
                    } else if byte == b'<' {
                        return false;
                    } else if byte == b'>' {
                        gt = Some(cursor);
                        break;
                    } else if byte == b'=' {
                        attr_seen = true;
                    }
                    cursor += 1;
                }
            }
        }
        let Some(gt) = gt else { return false };
        let inside = &text[name_start..gt];
        if closing {
            if inside.trim_end() != name || attr_seen {
                return false;
            }
            let Some((open, _)) = stack.pop() else { return false };
            if open != name {
                return false;
            }
            seen = true;
        } else {
            let self_closing = text[..gt].trim_end().ends_with('/');
            let body = inside.trim_end();
            let expected_name_len = name.len();
            if body.len() > expected_name_len {
                let attrs = &body[expected_name_len..];
                if !attrs.trim().is_empty() && !attrs.trim().starts_with('/') && !attrs.chars().next().is_some_and(char::is_whitespace) {
                    return false;
                }
            }
            if self_closing {
                seen = true;
            } else {
                stack.push((name, attr_seen));
            }
        }
        i = gt + 1;
        if stack.is_empty() && i < bytes.len() && !text[i..].trim_start().is_empty() {
            let next = text[i..].trim_start();
            if !next.starts_with('<') {
                return false;
            }
        }
    }
    // 完整元素/自闭合标签，或单个带属性的起始标签（复制 XML 某个标签的常见片段）。
    (stack.is_empty() && seen) || (stack.len() == 1 && !seen && stack[0].1)
}

fn eq_kv_value(line: &str) -> Option<&str> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    if !is_config_key(key) || value.starts_with('=') || value.is_empty() {
        return None;
    }
    Some(value)
}

fn colon_kv(line: &str) -> Option<(&str, Option<&str>)> {
    let (key, value) = line.split_once(':')?;
    let key = key.trim();
    if !is_config_key(key) {
        return None;
    }
    if value.starts_with("//") {
        return None;
    }
    let value = value.trim();
    if value.is_empty() {
        Some((key, None))
    } else if !value.ends_with(['.', '!', '?', ';']) {
        Some((key, Some(value)))
    } else {
        None
    }
}

fn is_config_key(key: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && key.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}


mod rules;
use rules::ranked_candidates;

#[cfg(test)]
mod tests;
