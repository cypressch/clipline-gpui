//! 手动发布读取当前卡片与必要对象，独立于 v1 日志和自动附件开关。
use super::log;
use crate::db::{journal, sync_records};
use rusqlite::{Connection, OptionalExtension, Result, params};

pub struct Snapshot {
    pub entity: String,
    pub uid: String,
    pub rev: i64,
    pub payload: String,
}

pub fn snapshots(conn: &Connection, id: i64) -> Result<Vec<Snapshot>> {
    let (_, _, _, _, item) = journal::ENTITIES[0];
    let (_, _, _, _, image) = journal::ENTITIES[1];
    let (_, _, _, _, asset) = journal::ENTITIES[2];
    let category = "(
        SELECT c.uid FROM category c
        JOIN sync_entity_head h ON h.entity='category' AND h.uid=c.uid
        JOIN sync_field f ON f.change_id=h.change_id AND f.family='category.body'
        WHERE c.id=src.category_id AND c.deleted_at IS NULL)";
    let item = journal::item_snapshot(item, "src", category, "src.pinned");
    let item = crate::db::source_icon::snapshot("src.uid", &item);
    let image = journal::snapshot(image, "img");
    let asset = journal::snapshot(asset, "a");
    let mut query = conn.prepare_cached(&format!(
        "WITH selected AS (SELECT * FROM item WHERE id=?1 AND deleted_at IS NULL),
              picture AS (SELECT img.* FROM selected card JOIN item_image img
                ON img.item_uid=card.uid WHERE card.kind=3 AND img.deleted_at IS NULL)
         SELECT 1 AS ordering, 'asset' AS entity, a.uid, a.rev, {asset}
         FROM asset a JOIN picture img ON a.uid IN (img.image_uid,img.thumb_uid)
         WHERE a.deleted_at IS NULL
         UNION ALL
         SELECT 2, 'item', src.uid, src.rev, {item} FROM selected src
         UNION ALL
         SELECT 3, 'image', img.item_uid, img.rev, {image} FROM picture img
         ORDER BY ordering, uid"
    ))?;
    if id <= 0 || !sync_records::dav_card_sendable(conn, id as u64)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    query
        .query_map([id], |row| {
            Ok(Snapshot {
                entity: row.get(1)?,
                uid: row.get(2)?,
                rev: row.get(3)?,
                payload: row.get(4)?,
            })
        })?
        .collect()
}

pub fn current(conn: &Connection, entity: &str, uid: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT change_id FROM sync_entity_head WHERE entity=?1 AND uid=?2",
        params![entity, uid],
        |row| row.get(0),
    )
    .optional()
}

pub fn next_seq(conn: &Connection, device: &str) -> Result<i64> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(json_extract(header,'$.origin_seq')),0) FROM sync_field_change
         WHERE json_extract(header,'$.origin_device')=?1",
        [device],
        |row| row.get(0),
    )?;
    seq.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)
}

pub fn task(conn: &Connection, id: &str, selection: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT selection,through_seq FROM sync_manual_publish WHERE task_id=?1",
        [id],
        |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
    )
    .optional()?
    .map(|(existing, seq)| {
        if existing == selection {
            Ok(seq)
        } else {
            Err(rusqlite::Error::InvalidQuery)
        }
    })
    .transpose()
}

pub fn save_task(conn: &Connection, id: &str, selection: &str, after: i64) -> Result<i64> {
    let seq = log::latest_seq(conn)?;
    conn.execute(
        "INSERT INTO sync_manual_dav_change(change_id)
         SELECT change_id FROM sync_field_change WHERE seq>?1 AND seq<=?2",
        params![after, seq],
    )?;
    conn.execute(
        "INSERT INTO sync_manual_publish(task_id,selection,through_seq) VALUES(?1,?2,?3)",
        params![id, selection, seq],
    )?;
    Ok(seq)
}

pub fn is_selected_change(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_manual_dav_change WHERE change_id=?1)",
        [id],
        |row| row.get(0),
    )
}
