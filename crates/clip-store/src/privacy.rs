//! 剪贴板入库策略和显示遮盖。原文仍由历史库负责。
use regex::{Regex, RegexBuilder, RegexSet};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, RwLock};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Skip,
    #[default]
    Mask,
    Show,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    pub executable: String,
    pub skip: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub enabled: bool,
    pub mode: Mode,
    pub apps: Vec<AppRule>,
    pub apps_enabled: bool,
    pub phone_enabled: bool,
    pub identity_enabled: bool,
    pub disabled_patterns: Vec<String>,
    pub patterns: Vec<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: true, mode: Mode::Mask, apps: Vec::new(), apps_enabled: true,
            patterns: Vec::new(), disabled_patterns: Vec::new(), phone_enabled: false,
            identity_enabled: false,
        }
    }
}

pub const MAX_PATTERNS: usize = 16;
pub const MAX_APPS: usize = 64;
pub const PHONE_PATTERN: &str = r"(?-u:\b)(?:\+?86[ -]?)?1[3-9][0-9]{9}(?-u:\b)";
pub const IDENTITY_PATTERN: &str = r"(?-u:\b)[1-9][0-9]{5}(?:18|19|20)[0-9]{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{3}[0-9Xx](?-u:\b)";

impl Preferences {
    pub fn app_filtered(&self, executable: &str) -> bool {
        self.apps.iter().any(|app| app.skip
            && executable_key(&app.executable).is_some_and(|key| key.eq_ignore_ascii_case(executable)))
    }

    pub fn pattern_enabled(&self, pattern: &str) -> bool {
        !self.disabled_patterns.iter().any(|disabled| disabled == pattern)
    }

    fn active_patterns(&self) -> impl Iterator<Item = &str> {
        [(self.phone_enabled, PHONE_PATTERN), (self.identity_enabled, IDENTITY_PATTERN)]
            .into_iter().filter_map(|(enabled, pattern)| enabled.then_some(pattern))
            .chain(self.patterns.iter().take(MAX_PATTERNS).map(String::as_str)
                .filter(|pattern| self.pattern_enabled(pattern)))
    }
}

static BUILTIN: LazyLock<RegexSet> = LazyLock::new(|| RegexSet::new([
    r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----",
    r"\bgh[pousr]_[A-Za-z0-9]{36,}\b",
    r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
    r"\bsk-(?:proj-[A-Za-z0-9_-]{32,}|[A-Za-z0-9_]{32,})",
    r"\bxox[abprs]-[A-Za-z0-9-]{20,}",
    r"\b(?:api|access|refresh|secret)_token_[A-Za-z0-9_-]{24,}",
    r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
    r"\beyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{8,}",
    r#"(?i)\b(?:api[_-]?key|secret_key|client_secret|access_token|refresh_token|auth_token|bearer)["']?[ \t]*[:=][ \t]*["']?[a-z0-9_./+=~-]{24,}"#,
]).expect("valid clipboard credential patterns"));

fn compile(pattern: &str) -> Option<Regex> {
    if pattern.len() > 512 || pattern.trim().is_empty() {
        return None;
    }
    let regex = RegexBuilder::new(pattern).size_limit(512 * 1024).build().ok()?;
    (!regex.is_match("")).then_some(regex)
}

pub fn valid_pattern(pattern: &str) -> bool {
    compile(pattern).is_some()
}

pub fn executable_key(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let stem = raw.get(..raw.len().saturating_sub(4))
        .filter(|_| raw.get(raw.len().saturating_sub(4)..).is_some_and(|ext| ext.eq_ignore_ascii_case(".exe")))
        .unwrap_or(raw);
    (!stem.is_empty() && stem.len() <= 128 && !stem.contains(['/', '\\', ':'])
        && !stem.chars().any(char::is_control)).then_some(stem)
}

pub struct Policy {
    prefs: Preferences,
    patterns: Vec<Regex>,
}

impl Policy {
    pub fn matches(&self, text: &str) -> bool {
        BUILTIN.is_match(text) || self.patterns.iter().any(|rule| rule.is_match(text))
    }

    pub fn needs_source(&self) -> bool {
        self.prefs.enabled && self.prefs.mode != Mode::Skip && self.prefs.apps_enabled && self.prefs.apps.iter().any(|app| app.skip)
    }

    pub fn skips(&self, sensitive: bool, executable: Option<&str>) -> bool {
        sensitive && self.prefs.enabled && (self.prefs.mode == Mode::Skip
            || (self.prefs.apps_enabled && executable.is_some_and(|name| self.prefs.app_filtered(name))))
    }

    pub fn hides(&self, sensitive: bool) -> bool {
        sensitive && self.prefs.enabled && self.prefs.mode != Mode::Show
    }
}

static POLICY: LazyLock<RwLock<Arc<Policy>>> = LazyLock::new(|| RwLock::new(Arc::new(Policy {
    prefs: Preferences::default(), patterns: Vec::new(),
})));

static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn epoch() -> u64 {
    EPOCH.load(std::sync::atomic::Ordering::Acquire)
}

pub fn configure(prefs: &Preferences) -> bool {
    let mut policy = POLICY.write().unwrap();
    if policy.prefs == *prefs {
        return false;
    }
    *policy = Arc::new(Policy {
        prefs: prefs.clone(),
        patterns: prefs.active_patterns().filter_map(compile).collect(),
    });
    EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
    true
}

pub fn policy() -> Arc<Policy> {
    POLICY.read().unwrap().clone()
}

pub fn hides(sensitive: bool) -> bool {
    policy().hides(sensitive)
}

/// 根据当前规则遮盖直接从全文取得的显示数据。
pub fn display(text: &str) -> Cow<'_, str> {
    let policy = policy();
    if policy.hides(true) && policy.matches(text) { Cow::Owned(mask(text)) } else { Cow::Borrowed(text) }
}

pub fn mask(text: &str) -> String {
    let mut output = String::new();
    for line in text.split_inclusive('\n') {
        let (line, ending) = if let Some(line) = line.strip_suffix("\r\n") {
            (line, "\r\n")
        } else if let Some(line) = line.strip_suffix('\n') {
            (line, "\n")
        } else { (line, "") };
        let length = line.chars().count();
        if length <= 8 {
            output.extend(std::iter::repeat_n('*', length));
        } else {
            let head = line.char_indices().nth(4).unwrap().0;
            let tail = line.char_indices().nth_back(3).unwrap().0;
            output.push_str(&line[..head]);
            output.push_str("********");
            output.push_str(&line[tail..]);
        }
        output.push_str(ending);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_synthetic_credentials_and_keeps_ordinary_text() {
        for text in [
            format!("ghp_{}", "a".repeat(36)),
            format!("sk-proj-{}", "a".repeat(32)),
            format!("xoxb-{}", "a".repeat(20)),
            format!("AKIA{}", "A".repeat(16)),
            format!("{{\"API_KEY\":\"{}\"}}", "a".repeat(24)),
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.fakesignature".into(),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nsynthetic fixture".into(),
        ] {
            assert!(BUILTIN.is_match(&text));
        }
        for text in ["普通中文", "验证码 123456", "https://example.com/path", "api_key=short"] {
            assert!(!BUILTIN.is_match(text));
        }
        assert_eq!(mask("甲乙丙丁中间戊己庚辛\r\nshort\n\n"), "甲乙丙丁********戊己庚辛\r\n*****\n\n");
    }

    #[test]
    fn legacy_privacy_settings_keep_rules_and_new_flags_are_independent() {
        let mut prefs: Preferences = serde_json::from_str(
            r#"{"mode":"show","apps":[{"executable":"Code.exe","skip":true}],"patterns":["order-[0-9]{4}"]}"#,
        ).unwrap();
        assert!(prefs.apps_enabled);
        assert!(!prefs.phone_enabled && !prefs.identity_enabled);
        let policy = |prefs: &Preferences| Policy {
            prefs: prefs.clone(), patterns: prefs.active_patterns().filter_map(compile).collect(),
        };
        let old = policy(&prefs);
        assert!(old.skips(true, Some("code")));
        assert!(old.matches("order-2222"));
        assert!(!old.matches("13900000000"));
        prefs.apps_enabled = false;
        prefs.phone_enabled = true;
        prefs.disabled_patterns.push("order-[0-9]{4}".into());
        let updated = policy(&prefs);
        assert!(!updated.skips(true, Some("code")));
        assert!(!updated.matches("order-2222"));
        assert!(updated.matches("号码13900000000"));
        assert!(!updated.matches("11000019990222000X"));
        prefs.identity_enabled = true;
        assert!(policy(&prefs).matches("证件11000019990222000X"));
        assert!(!policy(&prefs).matches("证件11000019991322000X"));
        assert!(!policy(&prefs).matches("123456"));
    }

    #[test]
    fn source_override_and_custom_rules_follow_the_master_switch() {
        let mut prefs = Preferences {
            mode: Mode::Show,
            apps: vec![AppRule { executable: "Code.exe".into(), skip: true, path: None }],
            ..Preferences::default()
        };
        let rules = vec![compile(r"\b155[0-9]{8}\b").unwrap()];
        let active = Policy { prefs: prefs.clone(), patterns: rules.clone() };
        assert!(active.matches("15500000000"));
        assert!(active.skips(true, Some("code")));
        assert!(!active.skips(true, Some("notepad")));
        assert!(!active.hides(true));
        prefs.enabled = false;
        assert!(!Policy { prefs, patterns: rules }.skips(true, Some("code")));
        assert!(!valid_pattern("("));
        assert!(!valid_pattern(".*"));
    }
}
