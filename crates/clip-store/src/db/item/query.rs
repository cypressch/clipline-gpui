//! 读取卡片及其关联数据。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use clip_core::model::{ClipItem, Kind};
use rusqlite::Result;

use crate::db::Db;

impl Db {
    /// 读出全部存活卡片（新的在前），并补上文件路径、备注与图片路径。
    pub fn load_items(&self) -> Vec<ClipItem> {
        self.load_items_in(&crate::paths::data_dir())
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

        let code_language = crate::db::code_marks::LANGUAGE_SQL;
        let card_head = crate::db::journal::head_filter("item", "i.uid");
        let image_head = crate::db::journal::head_filter("image", "i.uid");
        let Ok(mut statement) = self.conn.prepare(
            &format!("WITH dav AS MATERIALIZED (
                SELECT d.device_uid, COALESCE(c.push_seq, 0) AS push_seq
                FROM sync_device d LEFT JOIN sync_cursor c ON c.device_row = d.id
                WHERE d.kind = 'webdav' AND d.enabled = 1 AND d.path IS NULL
                ORDER BY d.id DESC LIMIT 1
             )
             SELECT i.id, i.uid, i.kind, i.preview, i.ts, i.pinned, i.paste_count, i.last_pasted_at,
                    i.source_app_id, i.content_hash, i.category_id, t.topped_at,
                    i.uid IN (SELECT uid FROM sync_conflict WHERE resolved_at IS NULL
                        AND entity IN ('item', 'note', 'top', 'image', 'files')
                        UNION SELECT im.item_uid FROM item_image im JOIN sync_conflict c
                          ON c.uid IN (im.image_uid, im.thumb_uid)
                        WHERE c.entity = 'asset' AND c.resolved_at IS NULL AND im.deleted_at IS NULL), i.file_count,
                    -- 只认当前云端库的已确认水位；LAN 水位、分块完成都不算。
                    EXISTS (SELECT 1 FROM dav WHERE i.kind <> 4
                        AND COALESCE((SELECT ch.op = 'put' AND (ch.seq <= dav.push_seq OR EXISTS (
                            SELECT 1 FROM sync_device peer JOIN sync_cursor receipt ON receipt.device_row = peer.id
                            WHERE peer.kind = 'webdav' AND peer.device_uid = dav.device_uid || ':' || ch.origin_device
                              AND peer.path = dav.device_uid AND receipt.pull_seq >= ch.origin_seq))
                            FROM sync_change ch WHERE ch.entity = 'item' AND {card_head}
                            ORDER BY ch.seq DESC LIMIT 1), 0)
                        AND (i.kind <> 3 OR COALESCE((SELECT ch.op = 'put'
                            AND EXISTS (SELECT 1 FROM item_image im WHERE im.item_uid = i.uid
                                AND im.deleted_at IS NULL
                                AND im.image_uid IS (COALESCE(ch.payload ->> '$.value', ch.payload) ->> '$.image_uid')
                                AND im.thumb_uid IS (COALESCE(ch.payload ->> '$.value', ch.payload) ->> '$.thumb_uid'))
                            AND (ch.seq <= dav.push_seq OR EXISTS (
                            SELECT 1 FROM sync_device peer JOIN sync_cursor receipt ON receipt.device_row = peer.id
                            WHERE peer.kind = 'webdav' AND peer.device_uid = dav.device_uid || ':' || ch.origin_device
                              AND peer.path = dav.device_uid AND receipt.pull_seq >= ch.origin_seq))
                            FROM sync_change ch WHERE ch.entity = 'image' AND {image_head}
                            ORDER BY ch.seq DESC LIMIT 1), 0))), {code_language}, i.text
             FROM item i LEFT JOIN item_top t ON t.item_uid = i.uid AND t.deleted_at IS NULL
             WHERE i.deleted_at IS NULL ORDER BY (t.topped_at IS NULL), t.topped_at, i.ts DESC, i.id DESC"),
        ) else {
            return Vec::new();
        };
        let privacy = crate::privacy::policy();
        let rows = statement.query_map([], |row| {
            let kind: i64 = row.get(2)?;
            let uid: String = row.get(1)?;
            let category_id: Option<i64> = row.get(10)?;
            let full_text = row.get_ref(16)?.as_str().unwrap_or_default();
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
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, bool>(12)?,
                row.get::<_, i64>(13)?.max(0) as usize,
                row.get::<_, bool>(14)?,
                uid,
                row.get::<_, Option<String>>(15)?.filter(|s| s != "!"),
                kind != Kind::Image.code() && kind != Kind::File.code()
                    && privacy.matches(full_text),
                clip_core::model::recognize_json(Kind::from_code(kind), full_text).is_some(),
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
                topped_at,
                sync_conflict,
                file_count,
                dav_synced,
                item_uid,
                code_language,
                sensitive,
                json,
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
                code_language,
                sensitive,
                json,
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
                topped_at,
                paste_count,
                last_pasted_at,
                source,
                source_icon,
                source_app_id,
                note: notes.get(&item_uid).cloned(),
                sync_conflict,
                dav_synced: dav_synced && !sync_conflict,
                pending_files: if kind == Kind::File {
                    file_count.saturating_sub(files_with_flags.get(&item_uid).map_or(0, Vec::len))
                } else {
                    0
                },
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

    /// 读取存活卡片主记录的更新时间，复制统计不改此列。
    pub fn item_updated_at(&self, id: u64) -> Result<i64> {
        self.conn.query_row(
            "SELECT updated_at FROM item WHERE id = ?1 AND deleted_at IS NULL",
            [id as i64],
            |row| row.get(0),
        )
    }

    pub fn item_ts(&self, id: u64) -> Result<i64> {
        self.conn
            .query_row("SELECT ts FROM item WHERE id = ?1", [id as i64], |row| {
                row.get(0)
            })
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
            map.entry(uid)
                .or_default()
                .push((PathBuf::from(path), is_dir));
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
