//! `item` / `item_file` / `item_note` 三张表的读写。
//!
//! 一次剪贴板事件只写一行（外加文件卡的多行路径），不做全库重写；
//! 去重靠 `(kind, content_hash)` 索引，保留期与上限都是「先查要删的 id，再按 id 删」，
//! 这样内存列表才能同步减掉被清掉的卡片。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::Result;

use super::{now_ms, Db};
use crate::storage::model::{content_hash, preview, ClipItem, Kind};

/// 列表摘要保留的字符数：卡片最多显示 24 字，留 160 足够覆盖预览标题。
const PREVIEW_CHARS: usize = 160;

impl Db {
    /// 插入一条卡片（id 由调用方给，uid 空着就补一个），顺带写文件路径与备注。
    ///
    /// `full_text` 是**全文**：库里存全文，`item.text` 写回摘要（内存只留摘要）。
    /// 这样「页面显示 20 字 / 复制拿全文」不用两份数据。
    pub fn insert_item(&mut self, item: &mut ClipItem, full_text: &str) -> Result<()> {
        if item.uid.is_empty() {
            item.uid = super::new_uid();
        }
        let now = now_ms();
        // 指纹按全文算（摘要会变短，用它算会让长文本互撞）。
        let hash = content_hash(item.kind, full_text) as i64;
        item.content_hash = hash as u64;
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
        // 图片卡：资源引用进 1:1 侧表（主表不再为图片留空列）。非图片卡顺手清掉残留行。
        if item.image_uid.is_empty() {
            let _ = self.conn.execute(
                "DELETE FROM item_image WHERE item_uid = ?1",
                [&item.uid],
            );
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

    /// 读出全部存活卡片（新的在前），并补上文件路径、备注与图片路径。
    pub fn load_items(&self) -> Vec<ClipItem> {
        self.load_items_in(&crate::storage::data_dir())
    }

    /// 装载「索引层」：**只取摘要，不取全文**。
    ///
    /// 1w 条实测：摘要列（≤160 字）约 1.6MB，全文列要 10MB 级。
    /// 新卡片插进来时由调用方把 `text` 换成摘要（`insert_item` 收全文单独入参），
    /// 需要全文（复制 / 预览 / 编辑）时走 `text_of`。
    pub fn load_items_in(&self, root: &Path) -> Vec<ClipItem> {
        let files_with_flags = self.files_with_flags_by_item();
        let notes = self.notes_by_item();
        let images = self.images_by_item();
        let assets = self.asset_paths();
        let apps = self.source_apps();

        let Ok(mut statement) = self.conn.prepare(
            "SELECT id, uid, kind, preview, ts, pinned, paste_count, last_pasted_at, source_app_id,
                    content_hash, category_id
             FROM item WHERE deleted_at IS NULL ORDER BY ts DESC, id DESC",
        ) else {
            return Vec::new();
        };
        let rows = statement.query_map([], |row| {
            let kind: i64 = row.get(2)?;
            let uid: String = row.get(1)?;
            let category_id: Option<i64> = row.get(10)?;
            Ok((
                row.get::<_, i64>(0)? as u64,
                uid.clone(),
                Kind::from_code(kind),
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)? != 0,
                row.get::<_, i64>(6)? as u64,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, i64>(9)? as u64,
                category_id,
                uid,
            ))
        });
        let Ok(rows) = rows else {
            return Vec::new();
        };

        let mut items = Vec::new();
        for row in rows.flatten() {
            let (
                id,
                uid,
                kind,
                text,
                ts,
                pinned,
                paste_count,
                last_pasted_at,
                source_app_id,
                content_hash,
                category_id,
                item_uid,
            ) = row;
            // 图片引用在 1:1 侧表里（只有图片卡才有行），路径再用 asset map 还原。
            let (image_uid, thumb_uid) = images.get(&item_uid).cloned().unwrap_or_default();
            let image_path = assets
                .get(&image_uid)
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
            let thumb_rel = assets.get(&thumb_uid).cloned();
            let thumb_path = thumb_rel
                .as_ref()
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
            // 来源：代理键 → 维表里的名字与图标（图标再经 asset 映射成路径）。
            let source_app_id = source_app_id.unwrap_or(0);
            let (source, source_icon) = match apps.get(&source_app_id) {
                Some((name, icon_uid)) => (
                    Some(name.clone()),
                    assets
                        .get(icon_uid)
                        .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))),
                ),
                None => (None, None),
            };
            items.push(ClipItem {
                content_hash,
                category_id,
                thumb_uid,
                thumb_path,
                id,
                uid,
                kind,
                text,
                image_path,
                image_uid,
                files: files_with_flags
                    .get(&item_uid)
                    .map(|rows| rows.iter().map(|(path, _)| path.clone()).collect())
                    .unwrap_or_default(),
                dir_flags: files_with_flags
                    .get(&item_uid)
                    .map(|rows| rows.iter().map(|(_, is_dir)| *is_dir).collect())
                    .unwrap_or_default(),
                ts,
                pinned,
                paste_count,
                last_pasted_at,
                source,
                source_icon,
                source_app_id,
                note: notes.get(&item_uid).cloned(),
            });
        }
        items
    }

    /// 按 id 取一条卡片的全文（`text` 列）。库里没有这条就返回 None。
    pub fn text_of(&self, id: u64) -> Option<String> {
        self.conn
            .query_row(
                "SELECT text FROM item WHERE id = ?1 AND deleted_at IS NULL",
                [id as i64],
                |row| row.get::<_, String>(0),
            )
            .ok()
    }

    /// 全文搜索：正文或文件路径里含关键字，返回命中的 id（新的在前）。
    ///
    /// 用 `instr(lower(...), ...)` 而不是 `LIKE`，让 ASCII 大小写不敏感、
    /// 中文按字节相等（与之前内存里 `to_lowercase().contains()` 的口径一致）。
    pub fn search_ids(&self, query: &str, limit: usize) -> Vec<u64> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut ids = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT id FROM item
             WHERE deleted_at IS NULL
               AND (instr(lower(text), ?1) > 0
                    OR instr(lower(preview), ?1) > 0
                    OR EXISTS (SELECT 1 FROM item_file f
                               WHERE f.item_uid = item.uid AND instr(f.path_key, ?1) > 0))
             ORDER BY ts DESC, id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        // 上限放开（不限制）时传 `usize::MAX`，这里聚到 SQLite 能接受的整数范围。
        let limit = limit.min(i64::MAX as usize) as i64;
        if let Ok(rows) = statement.query_map(rusqlite::params![needle, limit], |row| {
            row.get::<_, i64>(0)
        }) {
            ids.extend(rows.flatten().map(|id| id as u64));
        }
        ids
    }

    /// 有原图、还没有缩略图的卡片（启动后台补缩略图用）。
    pub fn items_missing_thumb(&self, limit: usize) -> Vec<(u64, String)> {
        let mut rows = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT i.id, im.image_uid FROM item i
             JOIN item_image im ON im.item_uid = i.uid
             WHERE i.deleted_at IS NULL AND im.deleted_at IS NULL
               AND (im.thumb_uid IS NULL OR im.thumb_uid = '')
             ORDER BY i.ts DESC LIMIT ?1",
        ) else {
            return rows;
        };
        if let Ok(found) = statement.query_map([limit as i64], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get::<_, String>(1)?))
        }) {
            rows.extend(found.flatten());
        }
        rows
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

    /// 存活卡片条数。
    pub fn count_items(&self) -> usize {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM item WHERE deleted_at IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0) as usize
    }

    /// 按内容指纹找重复卡片，返回 `(id, 是否收藏)`（新的那条优先）。
    pub fn find_duplicate(&self, kind: Kind, text: &str) -> Option<(u64, bool)> {
        let hash = content_hash(kind, text) as i64;
        self.conn
            .query_row(
                "SELECT id, pinned FROM item
                 WHERE deleted_at IS NULL AND kind = ?1 AND content_hash = ?2
                 ORDER BY ts DESC, id DESC LIMIT 1",
                rusqlite::params![kind.code(), hash],
                |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? != 0)),
            )
            .ok()
    }

    /// 按 id 删除卡片（连文件路径行、备注一并删，资源引用计数各减一）。
    pub fn delete_ids(&mut self, ids: &[u64]) {
        for id in ids {
            // 先拿到资源 uid 与卡片 uid，删完再减引用。
            let row: Option<(String, Option<String>, Option<String>)> = self
                .conn
                .query_row(
                    "SELECT i.uid, im.image_uid, im.thumb_uid FROM item i
                     LEFT JOIN item_image im ON im.item_uid = i.uid
                     WHERE i.id = ?1",
                    [*id as i64],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .ok();
            let Some((uid, image_uid, thumb_uid)) = row else {
                continue;
            };
            // 图标挂在 source_app 上，不随卡片删除；原图与缩略图各退一次引用。
            for asset_uid in [image_uid, thumb_uid].into_iter().flatten() {
                self.bump_asset(&asset_uid, -1);
            }
            let _ = self
                .conn
                .execute("DELETE FROM item_file WHERE item_uid = ?1", [&uid]);
            let _ = self
                .conn
                .execute("DELETE FROM item_note WHERE item_uid = ?1", [&uid]);
            let _ = self
                .conn
                .execute("DELETE FROM item_image WHERE item_uid = ?1", [&uid]);
            let _ = self.conn.execute("DELETE FROM item WHERE id = ?1", [*id as i64]);
        }
    }

    /// 批量设置收藏状态。
    pub fn set_pinned(&mut self, ids: &[u64], pinned: bool) {
        for id in ids {
            let _ = self.conn.execute(
                "UPDATE item SET pinned = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                rusqlite::params![pinned as i64, now_ms(), *id as i64],
            );
        }
    }

    /// 改写正文（双击编辑 / 编辑内容卡保存），摘要与去重指纹一起更新。
    pub fn update_text(&mut self, id: u64, text: &str) {
        let _ = self.conn.execute(
            "UPDATE item SET text = ?1, preview = ?2, text_len = ?3, content_hash = ?4,
                             rev = rev + 1, updated_at = ?5
             WHERE id = ?6",
            rusqlite::params![
                text,
                preview(text, PREVIEW_CHARS),
                text.chars().count() as i64,
                content_hash_for_id(self, id, text) as i64,
                now_ms(),
                id as i64,
            ],
        );
    }

    /// 粘贴次数 +1 并记下时间（复制回剪贴板时调用）。
    pub fn bump_paste(&mut self, id: u64) {
        let _ = self.conn.execute(
            "UPDATE item SET paste_count = paste_count + 1, last_pasted_at = ?1,
                             rev = rev + 1, updated_at = ?1
             WHERE id = ?2",
            rusqlite::params![now_ms(), id as i64],
        );
    }

    /// 保留期清理：删掉超期且未收藏的卡片，返回被删的 id（内存列表要同步减）。
    ///
    /// `retention_days = 0` 是「不限制」：一条都不删。
    pub fn prune(&mut self, retention_days: u32) -> Vec<u64> {
        if retention_days == 0 {
            return Vec::new();
        }
        let days = retention_days as i64;
        let cutoff = now_ms() - days * 86_400_000;
        let mut ids = Vec::new();
        if let Ok(mut statement) = self.conn.prepare(
            "SELECT id FROM item WHERE deleted_at IS NULL AND pinned = 0 AND ts < ?1",
        ) {
            if let Ok(rows) = statement.query_map([cutoff], |row| row.get::<_, i64>(0)) {
                ids.extend(rows.flatten().map(|id| id as u64));
            }
        }
        self.delete_ids(&ids);
        ids
    }

    /// 上限淘汰：超出 `max_items` 时按时间从旧到新删，**收藏卡永不淘汰**。
    ///
    /// `max_items = 0` 是「不限制」：一条都不删。
    pub fn trim(&mut self, max_items: usize) -> Vec<u64> {
        if max_items == 0 {
            return Vec::new();
        }
        let total = self.count_items();
        if total <= max_items {
            return Vec::new();
        }
        let excess = total - max_items;
        let mut ids = Vec::new();
        if let Ok(mut statement) = self.conn.prepare(
            "SELECT id FROM item WHERE deleted_at IS NULL AND pinned = 0
             ORDER BY ts ASC, id ASC LIMIT ?1",
        ) {
            if let Ok(rows) = statement.query_map([excess as i64], |row| row.get::<_, i64>(0)) {
                ids.extend(rows.flatten().map(|id| id as u64));
            }
        }
        self.delete_ids(&ids);
        ids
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
                "DELETE FROM item_file; DELETE FROM item_note; DELETE FROM item_image; DELETE FROM item;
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

    /// 按 uid 取一份备注（P3 的备注编辑会用到，现在只给单测核对）。
    #[cfg(test)]
    pub fn note_of(&self, uid: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT body FROM item_note WHERE item_uid = ?1 AND deleted_at IS NULL",
                [uid],
                |row| row.get(0),
            )
            .ok()
    }

    /// item_uid → [(路径, 是不是目录)]，按 `pos` 保序。
    ///
    /// 路径与 `is_dir` 一趟 SQL 拿完：原来只取路径，渲染层为了分文件夹和普通文件
    /// 只能对每个路径 stat 一次，多选几十项时每帧都要摸文件系统。
    fn files_with_flags_by_item(&self) -> HashMap<String, Vec<(PathBuf, bool)>> {
        let mut map: HashMap<String, Vec<(PathBuf, bool)>> = HashMap::new();
        let Ok(mut statement) = self
            .conn
            .prepare("SELECT item_uid, path, is_dir FROM item_file ORDER BY item_uid, pos")
        else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? != 0,
            ))
        }) else {
            return map;
        };
        for (uid, path, is_dir) in rows.flatten() {
            map.entry(uid).or_default().push((PathBuf::from(path), is_dir));
        }
        map
    }

    /// item_uid → (原图 uid, 缩略图 uid)：只有图片卡才有行，其余卡在侧表里就是没有。
    fn images_by_item(&self) -> HashMap<String, (String, String)> {
        let mut map = HashMap::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT item_uid, image_uid, COALESCE(thumb_uid, '') FROM item_image
             WHERE deleted_at IS NULL",
        ) else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        }) else {
            return map;
        };
        for (uid, image, thumb) in rows.flatten() {
            map.insert(uid, (image, thumb));
        }
        map
    }

    /// item_uid → 备注正文。
    fn notes_by_item(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(mut statement) = self
            .conn
            .prepare("SELECT item_uid, body FROM item_note WHERE deleted_at IS NULL")
        else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            return map;
        };
        for (uid, body) in rows.flatten() {
            map.insert(uid, body);
        }
        map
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

#[cfg(test)]
mod item_tests {
    use super::*;
    use crate::storage::db::asset::NewAsset;
    use crate::storage::db::asset::AssetKind;

    /// 每个用例一个临时目录，库文件与图片都落在里面。
    fn temp_db(name: &str) -> (PathBuf, Db) {
        let root = std::env::temp_dir().join(format!("clipline-db-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open_at(&root.join("t.sqlite3")).unwrap();
        (root, db)
    }

    /// 造一条文字卡。
    fn text_item(id: u64, text: &str, ts: i64) -> ClipItem {
        ClipItem::fresh(id, Kind::Text, text.to_string(), None, Vec::new(), ts, None, None)
    }

    /// 插入后能原样读回来（含 id / uid / 正文 / 时间）。
    #[test]
    fn insert_then_load_roundtrip() {
        let (root, mut db) = temp_db("roundtrip");
        let mut first = text_item(1000, "hello 世界", 1_700_000_000_000);
        let mut second = text_item(2000, "第二条", 1_700_000_100_000);
        db.insert_item(&mut first, "hello 世界").unwrap();
        db.insert_item(&mut second, "第二条").unwrap();
        assert!(!first.uid.is_empty(), "插入后应补上同步标识");
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded.len(), 2);
        // 新的在前
        assert_eq!(loaded[0].id, 2000);
        assert_eq!(loaded[0].text, "第二条");
        assert_eq!(loaded[1].text, "hello 世界");
        assert_eq!(loaded[1].uid, first.uid);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 文件卡的路径要按顺序存回来，目录标记也要对。
    #[test]
    fn file_paths_roundtrip() {
        let (root, mut db) = temp_db("files");
        let dir = root.join("sub");
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = ClipItem::fresh(
            10,
            Kind::File,
            "a\nb".to_string(),
            None,
            vec![PathBuf::from("C:\\a.txt"), dir.clone()],
            1_700_000_000_000,
            None,
            None,
        );
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].files, vec![PathBuf::from("C:\\a.txt"), dir]);
        // is_dir 必须读回内存：渲染层靠它分文件夹与普通文件，不能每帧 stat。
        assert_eq!(loaded[0].dir_flags, vec![false, true]);
        assert_eq!(loaded[0].dir_count(), 1);
        assert!(loaded[0].first_is_dir() == false);
        let is_dir: i64 = db
            .conn
            .query_row(
                "SELECT is_dir FROM item_file WHERE item_uid = ?1 AND pos = 1",
                [&item.uid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(is_dir, 1, "目录要标出来，渲染时不再 stat");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 去重靠 (kind, content_hash)，不同类型同正文不算重复。
    #[test]
    fn duplicate_lookup_matches_kind_and_text() {
        let (root, mut db) = temp_db("dedupe");
        let mut item = text_item(1, "同一个内容", 1_700_000_000_000);
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        assert_eq!(db.find_duplicate(Kind::Text, "同一个内容"), Some((1, false)));
        assert_eq!(db.find_duplicate(Kind::Text, "别的内容"), None);
        assert_eq!(db.find_duplicate(Kind::Link, "同一个内容"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 上限淘汰：先删最旧的未收藏卡，收藏卡留下来。
    #[test]
    fn trim_keeps_pinned() {
        let (root, mut db) = temp_db("trim");
        for index in 0..5u64 {
            let mut item = text_item(index + 1, &format!("第 {index} 条"), (index as i64 + 1) * 1000);
            item.pinned = index == 0;
            let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        }
        let removed = db.trim(3);
        assert_eq!(removed.len(), 2, "5 条压到 3 条应删 2 条");
        let left = db.load_items_in(&root);
        assert_eq!(left.len(), 3);
        assert!(left.iter().any(|item| item.pinned), "收藏卡不能被淘汰");
        assert!(!left.iter().any(|item| item.id == 2) && !left.iter().any(|item| item.id == 3), "按时间从旧到新删未收藏的");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 保留期清理：超期未收藏的删，收藏的留，未过期的不动。
    #[test]
    fn prune_respects_retention_and_pins() {
        let (root, mut db) = temp_db("prune");
        let old = now_ms() - 40 * 86_400_000;
        let mut expired = text_item(1, "40 天前", old);
        let mut expired_pinned = text_item(2, "40 天前但收藏", old);
        expired_pinned.pinned = true;
        let mut fresh = text_item(3, "刚复制", now_ms());
        let full = "40 天前".to_string();
        db.insert_item(&mut expired, &full).unwrap();
        let full = "40 天前但收藏".to_string();
        db.insert_item(&mut expired_pinned, &full).unwrap();
        let full = "刚复制".to_string();
        db.insert_item(&mut fresh, &full).unwrap();
        let removed = db.prune(30);
        assert_eq!(removed, vec![1]);
        let left = db.load_items_in(&root);
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|item| item.id == 2));
        assert!(left.iter().any(|item| item.id == 3));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 编辑正文后，摘要 / 字数 / 指纹一起更新，去重能命中新正文。
    #[test]
    fn update_text_refreshes_derived_columns() {
        let (root, mut db) = temp_db("edit");
        let mut item = text_item(7, "旧内容", 1_700_000_000_000);
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        db.update_text(7, "新的内容");
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].text, "新的内容");
        assert_eq!(db.find_duplicate(Kind::Text, "新的内容"), Some((7, false)));
        assert_eq!(db.find_duplicate(Kind::Text, "旧内容"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 整体替换：旧的清掉、新的进来，条数与内容都对。
    #[test]
    fn replace_all_swaps_everything() {
        let (root, mut db) = temp_db("replace");
        for index in 0..3u64 {
            let mut item = text_item(index + 1, &format!("旧 {index}"), 1000 + index as i64);
            let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        }
        let kept = vec![text_item(90, "整理后剩下", 5000)];
        db.replace_all(&kept);
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].text, "整理后剩下");
        assert_eq!(db.count_items(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 删卡片时资源引用计数要减回去（否则图片永远 GC 不掉）。
    #[test]
    fn delete_releases_asset_refs() {
        let (root, mut db) = temp_db("refs");
        let bytes = b"png-bytes-here";
        let asset = db
            .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: bytes,
                width: 4,
                height: 4,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
            .unwrap();
        // 登记资源本身不计引用，插入卡片算一次引用。
        let mut item = ClipItem::fresh(
            5,
            Kind::Image,
            String::new(),
            Some(root.join(&asset.rel_path)),
            Vec::new(),
            1_700_000_000_000,
            None,
            None,
        );
        item.image_uid = asset.uid.clone();
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        assert_eq!(db.asset_ref_count(&asset.uid), 1);
        db.delete_ids(&[5]);
        assert_eq!(db.asset_ref_count(&asset.uid), 0);
        assert_eq!(db.count_items(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// P2：内存里只装摘要，全文按需取（长文本不能被摘要顶掉）。
    #[test]
    fn loads_summary_but_keeps_full_text_in_db() {
        let (root, mut db) = temp_db("summary");
        let full = format!("{}{}", "前".repeat(500), "尾巴");
        let mut item = text_item(1, &full, 1_700_000_000_000);
        db.insert_item(&mut item, &full).unwrap();
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].text.chars().count(), 160, "内存里只留 160 字摘要");
        assert_eq!(
            db.text_of(1).as_deref(),
            Some(full.as_str()),
            "库里必须是全文"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// P2：全文搜索要能命中摘要之后的内容（证明搜的是 text 列，不是 preview）。
    #[test]
    fn search_hits_text_beyond_the_preview() {
        let (root, mut db) = temp_db("search");
        let full = format!("{}机密尾巴关键字", "铺".repeat(400));
        let mut long = text_item(1, &full, 1_700_000_000_000);
        db.insert_item(&mut long, &full).unwrap();
        let mut short = text_item(2, "另一条普通的", 1_700_000_100_000);
        db.insert_item(&mut short, "另一条普通的").unwrap();
        assert_eq!(db.search_ids("机密尾巴关键字", 100), vec![1]);
        assert_eq!(db.search_ids("普通", 100), vec![2]);
        assert!(db.search_ids("不存在的词", 100).is_empty());
        // 大小写不敏感（与以前内存里的 to_lowercase().contains 一致）
        let mut code = text_item(3, "SELECT * FROM Item", 1_700_000_200_000);
        db.insert_item(&mut code, "SELECT * FROM Item").unwrap();
        assert_eq!(db.search_ids("from item", 100), vec![3]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// P2 防截断：整理/撤销这类整体替换，不能把内存摘要当正文写回去。
    #[test]
    fn replace_all_keeps_full_text() {
        let (root, mut db) = temp_db("replace-full");
        let full = "长".repeat(5000);
        let mut item = text_item(1, &full, 1_700_000_000_000);
        db.insert_item(&mut item, &full).unwrap();
        // 模拟界面：从库里装出来（只有摘要），再整体替换回去。
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].text.chars().count(), 160);
        db.replace_all(&loaded);
        assert_eq!(db.text_of(1).map(|text| text.chars().count()), Some(5000));
        let reloaded = db.load_items_in(&root);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].content_hash, loaded[0].content_hash);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// P2：图片卡挂上缩略图后，装载时能拿到 thumb_path，删卡把缩略图引用退掉。
    #[test]
    fn thumb_path_roundtrip_and_refs() {
        let (root, mut db) = temp_db("thumb");
        let image = db
            .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"fake-png",
                width: 800,
                height: 600,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
            .unwrap();
        let thumb = db
            .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Thumb,
                bucket: "data/images/thumb",
                bytes: b"fake-thumb",
                width: 300,
                height: 225,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
            .unwrap();
        let mut item = ClipItem::fresh(
            9,
            Kind::Image,
            String::new(),
            Some(root.join(&image.rel_path)),
            Vec::new(),
            1_700_000_000_000,
            None,
            None,
        );
        item.image_uid = image.uid.clone();
        item.thumb_uid = thumb.uid.clone();
        db.insert_item(&mut item, "").unwrap();
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].image_uid, image.uid, "原图 uid 从 item_image 装回来");
        assert_eq!(loaded[0].thumb_uid, thumb.uid, "缩略图 uid 从 item_image 装回来");
        assert!(loaded[0].thumb_path.is_some(), "装载要能还原缩略图路径");
        assert!(loaded[0]
            .thumb_path
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .contains("thumb"));
        assert_eq!(db.asset_ref_count(&thumb.uid), 1);
        // 补缩略图的后台路径：只有 item_image 里没有 thumb 的图片卡会被选中。
        assert!(db.items_missing_thumb(10).is_empty(), "已经挂了缩略图就不该再补");
        db.delete_ids(&[9]);
        assert_eq!(db.asset_ref_count(&thumb.uid), 0, "删卡要退缩略图引用");
        assert!(db.items_missing_thumb(10).is_empty(), "删卡后侧表行也要跟着没");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 备注写进去、读得回来，删卡一并删。
    #[test]
    fn note_roundtrip() {
        let (root, mut db) = temp_db("note");
        let mut item = text_item(11, "带备注", 1_700_000_000_000);
        item.note = Some("这是备注".to_string());
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
        assert_eq!(db.note_of(&item.uid).as_deref(), Some("这是备注"));
        let loaded = db.load_items_in(&root);
        assert_eq!(loaded[0].note.as_deref(), Some("这是备注"));
        db.delete_ids(&[11]);
        assert_eq!(db.note_of(&item.uid), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
