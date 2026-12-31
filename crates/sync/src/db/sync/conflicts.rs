use super::*;

/// 每次只读一张冲突票，限制正文长度，不加载文件或凭据。
pub(super) fn next_sync_conflict(db: &Db, after: i64) -> Result<Option<ConflictPreview>> {
    read_conflict(db, after, false, 321)
}

pub(super) fn conflict_review(db: &Db, id: i64) -> Result<Option<ConflictPreview>> {
    read_conflict(db, id, true, 20_001)
}

pub(super) fn conflict_rows(db: &Db, card: Option<&str>) -> Result<Vec<(i64, String)>> {
    if !clip_store::db::sync_records::has_legacy(db.connection())? { return Ok(Vec::new()); }
    let mut statement = db.connection().prepare(
        "SELECT c.id, c.entity FROM sync_conflict c WHERE c.resolved_at IS NULL AND (
            ?1 IS NULL OR (c.uid = ?1 AND c.entity IN ('item', 'image', 'note', 'top', 'files'))
            OR (c.entity = 'asset' AND EXISTS(SELECT 1 FROM item_image im
                WHERE im.item_uid = ?1 AND im.deleted_at IS NULL
                  AND c.uid IN (im.image_uid, im.thumb_uid)))) ORDER BY c.id",
    )?;
    statement.query_map([card], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

fn read_conflict(db: &Db, id: i64, exact: bool, limit: i64) -> Result<Option<ConflictPreview>> {
    if !clip_store::db::sync_records::has_legacy(db.connection())? { return Ok(None); }
    let head = head_filter("item", "entry.uid");
    let image_head = head_filter("image", "entry.uid");
    let predicate = if exact { "id = ?1" } else { "id > ?1" };
    db.connection().query_row(
        &format!("WITH entry AS (
            SELECT *, local_json -> '$.payload' AS lhs,
                CASE WHEN (remote_json ->> '$.payload') ->> '$.other_parent' IS NOT NULL
                     THEN (remote_json ->> '$.payload') ->> '$.value'
                     ELSE remote_json ->> '$.payload' END AS rhs
            FROM sync_conflict WHERE resolved_at IS NULL AND {predicate} ORDER BY id LIMIT 1
         ) SELECT id, entity, local_rev, remote_rev,
           substr(COALESCE(CASE WHEN entity = 'setting' THEN lhs ->> '$.field' || ': ' || (lhs -> '$.value') END, lhs ->> '$.image_uid', lhs ->> '$.sha256', lhs ->> '$.body', lhs ->> '$.name', lhs ->> '$.text'), 1, ?2),
           substr(COALESCE(CASE WHEN entity = 'setting' THEN rhs ->> '$.field' || ': ' || (rhs -> '$.value') END, rhs ->> '$.image_uid', rhs ->> '$.sha256', rhs ->> '$.body', rhs ->> '$.name', rhs ->> '$.text'), 1, ?2),
           lhs IS 'null', remote_json ->> '$.op' IS 'del',
           COALESCE((entity = 'setting') OR (entity IN ('note', 'top') AND (
               (json_type(lhs) = 'object' AND (json_type(rhs) = 'object' OR rhs IS 'null')) OR
               (lhs IS 'null' AND json_type(rhs) = 'object'))) OR
             (entity = 'item' AND (
                (lhs ->> '$.kind' IN (0, 1, 2, 4) AND rhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                (lhs IS 'null' AND rhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                (rhs IS 'null' AND lhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                ((lhs ->> '$.kind' IS 3 OR rhs ->> '$.kind' IS 3)
                 AND (lhs IS 'null' OR lhs ->> '$.kind' IS 3)
                 AND (rhs IS 'null' OR rhs ->> '$.kind' IS 3)
                 AND EXISTS(SELECT 1 FROM sync_change AS ch WHERE entity = 'image' AND {image_head})
                 AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'image' AND uid = entry.uid AND resolved_at IS NULL)))) OR
             (entity = 'asset' AND (
                (lhs ->> '$.kind' IN (1, 2) AND (lhs ->> '$.kind' IS rhs ->> '$.kind' OR rhs IS 'null')) OR
                (lhs IS 'null' AND rhs ->> '$.kind' IN (1, 2)))) OR
             (entity = 'image' AND (
                (lhs ->> '$.image_uid' IS NOT NULL AND (rhs ->> '$.image_uid' IS NOT NULL OR rhs IS 'null')) OR
                (lhs IS 'null' AND rhs ->> '$.image_uid' IS NOT NULL))), 0)
           AND (local_json ->> '$.change_id') IS (
               SELECT change_id FROM sync_change AS ch WHERE entity = entry.entity
                 AND CASE WHEN entry.entity IN ('item', 'image', 'note', 'top', 'paste') THEN {head} ELSE ch.uid = entry.uid END
                 ORDER BY seq DESC LIMIT 1),
           COALESCE(entity = 'item' AND lhs ->> '$.kind' BETWEEN 0 AND 2 AND rhs ->> '$.kind' BETWEEN 0 AND 2, 0),
           entity = 'item' AND EXISTS(SELECT 1 FROM sync_conflict child WHERE child.uid = entry.uid
               AND child.resolved_at IS NULL AND child.entity IN ('note', 'top', 'image', 'files')),
           CASE WHEN json_type(lhs, '$.files') = 'array' THEN json_array_length(lhs, '$.files') END,
           CASE WHEN json_type(rhs, '$.files') = 'array' THEN json_array_length(rhs, '$.files') END,
           entity = 'item' AND (lhs ->> '$.kind' IS 3 OR rhs ->> '$.kind' IS 3),
           CASE WHEN entity = 'item' THEN lhs ->> '$.pinned' END,
           CASE WHEN entity = 'item' THEN rhs ->> '$.pinned' END
         FROM entry"),
        [id, limit],
        |row| Ok(ConflictPreview {
            id: row.get(0)?, entity: row.get(1)?, local_rev: row.get(2)?, remote_rev: row.get(3)?,
            local: row.get(4)?, remote: row.get(5)?, local_deleted: row.get(6)?, remote_deleted: row.get(7)?,
            can_resolve: row.get(8)?, can_keep_both: row.get(9)?, child_conflict: row.get(10)?,
            local_files: row.get(11)?, remote_files: row.get(12)?, picture_card: row.get(13)?,
            local_favorite: row.get(14)?, remote_favorite: row.get(15)?,
        }),
    ).optional()
}

pub(super) fn pending_sync_conflicts(db: &Db) -> Result<u64> {
    if !clip_store::db::sync_records::has_legacy(db.connection())? { return Ok(0); }
    db.connection().query_row(
        "SELECT count(*) FROM sync_conflict WHERE resolved_at IS NULL",
        [],
        |row| Ok(row.get::<_, i64>(0)? as u64),
    )
}
