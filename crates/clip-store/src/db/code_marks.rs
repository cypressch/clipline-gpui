//! 代码标记与正文分开存放；未匹配正文的标记不会影响卡片。
use rusqlite::{OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Db;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeMark {
    pub uid: String,
    pub digest: String,
    pub clock: i64,
    pub author: String,
    pub choice: CodeChoice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeChoice {
    Text,
    Code(Option<String>),
}

fn token(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl CodeChoice {
    fn valid(&self) -> bool {
        match self {
            Self::Code(Some(lang)) => token(lang, 48),
            _ => true,
        }
    }

    fn language(&self) -> Option<&str> {
        match self {
            Self::Text => None,
            Self::Code(lang) => Some(lang.as_deref().unwrap_or("")),
        }
    }
}

impl CodeMark {
    pub fn valid(&self) -> bool {
        token(&self.uid, 96) && token(&self.author, 96) && self.digest.len() == 64
            && self.digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && (1..i64::MAX - 1).contains(&self.clock) && self.choice.valid()
    }
}

pub(super) const LANGUAGE_SQL: &str = "CASE WHEN i.kind=0 THEN COALESCE((
 SELECT COALESCE(language, '!') FROM item_code_mark m
 WHERE (m.uid=i.uid OR m.uid IN (SELECT remote_uid FROM sync_card_alias WHERE local_uid=i.uid))
 AND m.digest=code_digest(i.text) ORDER BY m.clock DESC,m.author DESC,m.uid DESC LIMIT 1
 ), CASE WHEN length(CAST(i.text AS BLOB)) <= 16384 THEN code_detect(i.text) END) END";

pub(super) fn install(conn: &rusqlite::Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags as Flags;
    conn.create_scalar_function("code_digest", 1, Flags::SQLITE_UTF8 | Flags::SQLITE_DETERMINISTIC,
        |ctx| Ok(digest(ctx.get_raw(0).as_str()?)))?;
    conn.create_scalar_function("code_detect", 1, Flags::SQLITE_UTF8 | Flags::SQLITE_DETERMINISTIC,
        |ctx| Ok(clip_core::code::detect_language(clip_core::model::Kind::Text, ctx.get_raw(0).as_str()?)))
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn choice(language: Option<String>) -> CodeChoice {
    match language {
        None => CodeChoice::Text,
        Some(lang) if lang.is_empty() => CodeChoice::Code(None),
        Some(lang) => CodeChoice::Code(Some(lang)),
    }
}

impl Db {
    pub fn code_language(&self, id: u64) -> Result<Option<String>> {
        let sql = format!("SELECT {LANGUAGE_SQL} FROM item i WHERE id=?1 AND deleted_at IS NULL");
        Ok(self.conn.query_row(&sql, [id as i64], |r| r.get::<_, Option<String>>(0))?
            .filter(|lang| lang != "!"))
    }

    pub fn code_choice(&self, id: u64) -> Result<Option<CodeChoice>> {
        let Some((uid, text)) = self.code_body(id)? else { return Ok(None) };
        self.code_choice_for(&uid, &text)
    }

    pub(super) fn code_choice_for(&self, uid: &str, text: &str) -> Result<Option<CodeChoice>> {
        self.conn.query_row(
            "SELECT language FROM item_code_mark WHERE digest=?2 AND
               (uid=?1 OR uid IN (SELECT remote_uid FROM sync_card_alias WHERE local_uid=?1))
             ORDER BY clock DESC, author DESC, uid DESC LIMIT 1",
            params![uid, digest(text)],
            |row| Ok(choice(row.get(0)?)),
        ).optional()
    }

    pub(super) fn code_body(&self, id: u64) -> Result<Option<(String, String)>> {
        self.conn.query_row(
            "SELECT uid, text FROM item WHERE id=?1 AND kind=0 AND deleted_at IS NULL", [id as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()
    }

    pub fn set_code_choice(&mut self, id: u64, expected: &str, selection: CodeChoice) -> Result<bool> {
        let Some((uid, text)) = self.code_body(id)? else { return Ok(false) };
        if text != expected { return Ok(false); }
        if matches!(selection, CodeChoice::Code(_)) && text.trim_start().starts_with(['{', '['])
            && matches!(serde_json::from_str::<serde_json::Value>(&text), Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_)))
        {
            return Ok(false);
        }
        self.record_code_choice(uid, &text, selection)?;
        Ok(true)
    }

    pub(super) fn record_code_choice(&mut self, uid: String, text: &str, choice: CodeChoice) -> Result<()> {
        // 去重替换已经持有外层保存点。
        let save = self.conn.savepoint_with_name("write_code_mark")?;
        let author = save.query_row("SELECT value FROM meta WHERE key='device_id'", [], |r| r.get(0))?;
        let clock = save.query_row("SELECT COALESCE(MAX(clock),0)+1 FROM item_code_mark", [], |r| r.get(0))?;
        let mark = CodeMark { uid, digest: digest(text), clock, author, choice };
        merge(&save, &mark)?;
        save.execute("INSERT INTO code_mark_outbox(uid,digest,clock,author,language) VALUES(?1,?2,?3,?4,?5)",
            params![mark.uid, mark.digest, mark.clock, mark.author, mark.choice.language()])?;
        save.commit()
    }

    pub fn code_mark_after(&self, after: i64) -> Result<Option<(i64, CodeMark)>> {
        self.conn.query_row(
            "SELECT seq,uid,digest,clock,author,language FROM code_mark_outbox WHERE seq>?1 ORDER BY seq LIMIT 1",
            [after], |r| Ok((r.get(0)?, CodeMark { uid:r.get(1)?, digest:r.get(2)?, clock:r.get(3)?, author:r.get(4)?, choice:choice(r.get(5)?) })),
        ).optional()
    }

    pub fn code_mark_cursor(&self, stream: &str) -> Result<i64> {
        Ok(self.conn.query_row("SELECT seq FROM code_mark_cursor WHERE stream=?1", [stream], |r| r.get(0)).optional()?.unwrap_or(0))
    }

    pub fn receive_code_mark(&self, stream: &str, seq: i64, mark: &CodeMark) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let after = self.code_mark_cursor(stream)?;
        if after.checked_add(1) != Some(seq) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let changed = merge(&tx, mark)?;
        tx.execute("INSERT INTO code_mark_cursor(stream,seq) VALUES(?1,?2)
                    ON CONFLICT(stream) DO UPDATE SET seq=excluded.seq", params![stream, seq])?;
        tx.commit()?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::{ClipItem, Kind};

    fn insert(db: &mut Db, uid: &str, body: &str) {
        let mut item = ClipItem::fresh(1, Kind::Text, body.into(), None, vec![], 0, None, None);
        item.uid = uid.into();
        db.insert_item(&mut item, body).unwrap();
    }

    #[test]
    fn code_mark_converts_unrecognized_text_without_changing_body() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clipboard.sqlite");
        let mut db = Db::open_at(&path).unwrap();
        let body = "<entry>半截🧪\r\n";
        insert(&mut db, "local", body);
        assert_eq!(db.load_items_in(temp.path())[0].code_language, None);
        assert!(db.set_code_choice(1, body, CodeChoice::Code(Some("xml".into()))).unwrap());
        drop(db);

        let mut db = Db::open_at(&path).unwrap();
        assert_eq!(db.load_items_in(temp.path())[0].code_language.as_deref(), Some("xml"));
        assert_eq!(db.text_of(1).as_deref(), Some(body));
        assert!(db.set_code_choice(1, body, CodeChoice::Text).unwrap());
        assert_eq!(db.load_items_in(temp.path())[0].code_language, None);
        assert_eq!(db.text_of(1).as_deref(), Some(body));
    }

    #[test]
    fn code_mark_waits_for_matching_aliased_body_and_survives_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clipboard.sqlite");
        let mut db = Db::open_at(&path).unwrap();
        let body = "fn demo() {\r\n  println!(\"文本🧪\");\r\n}\r\n";
        let mark = CodeMark { uid: "remote".into(), digest: digest(body), clock: 9, author: "peer".into(), choice: CodeChoice::Code(None) };
        assert!(db.receive_code_mark("test", 2, &mark).is_err());
        assert_eq!(db.code_mark_cursor("test").unwrap(), 0);
        assert!(db.receive_code_mark("test", 1, &mark).unwrap());
        insert(&mut db, "local", "different");
        db.connection().execute("INSERT INTO sync_card_alias(remote_uid,local_uid) VALUES ('remote','local')", []).unwrap();
        assert_eq!(db.code_choice(1).unwrap(), None);
        db.update_text(1, body).unwrap();
        assert_eq!(db.code_language(1).unwrap().as_deref(), Some(""));
        assert!(db.set_code_choice(1, body, CodeChoice::Text).unwrap());
        assert!(!db.set_code_choice(1, "different", CodeChoice::Code(None)).unwrap());
        drop(db);
        let db = Db::open_at(&path).unwrap();
        assert_eq!(db.code_mark_cursor("test").unwrap(), 1);
        assert_eq!(db.code_choice(1).unwrap(), Some(CodeChoice::Text));
        assert_eq!(db.load_items_in(temp.path())[0].code_language, None);
        assert_eq!(db.text_of(1).as_deref(), Some(body));
    }

    #[test]
    fn code_mark_concurrent_updates_converge_in_either_order() {
        let body = "fn demo() {\n}\n";
        let left = CodeMark { uid: "card".into(), digest: digest(body), clock: 5, author: "a".into(), choice: CodeChoice::Code(Some("rust".into())) };
        let right = CodeMark { author: "b".into(), choice: CodeChoice::Text, ..left.clone() };
        for order in [[&left, &right], [&right, &left]] {
            let mut db = Db::open_at(std::path::Path::new(":memory:")).unwrap();
            insert(&mut db, "card", body);
            for (i, mark) in order.into_iter().enumerate() {
                db.receive_code_mark("test", (i + 1) as i64, mark).unwrap();
            }
            assert_eq!(db.code_choice(1).unwrap(), Some(CodeChoice::Text));
            let json = "{\"a\": [1,2]}";
            db.update_text(1, json).unwrap();
            assert!(!db.set_code_choice(1, json, CodeChoice::Code(None)).unwrap());
            assert_eq!(db.code_language(1).unwrap(), None);
        }
    }
}

fn merge(conn: &rusqlite::Connection, mark: &CodeMark) -> Result<bool> {
    if !mark.valid() { return Err(rusqlite::Error::InvalidQuery) }
    Ok(conn.execute(
        "INSERT INTO item_code_mark(uid,digest,clock,author,language) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(uid,digest) DO UPDATE SET clock=excluded.clock,author=excluded.author,language=excluded.language
         WHERE (excluded.clock,excluded.author) > (item_code_mark.clock,item_code_mark.author)",
        params![mark.uid, mark.digest, mark.clock, mark.author, mark.choice.language()],
    )? != 0)
}
