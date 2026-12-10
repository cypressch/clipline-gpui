//! 供测试读取卡片备注。

use crate::db::Db;

impl Db {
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
}
