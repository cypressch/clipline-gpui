//! 更新卡片收藏和置顶状态。

use rusqlite::Result;

use crate::db::{Db, now_ms};

impl Db {
    /// 置顶顺序单调递增，同毫秒内的点击也保留先后。
    pub fn set_topped(&mut self, ids: &[u64], topped: bool) -> Result<Option<i64>> {
        let tx = self.conn.transaction()?;
        let at = if topped {
            let last: i64 = tx.query_row(
                "SELECT COALESCE(MAX(topped_at), 0) FROM item_top",
                [],
                |row| row.get(0),
            )?;
            Some(now_ms().max(last.saturating_add(1)))
        } else {
            None
        };
        for &id in ids {
            if let Some(at) = at {
                tx.execute(
                    "INSERT INTO item_top(item_uid, topped_at, updated_at)
                    SELECT uid, ?1, ?2 FROM item WHERE id = ?3 AND deleted_at IS NULL
                    ON CONFLICT(item_uid) DO UPDATE SET topped_at = excluded.topped_at,
                    updated_at = excluded.updated_at, rev = item_top.rev + 1, deleted_at = NULL",
                    rusqlite::params![at, now_ms(), id as i64],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM item_top WHERE item_uid = (SELECT uid FROM item WHERE id = ?1)",
                    [id as i64],
                )?;
            }
        }
        tx.commit()?;
        Ok(at)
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
}
