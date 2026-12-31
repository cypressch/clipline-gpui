//! 全文搜索与重复项查询。

use clip_core::model::{Kind, content_hash};

use crate::db::Db;

impl Db {
    /// 全文搜索：正文、摘要、文件路径或有效备注命中时返回 id（新的在前）。
    ///
    /// 用 `instr(lower(...), ...)` 而不是 `LIKE`，让 ASCII 大小写不敏感、
    /// 中文按字节相等（与之前内存里 `to_lowercase().contains()` 的口径一致）。
    pub fn search_ids(&self, query: &str, limit: usize) -> Vec<u64> {
        let needle = query.trim().to_ascii_lowercase();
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
                               WHERE f.item_uid = item.uid AND instr(f.path_key, ?1) > 0)
                    OR EXISTS (SELECT 1 FROM item_note n WHERE n.item_uid = item.uid
                               AND n.deleted_at IS NULL AND instr(lower(n.body), ?1) > 0))
             ORDER BY ts DESC, id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        // 上限放开（不限制）时传 `usize::MAX`，这里聚到 SQLite 能接受的整数范围。
        let limit = limit.min(i64::MAX as usize) as i64;
        if let Ok(rows) =
            statement.query_map(rusqlite::params![needle, limit], |row| row.get::<_, i64>(0))
        {
            ids.extend(rows.flatten().map(|id| id as u64));
        }
        ids
    }

    pub fn has_image_copy(&self, uid: &str) -> Option<bool> {
        self.conn.query_row("SELECT EXISTS(SELECT 1 FROM asset incoming
            JOIN asset original ON original.sha256=incoming.sha256 AND original.kind=1
            JOIN item_image im ON im.image_uid=original.uid AND im.deleted_at IS NULL
            JOIN item i ON i.uid=im.item_uid AND i.kind=3 AND i.deleted_at IS NULL
            WHERE incoming.uid=?1 AND incoming.kind=1 AND incoming.deleted_at IS NULL
              AND original.deleted_at IS NULL AND length(original.sha256)=64)",[uid],|r|r.get(0)).ok()
    }

    /// 按内容指纹找重复卡片，返回 `(id, 是否收藏, 置顶顺序)`（新的那条优先）。
    pub fn find_duplicate(&self, kind: Kind, text: &str) -> Option<(u64, bool, Option<i64>)> {
        let hash = content_hash(kind, text) as i64;
        self.conn
            .query_row(
                "SELECT id, pinned, (SELECT topped_at FROM item_top WHERE item_uid = item.uid AND deleted_at IS NULL) FROM item
                 WHERE deleted_at IS NULL AND kind = ?1 AND content_hash = ?2
                 ORDER BY ts DESC, id DESC LIMIT 1",
                rusqlite::params![kind.code(), hash],
                |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? != 0, row.get(2)?)),
            )
            .ok()
    }
}
