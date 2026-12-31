//! 收纳袋展示仍有本机原卡、且删除版本与标记一致的条目。

use rusqlite::{OptionalExtension, Result, params};

use crate::db::{Db, now_ms};

#[derive(Clone, PartialEq, Eq)]
pub struct TrashCard {
    pub id: u64,
    pub revision: i64,
    pub kind: i64,
    pub title: String,
}

const LOCAL_TRASH: &str =
    "meta.key = 'local_trash:' || item.uid AND meta.value = CAST(item.rev AS TEXT)";

impl Db {
    pub fn trash_count(&self) -> Result<usize> {
        self.conn.query_row(
            &format!("SELECT count(*) FROM item JOIN meta ON {LOCAL_TRASH} WHERE item.deleted_at IS NOT NULL"),
            [], |row| row.get::<_, i64>(0).map(|count| count as usize),
        )
    }

    pub fn trash_cards(&self) -> Result<Vec<TrashCard>> {
        self.conn
            .prepare(&format!(
            "SELECT item.id, item.rev, item.kind, item.preview, item.text FROM item JOIN meta ON {LOCAL_TRASH}
             WHERE item.deleted_at IS NOT NULL ORDER BY item.deleted_at DESC, item.id DESC"
        ))?
            .query_map([], |row| {
                Ok(TrashCard {
                    id: row.get::<_, i64>(0)? as u64,
                    revision: row.get(1)?,
                    kind: row.get(2)?,
                    title: {
                        let summary: String = row.get(3)?;
                        let privacy = crate::privacy::policy();
                        if privacy.hides(true) && privacy.matches(row.get_ref(4)?.as_str().unwrap_or_default()) {
                            crate::privacy::mask(&summary)
                        } else { summary }
                    },
                })
            })?
            .collect()
    }

    pub fn trash_items(&mut self, ids: &[u64]) -> Result<Vec<u64>> {
        let tx = self.conn.transaction()?;
        let now = now_ms();
        let mut moved = Vec::new();
        for &id in ids {
            let row: Option<String> = tx
                .query_row(
                    "UPDATE item SET deleted_at = ?2, updated_at = ?2, rev = rev + 1
                 WHERE id = ?1 AND deleted_at IS NULL RETURNING uid",
                    params![id as i64, now],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(uid) = row {
                mark(&tx, &uid, now)?;
                moved.push(id);
            }
        }
        tx.commit()?;
        Ok(moved)
    }

    /// 任一卡片版本变化时整批回滚，确认范围与提交范围一致。
    pub fn finish_trash_items(&mut self, cards: &[(u64, i64)], restore: bool) -> Result<bool> {
        if cards.is_empty() {
            return Ok(false);
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut verified = Vec::with_capacity(cards.len());
        {
            let mut lookup = tx.prepare(&format!(
                "SELECT item.uid FROM item JOIN meta ON {LOCAL_TRASH}
                 WHERE item.id = ?1 AND item.rev = ?2 AND item.deleted_at IS NOT NULL"
            ))?;
            for &(id, revision) in cards {
                let uid: Option<String> = lookup
                    .query_row(params![id as i64, revision], |row| row.get(0))
                    .optional()?;
                let Some(uid) = uid else { return Ok(false) };
                verified.push((id, uid));
            }
        }
        if restore {
            let now = now_ms();
            let mut restore_card = tx.prepare(
                "UPDATE item SET deleted_at = NULL, rev = rev + 1, updated_at = ?2 WHERE id = ?1",
            )?;
            // 恢复时重新发布图片关系，兼容收到删卡后解除引用的旧设备。
            let mut restore_image = tx.prepare("UPDATE item_image SET rev = rev + 1, updated_at = ?2 WHERE item_uid = ?1 AND deleted_at IS NULL")?;
            let mut clear_marker =
                tx.prepare("DELETE FROM meta WHERE key = 'local_trash:' || ?1")?;
            for (id, uid) in verified {
                restore_card.execute(params![id as i64, now])?;
                restore_image.execute(params![uid, now])?;
                clear_marker.execute([uid])?;
            }
        } else {
            let ids = verified.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
            Self::delete_rows_in(&tx, &ids)?;
        }
        tx.commit()?;
        Ok(true)
    }
}

pub(crate) fn mark(conn: &rusqlite::Connection, uid: &str, now: i64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value, updated_at)
         SELECT 'local_trash:' || uid, CAST(rev AS TEXT), ?2 FROM item WHERE uid = ?1",
        params![uid, now],
    )?;
    Ok(())
}

pub(crate) fn is_local_trash(conn: &rusqlite::Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM item JOIN meta ON {LOCAL_TRASH}
         WHERE item.uid = ?1 AND item.deleted_at IS NOT NULL)"
        ),
        [uid],
        |row| row.get(0),
    )
}
