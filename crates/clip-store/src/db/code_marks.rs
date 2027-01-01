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

pub fn legacy(conn: &rusqlite::Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('item_code_mark') WHERE name='clock')",
        [], |row| row.get(0),
    )
}

fn order(conn: &rusqlite::Connection) -> Result<&'static str> {
    Ok(if legacy(conn)? { "clock DESC,author DESC,uid DESC" } else { "uid DESC" })
}

pub(super) fn language_sql(conn: &rusqlite::Connection) -> Result<String> {
    Ok(LANGUAGE_SQL.replace("sync_card_alias", super::sync_records::identity_table(conn)?)
        .replace("__mark_order__", order(conn)?))
}

const LANGUAGE_SQL: &str = "CASE WHEN i.kind=0 THEN COALESCE((
 SELECT COALESCE(language, '!') FROM item_code_mark m
 WHERE (m.uid=i.uid OR m.uid IN (SELECT remote_uid FROM sync_card_alias WHERE local_uid=i.uid))
 AND m.digest=code_digest(i.text) ORDER BY __mark_order__ LIMIT 1
 ), CASE WHEN length(CAST(i.text AS BLOB)) <= 16384 THEN code_detect(i.text) END) END";

pub(super) fn install(conn: &rusqlite::Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags as Flags;
    conn.create_scalar_function("code_digest", 1, Flags::SQLITE_UTF8 | Flags::SQLITE_DETERMINISTIC,
        |ctx| Ok(digest(ctx.get_raw(0).as_str()?)))?;
    conn.create_scalar_function("code_detect", 1, Flags::SQLITE_UTF8 | Flags::SQLITE_DETERMINISTIC,
        |ctx| Ok(clip_core::code::detect_language(clip_core::model::Kind::Text, ctx.get_raw(0).as_str()?)))
}

pub fn digest(text: &str) -> String {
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
        let language = language_sql(&self.conn)?;
        let sql = format!("SELECT {language} FROM item i WHERE id=?1 AND deleted_at IS NULL");
        Ok(self.conn.query_row(&sql, [id as i64], |r| r.get::<_, Option<String>>(0))?
            .filter(|lang| lang != "!"))
    }

    pub fn code_choice(&self, id: u64) -> Result<Option<CodeChoice>> {
        let Some((uid, text)) = self.code_body(id)? else { return Ok(None) };
        self.code_choice_for(&uid, &text)
    }

    pub(super) fn code_choice_for(&self, uid: &str, text: &str) -> Result<Option<CodeChoice>> {
        self.conn.query_row(
            &format!("SELECT language FROM item_code_mark WHERE digest=?2 AND
               (uid=?1 OR uid IN (SELECT remote_uid FROM {} WHERE local_uid=?1))
             ORDER BY {} LIMIT 1", super::sync_records::identity_table(&self.conn)?,
                if legacy(&self.conn)? { "clock DESC,author DESC,uid DESC" } else { "uid=?1 DESC,uid DESC" }),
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

    pub fn reset_code_choice(&mut self, id: u64, expected: &str) -> Result<bool> {
        let Some((uid, text)) = self.code_body(id)? else { return Ok(false) };
        if text != expected { return Ok(false); }
        if self.code_choice_for(&uid, &text)?.is_none() { return Ok(true); }

        let save = self.conn.savepoint_with_name("reset_code_mark")?;
        let digest = digest(&text);
        apply_field(&save, &uid, &digest, None)?;
        if super::sync_v2::log::active(&save)? {
            append_field(&save, &uid, &digest, None)?;
        } else if legacy(&save)? {
            save.execute(
                "INSERT OR REPLACE INTO meta(key,value,updated_at) VALUES(?1,?2,?3)",
                params![format!("code_mark_reset:{uid}:{digest}"),
                    serde_json::json!([uid, digest]).to_string(), super::now_ms()],
            )?;
        }
        save.commit()?;
        Ok(true)
    }

    pub(super) fn record_code_choice(&mut self, uid: String, text: &str, choice: CodeChoice) -> Result<()> {
        // 去重替换已经持有外层保存点。
        let save = self.conn.savepoint_with_name("write_code_mark")?;
        let active = super::sync_v2::log::active(&save)?;
        save.execute("DELETE FROM meta WHERE key=?1", [format!("code_mark_reset:{uid}:{}", digest(text))])?;
        if active || !legacy(&save)? {
            let digest = digest(text);
            apply_field(&save, &uid, &digest, Some(choice.clone()))?;
            if active { append_field(&save, &uid, &digest, Some(&choice))?; }
            return save.commit();
        }
        let author = save.query_row("SELECT value FROM meta WHERE key='device_id'", [], |r| r.get(0))?;
        let clock = save.query_row("SELECT COALESCE(MAX(clock),0)+1 FROM item_code_mark", [], |r| r.get(0))?;
        let mark = CodeMark { uid, digest: digest(text), clock, author, choice };
        merge(&save, &mark)?;
        save.execute("INSERT INTO code_mark_outbox(uid,digest,clock,author,language) VALUES(?1,?2,?3,?4,?5)",
            params![mark.uid, mark.digest, mark.clock, mark.author, mark.choice.language()])?;
        save.commit()
    }

    pub fn code_mark_after(&self, after: i64) -> Result<Option<(i64, CodeMark)>> {
        if !legacy(&self.conn)? { return Ok(None); }
        self.conn.query_row(
            "SELECT seq,uid,digest,clock,author,language FROM code_mark_outbox WHERE seq>?1 ORDER BY seq LIMIT 1",
            [after], |r| Ok((r.get(0)?, CodeMark { uid:r.get(1)?, digest:r.get(2)?, clock:r.get(3)?, author:r.get(4)?, choice:choice(r.get(5)?) })),
        ).optional()
    }

    pub fn code_mark_cursor(&self, stream: &str) -> Result<i64> {
        if !legacy(&self.conn)? { return Ok(0); }
        Ok(self.conn.query_row("SELECT seq FROM code_mark_cursor WHERE stream=?1", [stream], |r| r.get(0)).optional()?.unwrap_or(0))
    }

    pub fn receive_code_mark(&self, stream: &str, seq: i64, mark: &CodeMark) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let after = self.code_mark_cursor(stream)?;
        if after.checked_add(1) != Some(seq) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        if !mark.valid() { return Err(rusqlite::Error::InvalidQuery); }
        let aliases = super::sync_records::identity_table(&tx)?;
        let reset = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_field f USING(change_id)
                WHERE h.entity='item.code_mark' AND f.family='item.code_mark'
                  AND h.uid=coalesce((SELECT local_uid FROM {aliases} WHERE remote_uid=?1),?1)||':'||?2
                  AND f.payload ->> 'mode'='auto')
                OR EXISTS(SELECT 1 FROM meta WHERE key='code_mark_reset:'||
                    coalesce((SELECT local_uid FROM {aliases} WHERE remote_uid=?1),?1)||':'||?2)"),
            params![mark.uid, mark.digest], |row| row.get::<_, bool>(0),
        )?;
        let changed = if reset {
            // 保留旧来源的值，显式自动的字段版本继续生效。
            tx.execute(
                "INSERT OR IGNORE INTO meta(key,value,updated_at) VALUES(?1,?2,?3)",
                params![format!("code_mark_archived:{stream}:{seq}"),
                    serde_json::to_string(mark).map_err(|_| rusqlite::Error::InvalidQuery)?, super::now_ms()],
            )?;
            false
        } else {
            merge(&tx, mark)?
        };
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
    fn code_mark_upgrade_preserves_old_cursor_until_verified_and_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let mut db = Db::open_legacy_fixture(&path, None).unwrap();
        insert(&mut db, "card", "text");
        db.set_code_choice(1, "text", CodeChoice::Code(Some("rust".into()))).unwrap();
        let mark = CodeMark {
            uid: "card".into(), digest: digest("older"), clock: 2, author: "peer".into(),
            choice: CodeChoice::Text,
        };
        db.receive_code_mark("dav/root/peer", 1, &mark).unwrap();
        db.conn.execute_batch(
            "INSERT INTO sync_device(kind,device_uid,name,direction,created_at,updated_at)
                VALUES('webdav','root','WebDAV','both',1,1);
             INSERT INTO sync_device(kind,device_uid,name,direction,enabled,created_at,updated_at)
                VALUES('lan','peer','Laptop','both',1,1,1);
             INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
                VALUES(1,'test','active','seed',zeroblob(32));",
        ).unwrap();
        drop(db);
        let db = Db::open_at(&path).unwrap();
        assert!(legacy(&db.conn).unwrap());
        assert_eq!(db.code_mark_cursor("dav/root/peer").unwrap(), 1);
        assert!(db.code_mark_after(0).unwrap().is_some());
        mark_verified(&db.conn, "webdav", "root").unwrap();
        drop(db);
        let db = Db::open_at(&path).unwrap();
        assert!(legacy(&db.conn).unwrap());
        assert!(!ready_to_retire(&db.conn).unwrap());
        assert_eq!(db.code_mark_cursor("dav/root/peer").unwrap(), 1);
        mark_verified(&db.conn, "lan", "peer").unwrap();
        assert!(ready_to_retire(&db.conn).unwrap());
        db.conn.execute_batch("CREATE TABLE item_code_mark_next(occupied)").unwrap();
        let previous = super::super::sync_v2::log::latest_seq(&db.conn).unwrap();
        assert!(retire(&db.conn).is_err());
        assert!(legacy(&db.conn).unwrap());
        assert_eq!(super::super::sync_v2::log::latest_seq(&db.conn).unwrap(), previous);
        db.conn.execute_batch("DROP TABLE item_code_mark_next").unwrap();
        drop(db);

        for _ in 0..2 {
            let db = Db::open_at(&path).unwrap();
            assert!(!legacy(&db.conn).unwrap());
            assert_eq!(db.code_language(1).unwrap().as_deref(), Some("rust"));
            assert_eq!(db.conn.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name IN ('code_mark_cursor','code_mark_outbox')",
                [], |row| row.get::<_, i64>(0),
            ).unwrap(), 0);
            assert_eq!(db.conn.query_row(
                "SELECT count(*) FROM sync_field WHERE family='item.code_mark'",
                [], |row| row.get::<_, i64>(0),
            ).unwrap(), 2);
            assert_eq!(db.conn.query_row(
                "SELECT count(*) FROM pragma_table_info('item_code_mark')",
                [], |row| row.get::<_, i64>(0),
            ).unwrap(), 3);
            assert_eq!(db.code_choice_for("card", "older").unwrap(), Some(CodeChoice::Text));
        }
        assert!(std::fs::read_dir(dir.path()).unwrap().filter_map(|entry| entry.ok())
            .any(|entry| entry.file_name().to_string_lossy().contains(".bak-")));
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
        let mut db = Db::open_legacy_fixture(&path, None).unwrap();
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
            let mut db = Db::open_legacy_fixture(std::path::Path::new(":memory:"), None).unwrap();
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

pub fn bootstrap(conn: &rusqlite::Connection) -> Result<()> {
    let mut resets = conn.prepare(
        "SELECT key,value ->> 0,value ->> 1 FROM meta WHERE key GLOB 'code_mark_reset:*'"
    )?;
    let pending = resets.query_map([], |row| Ok((
        row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
    )))?.collect::<Result<Vec<_>>>()?;
    for (key, uid, digest) in pending {
        append_field(conn, &uid, &digest, None)?;
        conn.execute("DELETE FROM meta WHERE key=?1", [key])?;
    }
    let aliases = super::sync_records::identity_table(conn)?;
    let order = if legacy(conn)? { "m.clock DESC,m.author DESC,m.uid DESC" } else { "m.uid=coalesce(a.local_uid,m.uid) DESC,m.uid DESC" };
    let mut statement = conn.prepare(&format!(
        "WITH chosen AS (
           SELECT coalesce(a.local_uid,m.uid) uid,m.digest,m.language,
                  row_number() OVER (PARTITION BY coalesce(a.local_uid,m.uid),m.digest ORDER BY {order}) rank
           FROM item_code_mark m LEFT JOIN {aliases} a ON a.remote_uid=m.uid
         ) SELECT uid,digest,language FROM chosen m
         WHERE rank=1 AND NOT EXISTS(SELECT 1 FROM sync_entity_head h
             JOIN sync_field f USING(change_id)
             WHERE h.entity='item.code_mark' AND h.uid=m.uid||':'||m.digest
               AND f.family='item.code_mark'
               AND (f.payload ->> 'mode'='auto' OR
                    (f.payload ->> 'mode'=CASE WHEN m.language IS NULL THEN 'text' ELSE 'code' END
                     AND coalesce(f.payload ->> 'language','')=coalesce(m.language,''))))"
    ))?;
    let rows = statement.query_map([], |row| Ok((
        row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?,
    )))?.collect::<Result<Vec<_>>>()?;
    for (uid, digest, language) in rows {
        append_field(conn, &uid, &digest, Some(&choice(language)))?;
    }
    Ok(())
}

pub fn mark_verified(conn: &rusqlite::Connection, kind: &str, target: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key,value,updated_at) VALUES('code_marks_verified:'||?1||':'||?2,'1',?3)
         ON CONFLICT(key) DO NOTHING",
        params![kind, target, super::now_ms()],
    )?;
    Ok(())
}

pub(super) fn ready_to_retire(conn: &rusqlite::Connection) -> Result<bool> {
    if !legacy(conn)? { return Ok(false); }
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sync_device d WHERE (d.kind='lan' OR d.path IS NULL)
                 AND NOT EXISTS(SELECT 1 FROM meta
                     WHERE key='code_marks_verified:'||d.kind||':'||d.device_uid))
         AND NOT EXISTS(SELECT 1 FROM code_mark_cursor c WHERE c.seq>0
                 AND NOT EXISTS(SELECT 1 FROM sync_device d WHERE
                    (d.kind='webdav' AND d.path IS NULL AND substr(c.stream,1,length('dav/'||d.device_uid||'/'))='dav/'||d.device_uid||'/')
                    OR (d.kind='lan' AND substr(c.stream,1,length('lan/'||d.device_uid||'/'))='lan/'||d.device_uid||'/')))",
        [], |row| row.get(0),
    )
}

pub(super) fn retire(conn: &rusqlite::Connection) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if !ready_to_retire(&tx)? { return Ok(()); }
    // 发件箱可能保有在历史版本中未进入本机投影的选择。
    tx.execute_batch(
        "INSERT INTO item_code_mark(uid,digest,clock,author,language)
         SELECT o.uid,o.digest,o.clock,o.author,o.language
         FROM code_mark_outbox o
         WHERE NOT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_field f USING(change_id)
             WHERE h.entity='item.code_mark' AND h.uid=o.uid||':'||o.digest
               AND f.family='item.code_mark' AND f.payload ->> 'mode'='auto')
           AND NOT EXISTS(SELECT 1 FROM meta WHERE key='code_mark_reset:'||o.uid||':'||o.digest)
         ON CONFLICT(uid,digest) DO UPDATE SET clock=excluded.clock,
            author=excluded.author,language=excluded.language
         WHERE (excluded.clock,excluded.author) > (item_code_mark.clock,item_code_mark.author);",
    )?;
    if super::sync_v2::log::active(&tx)? {
        bootstrap(&tx)?;
    }
    let aliases = super::sync_records::identity_table(&tx)?;
    tx.execute_batch(&format!(
        "CREATE TABLE item_code_mark_next(uid TEXT NOT NULL,digest TEXT NOT NULL,language TEXT,PRIMARY KEY(uid,digest));
         INSERT INTO item_code_mark_next(uid,digest,language)
           SELECT uid,digest,language FROM (
               SELECT coalesce(a.local_uid,m.uid) uid,m.digest,m.language,
                 row_number() OVER(PARTITION BY coalesce(a.local_uid,m.uid),m.digest
                                   ORDER BY m.clock DESC,m.author DESC,m.uid DESC) rank
               FROM item_code_mark m LEFT JOIN {aliases} a ON a.remote_uid=m.uid
           ) WHERE rank=1;
         DROP TABLE item_code_mark;
         ALTER TABLE item_code_mark_next RENAME TO item_code_mark;
         DROP TABLE code_mark_outbox;
         DROP TABLE code_mark_cursor;"
    ))?;
    tx.commit()
}

// 只有手动选择和显式重置才生成字段事件。
pub fn append_field(
    conn: &rusqlite::Connection,
    uid: &str,
    digest: &str,
    selection: Option<&CodeChoice>,
) -> Result<()> {
    let (mode, language) = match selection {
        None => ("auto", None),
        Some(CodeChoice::Text) => ("text", None),
        Some(CodeChoice::Code(language)) => ("code", language.as_deref()),
    };
    if selection.is_some_and(|choice| !choice.valid()) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let fields = serde_json::json!({"item.code_mark": {
        "digest": digest, "mode": mode, "language": language,
    }});
    conn.execute(
        "INSERT INTO sync_v2_emit(entity,uid,op,rev,fields) VALUES('item',?1,'put',1,?2)",
        params![uid, fields.to_string()],
    )?;
    Ok(())
}

pub fn apply_field(
    conn: &rusqlite::Connection,
    uid: &str,
    digest: &str,
    selection: Option<CodeChoice>,
) -> Result<()> {
    if super::sync_records::item_kind(conn, uid)?.is_some_and(|kind| kind != 0) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let aliases = super::sync_records::identity_table(conn)?;
    let canonical = conn.query_row(
        &format!("SELECT local_uid FROM {aliases} WHERE remote_uid=?1"),
        [uid], |row| row.get::<_, String>(0),
    ).optional()?;
    let uid = canonical.as_deref().unwrap_or(uid);
    if super::sync_records::item_kind(conn, uid)?.is_some_and(|kind| kind != 0) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let Some(choice) = selection else {
        conn.execute(
            &format!("DELETE FROM item_code_mark WHERE digest=?2 AND
                      (uid=?1 OR uid IN (SELECT remote_uid FROM {aliases} WHERE local_uid=?1))"),
            params![uid, digest],
        )?;
        return Ok(());
    };
    let sql = if legacy(conn)? {
        "INSERT INTO item_code_mark(uid,digest,clock,author,language)
         SELECT ?1,?2,COALESCE(MAX(clock),0)+1,'field',?3 FROM item_code_mark WHERE true
         ON CONFLICT(uid,digest) DO UPDATE SET clock=excluded.clock,
             author=excluded.author,language=excluded.language"
    } else {
        "INSERT INTO item_code_mark(uid,digest,language) VALUES(?1,?2,?3)
         ON CONFLICT(uid,digest) DO UPDATE SET language=excluded.language"
    };
    conn.execute(sql, params![uid, digest, choice.language()])?;
    Ok(())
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
