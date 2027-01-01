//! 卡片插入、去重替换和删除。

use clip_core::model::{ClipItem, Kind, content_hash, preview};
use rusqlite::Result;

use super::PREVIEW_CHARS;
use crate::db::{Db, now_ms};

impl Db {
    /// 插入一条卡片（id 由调用方给，uid 空着就补一个），顺带写文件路径与备注。
    ///
    /// `full_text` 是**全文**：库里存全文，`item.text` 写回摘要（内存只留摘要）。
    /// 这样「页面显示 20 字 / 复制拿全文」不用两份数据。
    pub fn insert_item(&mut self, item: &mut ClipItem, full_text: &str) -> Result<()> {
        self.conn.execute_batch("SAVEPOINT insert_item")?;
        let result = self
            .insert_item_rows(item, full_text)
            .and_then(|()| self.conn.execute_batch("RELEASE insert_item"));
        if result.is_err() {
            let _ = self
                .conn
                .execute_batch("ROLLBACK TO insert_item; RELEASE insert_item");
        }
        result
    }

    /// 复用外层建卡事务，禁止在事务之外单独写入多张表。
    pub fn insert_received_file(&self, tx: &rusqlite::Transaction<'_>, item: &mut ClipItem, text: &str) -> Result<()> {
        if !std::ptr::eq(&self.conn, &**tx) || item.kind != Kind::File || item.files.is_empty() {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.insert_item_rows(item, text)
    }

    /// 手动媒体收到的图片：与文件卡同样必须待在调用方的事务里。
    pub fn insert_received_image(&self, tx: &rusqlite::Transaction<'_>, item: &mut ClipItem, text: &str) -> Result<()> {
        if !std::ptr::eq(&self.conn, &**tx) || item.kind != Kind::Image || item.image_uid.is_empty() {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.insert_item_rows(item, text)
    }

    fn insert_item_rows(&self, item: &mut ClipItem, full_text: &str) -> Result<()> {
        if item.uid.is_empty() {
            item.uid = crate::db::new_uid();
        }
        let now = now_ms();
        // 指纹按全文算（摘要会变短，用它算会让长文本互撞）。
        let hash = content_hash(item.kind, full_text) as i64;
        item.content_hash = hash as u64;
        item.code_language = clip_core::code::detect_language(item.kind, full_text);
        item.json = clip_core::model::recognize_json(item.kind, full_text).is_some();
        // 内存里只留摘要：库里存全文，界面与列表都用摘要。
        item.text = preview(full_text, PREVIEW_CHARS);
        self.conn.execute(
            "INSERT INTO item(id, uid, kind, text, preview, text_len, content_hash, ts, pinned,
                              paste_count, last_pasted_at, source_app_id, category_id,
                              file_count, updated_at, rev)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 1)",
            rusqlite::params![
                item.id as i64,
                item.uid,
                item.kind.code(),
                full_text,
                preview(full_text, PREVIEW_CHARS),
                full_text.chars().count() as i64,
                hash,
                item.ts,
                if item.pinned { 1 } else { 0 },
                item.paste_count as i64,
                item.last_pasted_at,
                // 0 表示没有来源（含关掉显示开关），存 NULL 不存 0。
                if item.source_app_id > 0 {
                    Some(item.source_app_id)
                } else {
                    None
                },
                item.category_id,
                item.files.len() as i64,
                now,
            ],
        )?;
        if let Some(at) = item.topped_at {
            self.conn.execute(
                "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![item.uid, at, now],
            )?;
        }
        // 图片卡：资源引用进 1:1 侧表（主表不再为图片留空列）。非图片卡顺手清掉残留行。
        if item.image_uid.is_empty() {
            self.conn
                .execute("DELETE FROM item_image WHERE item_uid = ?1", [&item.uid])?;
        } else {
            self.conn.execute(
                "INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at, rev)
                 VALUES(?1, ?2, ?3, ?4, 1)
                 ON CONFLICT(item_uid) DO UPDATE SET
                     image_uid = excluded.image_uid,
                     thumb_uid = excluded.thumb_uid,
                     updated_at = excluded.updated_at,
                     rev = item_image.rev + 1,
                     deleted_at = NULL",
                rusqlite::params![
                    item.uid,
                    item.image_uid,
                    empty_as_null(&item.thumb_uid),
                    now,
                ],
            )?;
        }

        for (pos, path) in item.files.iter().enumerate() {
            let text = path.to_string_lossy().to_string();
            // 插入时看一眼是不是目录：渲染时就不用每帧 stat 了。
            let is_dir = path.is_dir();
            self.conn.execute(
                "INSERT OR REPLACE INTO item_file(item_uid, pos, path, path_key, is_dir, exists_flag)
                 VALUES(?1, ?2, ?3, ?4, ?5, 1)",
                rusqlite::params![item.uid, pos as i64, text, text.to_lowercase(), is_dir as i64],
            )?;
        }

        if let Some(note) = item.note.as_deref().filter(|text| !text.trim().is_empty()) {
            self.conn.execute(
                "INSERT OR REPLACE INTO item_note(item_uid, body, updated_at, rev) VALUES(?1, ?2, ?3, 1)",
                rusqlite::params![item.uid, note, now],
            )?;
        }

        // 原图与缩略图都按卡片算一次引用；图标挂在 source_app 上（每个应用一次），这里不碰。
        for asset_uid in [&item.image_uid, &item.thumb_uid] {
            if !asset_uid.is_empty() {
                self.bump_asset(asset_uid, 1);
            }
        }
        Ok(())
    }

    /// 去重换行：旧卡与置顶关系在新卡写入成功前不能丢。
    pub fn replace_duplicate(&mut self, old: u64, item: &mut ClipItem, full: &str) -> Result<()> {
        self.conn.execute_batch("SAVEPOINT duplicate_item")?;
        let result = (|| {
            let inherited = match self.code_body(old)? {
                Some((uid, body)) if item.kind == Kind::Text && body == full => {
                    self.code_choice_for(&uid, full)?
                }
                _ => None,
            };
            self.delete_rows(&[old])?;
            self.insert_item(item, full)?;
            if let Some(choice) = inherited {
                self.record_code_choice(item.uid.clone(), full, choice)?;
                item.code_language = self.code_language(item.id)?;
            }
            self.conn.execute_batch("RELEASE duplicate_item")
        })();
        if result.is_err() {
            let _ = self
                .conn
                .execute_batch("ROLLBACK TO duplicate_item; RELEASE duplicate_item");
        }
        result
    }

    /// 按 id 删除卡片与侧表，资源引用一起提交。
    pub fn delete_ids(&mut self, ids: &[u64]) {
        if let Err(err) = self.conn.execute_batch("SAVEPOINT delete_items") {
            eprintln!("删卡失败：{err}");
            return;
        }
        if let Err(err) = self
            .delete_rows(ids)
            .and_then(|()| self.conn.execute_batch("RELEASE delete_items"))
        {
            let _ = self
                .conn
                .execute_batch("ROLLBACK TO delete_items; RELEASE delete_items");
            eprintln!("删卡失败：{err}");
        }
    }

    /// 删除前重新核对当前引用，与「整理」共用失效判定与删卡事务。
    pub fn delete_invalid_card(&mut self, id: u64) -> Result<bool> {
        let Some(item) = self.load_items().into_iter().find(|item| item.id == id) else {
            return Ok(false);
        };
        if item.pending_files != 0 || !crate::item_file_invalid(&item) {
            return Ok(false);
        }
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::delete_rows_in(&tx, &[id])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn file_cards(&self) -> Result<Vec<(u64, String)>> {
        Self::file_cards_in(&self.conn)
    }

    fn file_cards_in(conn: &rusqlite::Connection) -> Result<Vec<(u64, String)>> {
        conn.prepare("SELECT id, uid FROM item WHERE kind = 4 ORDER BY id")?
            .query_map([], |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)))?
            .collect()
    }

    pub fn delete_file_cards(&mut self, expected: &[(u64, String)]) -> Result<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let cards = Self::file_cards_in(&tx)?;
        if cards != expected {
            return Ok(false);
        }
        let ids = cards.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        Self::delete_rows_in(&tx, &ids)?;
        tx.commit()?;
        Ok(true)
    }

    pub(super) fn delete_rows(&mut self, ids: &[u64]) -> Result<()> {
        Self::delete_rows_in(&self.conn, ids)
    }

    pub(super) fn delete_rows_in(conn: &rusqlite::Connection, ids: &[u64]) -> Result<()> {
        use rusqlite::OptionalExtension;
        for id in ids {
            // 先拿到资源 uid 与卡片 uid，删完再减引用。
            let row: Option<(String, Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT i.uid, im.image_uid, im.thumb_uid FROM item i
                     LEFT JOIN item_image im ON im.item_uid = i.uid
                     WHERE i.id = ?1",
                    [*id as i64],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((uid, image_uid, thumb_uid)) = row else {
                continue;
            };
            // 图标挂在 source_app 上，不随卡片删除；原图与缩略图各退一次引用。
            for asset_uid in [image_uid, thumb_uid].into_iter().flatten() {
                conn.execute("UPDATE asset SET ref_count = MAX(0, ref_count - 1), updated_at = ?1 WHERE uid = ?2", rusqlite::params![now_ms(), asset_uid])?;
            }
            conn.execute("DELETE FROM item_file WHERE item_uid = ?1", [&uid])?;
            conn.execute("DELETE FROM item_note WHERE item_uid = ?1", [&uid])?;
            conn.execute("DELETE FROM item_image WHERE item_uid = ?1", [&uid])?;
            conn.execute("DELETE FROM item_top WHERE item_uid = ?1", [&uid])?;
            conn.execute("DELETE FROM meta WHERE key = 'local_trash:' || ?1", [&uid])?;
            conn.execute("DELETE FROM item WHERE id = ?1", [*id as i64])?;
        }
        Ok(())
    }

    /// 改写正文（双击编辑 / 编辑内容卡保存），摘要与去重指纹一起更新。
    pub fn update_text(&mut self, id: u64, text: &str) -> Result<usize> {
        self.update_text_checked(id,text,None)
    }

    pub fn update_text_checked(&mut self,id:u64,text:&str,original:Option<&str>)->Result<usize>{
        self.conn.execute(
            "UPDATE item SET text = ?1, preview = ?2, text_len = ?3, content_hash = ?4,
                             rev = rev + 1, updated_at = ?5
             WHERE id = ?6 AND deleted_at IS NULL AND text IS NOT ?1 AND (?7 IS NULL OR (text=?7 AND kind IN (0,1,2)))",
            rusqlite::params![
                text,
                preview(text, PREVIEW_CHARS),
                text.chars().count() as i64,
                content_hash_for_id(self, id, text) as i64,
                now_ms(),
                id as i64, original,
            ],
        )
    }

    /// 整体替换（整理合并 / 撤销 / 旧数据导入）：清空后按给定顺序重插。
    pub fn replace_all(&mut self, items: &[ClipItem]) {
        if self.conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return;
        }
        // 内存里的 `text` 只有摘要：清表前先把每条的全文字读回来，
        // 否则「整理 / 撤销」这类整体替换会把长文本截成 160 字（数据损坏）。
        let full_texts: Vec<String> = items
            .iter()
            .map(|item| {
                if item.id == 0 {
                    item.text.clone()
                } else {
                    self.text_of(item.id).unwrap_or_else(|| item.text.clone())
                }
            })
            .collect();
        let result = (|| -> Result<()> {
            self.conn.execute_batch(
                "DELETE FROM item_file; DELETE FROM item_note; DELETE FROM item_image; DELETE FROM item_top; DELETE FROM item;
                 UPDATE asset SET ref_count = 0;",
            )?;
            for (item, full_text) in items.iter().zip(full_texts.iter()) {
                let mut copy = item.clone();
                // 整体替换要保留原 id 与 uid（撤销 / 迁移都不能换身份）。
                if copy.id == 0 {
                    copy.id = now_ms() as u64;
                }
                self.insert_item(&mut copy, full_text)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                let _ = self.conn.execute_batch("COMMIT");
            }
            Err(err) => {
                eprintln!("整体替换卡片失败，已回滚：{err}");
                let _ = self.conn.execute_batch("ROLLBACK");
            }
        }
    }

    /// 给一张卡片挂上缩略图 uid，并给缩略图加一次引用。
    pub fn attach_thumb(&mut self, id: u64, thumb_uid: &str) {
        let _ = self.conn.execute(
            "UPDATE item_image SET thumb_uid = ?1, rev = rev + 1, updated_at = ?2
             WHERE item_uid = (SELECT uid FROM item WHERE id = ?3)",
            rusqlite::params![thumb_uid, now_ms(), id as i64],
        );
        self.bump_asset(thumb_uid, 1);
    }

    /// 粘贴次数 +1 并记下时间（复制回剪贴板时调用）。
    pub fn bump_paste(&mut self, id: u64, promote: bool, now: i64) -> Result<usize> {
        self.conn.execute(
            "UPDATE item SET paste_count = CASE WHEN paste_count < 9223372036854775807 THEN paste_count + 1 ELSE paste_count END, last_pasted_at = ?1,
                             ts = CASE WHEN ?3 THEN MAX(?1, (SELECT COALESCE(MAX(ts), 0) + 1 FROM item)) ELSE ts END
             WHERE id = ?2 AND deleted_at IS NULL",
            rusqlite::params![now, id as i64, promote],
        )
    }
}

/// 空串存成 NULL：`thumb_uid` 这类可空引用不该出现「空串等于 NULL」的二义性。
fn empty_as_null(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

/// 改正文时要按「这条卡片自己的类型」重算指纹，所以先查一次类型。
fn content_hash_for_id(db: &Db, id: u64, text: &str) -> u64 {
    let kind: i64 = db
        .conn
        .query_row("SELECT kind FROM item WHERE id = ?1", [id as i64], |row| {
            row.get(0)
        })
        .unwrap_or(0);
    content_hash(Kind::from_code(kind), text)
}
