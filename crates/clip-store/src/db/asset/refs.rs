//! 维护资源引用并解析资源路径。

use std::collections::HashMap;

use crate::db::{Db, now_ms};

impl Db {
    /// 给一条已存在的资源加减引用计数（删卡时用 -1）。
    pub fn bump_asset(&mut self, uid: &str, delta: i64) {
        if uid.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            "UPDATE asset SET ref_count = MAX(0, ref_count + ?1), updated_at = ?2 WHERE uid = ?3",
            rusqlite::params![delta, now_ms(), uid],
        );
    }

    /// 全部资源的 uid → 相对路径，装载卡片时用它把 image_uid 还原成路径。
    pub fn asset_paths(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(mut statement) = self
            .conn
            .prepare("SELECT uid, rel_path FROM asset WHERE deleted_at IS NULL")
        else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            return map;
        };
        for row in rows.flatten() {
            map.insert(row.0, row.1);
        }
        map
    }

    /// 读取入库缩略图的尺寸，不打开图片文件。
    pub fn thumbnail_dimensions(&self, uid: &str) -> Option<(u32, u32)> {
        if uid.is_empty() {
            return None;
        }
        self.conn
            .query_row(
                "SELECT width, height FROM asset WHERE uid = ?1 AND deleted_at IS NULL AND width > 0 AND height > 0",
                [uid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok()
    }

    /// 资源被引用次数（只给单测核对引用计数用）。
    #[cfg(test)]
    pub fn asset_ref_count(&self, uid: &str) -> i64 {
        self.conn
            .query_row("SELECT ref_count FROM asset WHERE uid = ?1", [uid], |row| {
                row.get(0)
            })
            .unwrap_or(0)
    }
}
