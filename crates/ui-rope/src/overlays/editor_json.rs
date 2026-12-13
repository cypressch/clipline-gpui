//! JSON 编辑校验、字符列转换和保存门槛。
use gpui_kit::{SharedString, Task};
use serde_json::Value;
use ui_kit::i18n::{Lang, t};

pub(super) struct Draft {
    pub checked: SharedString,
    pub result: Result<Value, serde_json::Error>,
    pub pending: Option<Task<()>>,
}

impl Draft {
    pub fn new(text: SharedString) -> Self {
        let result = serde_json::from_str(&text);
        Self { checked: text, result, pending: None }
    }

    pub fn status(&self, text: &str, lang: Lang) -> (String, u32) {
        if self.pending.is_some() || self.checked.as_ref() != text {
            return (t(lang, "preview.json_checking").into(), 0x6F666B);
        }
        match &self.result {
            Ok(_) => (t(lang, "preview.json_valid").replace("{n}", &(text.bytes().filter(|&b| b == b'\n').count() + 1).to_string()), 0x2F6E4F),
            Err(error) => (error_label(text, error, lang), 0xC0352B),
        }
    }
}

fn character_column(text: &str, line: usize, byte_column: usize) -> usize {
    let row = text.split('\n').nth(line.saturating_sub(1)).unwrap_or_default();
    // serde_json 的列为 1 基字节位置；同一标量内的任一字节都指向该字符。
    let prefix = byte_column.saturating_sub(1);
    1 + row.char_indices().take_while(|&(offset, ch)| offset + ch.len_utf8() <= prefix).count()
}

fn error_label(text: &str, error: &serde_json::Error, lang: Lang) -> String {
    let detail = error.to_string();
    let reason = detail.split_once(" at line ").map_or(detail.as_str(), |(reason, _)| reason);
    let key = match reason {
        "expected `,` or `]`" | "expected `,` or `}`" => "preview.json_missing_comma",
        "expected `:`" => "preview.json_missing_colon",
        "trailing comma" => "preview.json_trailing_comma",
        "trailing characters" => "preview.json_trailing_characters",
        "key must be a string" => "preview.json_key_string",
        _ if error.is_eof() => "preview.json_eof",
        _ => "preview.json_syntax",
    };
    let line = error.line().max(1);
    let col = character_column(text, line, error.column());
    t(lang, "preview.json_error")
        .replace("{line}", &line.to_string())
        .replace("{column}", &col.to_string())
        .replace("{reason}", t(lang, key))
}

pub(super) fn can_save(text: &str, original: &str, json: Option<&Draft>, limit: usize) -> bool {
    text != original && text.chars().count() <= limit && json.is_none_or(|draft| {
        draft.pending.is_none() && draft.checked.as_ref() == text && draft.result.is_ok()
    })
}

/// 所有保存入口共享这个门槛，拒绝时不会触发写入回调。
pub(super) fn save_checked<T>(text: &str, original: &str, json: Option<&Draft>, limit: usize, write: impl FnOnce(&str) -> T) -> Option<T> {
    can_save(text, original, json, limit).then(|| write(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::{ClipItem, Kind};
    use clip_store::db::Db;

    #[test]
    fn json_error_column_counts_unicode_scalars() {
        let text = "{\n  \"值😀\": 1\n  \"键😀\": 2\n}";
        let draft = Draft::new(text.into());
        let error = draft.result.as_ref().unwrap_err();
        assert_eq!(error_label(text, error, Lang::Zh), "第 3 行第 3 列：缺少逗号");
        let text = r#"{"😀":1 "汉":2}"#;
        let error = serde_json::from_str::<Value>(text).unwrap_err();
        assert_eq!((error.line(), error.column()), (1, 11));
        assert_eq!(character_column(text, error.line(), error.column()), 8);
        assert_eq!(character_column("😀x", 1, 2), 1);
    }

    #[test]
    fn json_save_rejects_invalid_and_stale_drafts_without_writing_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Db::open_at(&dir.path().join("clipline.sqlite3")).unwrap();
        let original = "[1,2]";
        let invalid = "[1 2]";
        let mut card = ClipItem::fresh(1, Kind::Text, original.into(), None, Vec::new(), 1, None, None);
        db.insert_item(&mut card, original).unwrap();
        let before = db.count_items();
        let good = Draft::new(original.into());
        let bad = Draft::new(invalid.into());
        let mut writes = 0;
        for draft in [&good, &bad] {
            assert!(save_checked(invalid, original, Some(draft), 20_000, |text| {
                writes += 1;
                db.update_text(1, text).unwrap()
            }).is_none());
        }
        assert_eq!(writes, 0);
        assert_eq!(db.count_items(), before);
        assert_eq!(db.text_of(1).as_deref(), Some(original));
        assert_eq!(save_checked(invalid, original, None, 20_000, |text| db.update_text(1, text).unwrap()), Some(1));
        assert_eq!(db.text_of(1).as_deref(), Some(invalid));
        assert!(!can_save(&"😀".repeat(20_001), original, None, 20_000));
    }
}
