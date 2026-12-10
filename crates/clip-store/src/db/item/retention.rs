//! 按保留期和条数上限清理历史。

use crate::db::{Db, now_ms};

impl Db {
    /// 保留期清理：删掉超期且未收藏的卡片，返回被删的 id（内存列表要同步减）。
    ///
    /// `retention_days = 0` 是「不限制」：一条都不删。
    pub fn prune(&mut self, retention_days: u32) -> Vec<u64> {
        let Some(cutoff) = clip_core::keep::retention_cutoff(now_ms(), retention_days) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if let Ok(mut statement) = self.conn.prepare(
            "SELECT id FROM item WHERE deleted_at IS NULL AND pinned = 0 AND ts < ?1
             AND NOT EXISTS (SELECT 1 FROM item_top WHERE item_uid = item.uid AND deleted_at IS NULL)",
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
             AND NOT EXISTS (SELECT 1 FROM item_top WHERE item_uid = item.uid AND deleted_at IS NULL)
             ORDER BY ts ASC, id ASC LIMIT ?1",
        ) {
            if let Ok(rows) = statement.query_map([excess as i64], |row| row.get::<_, i64>(0)) {
                ids.extend(rows.flatten().map(|id| id as u64));
            }
        }
        self.delete_ids(&ids);
        ids
    }
}
