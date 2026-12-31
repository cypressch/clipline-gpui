// 同步收包在同一写事务中应用通用表变更。
use super::item::PREVIEW_CHARS;
use super::journal::{
    ATTACHMENTS_ON, ENTITIES, JOURNAL_ACTIVE, NOTES_ON, PINS_ON, SEED_NOTES, SEED_PINS, SOURCE_ON,
    head_filter, item_snapshot, snapshot,
};
use clip_core::model::{Kind, content_hash, preview};
use rusqlite::{Connection, OptionalExtension, Result, params};

pub fn read_dav_bundle_state(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0))
        .optional()
}

pub fn delete_dav_bundle_state(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM meta WHERE key=?1", [key])?;
    Ok(())
}

pub fn write_dav_bundle_state(conn: &Connection, key: &str, state: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, state, super::now_ms()],
    )?;
    Ok(())
}

pub fn fill_source(conn: &Connection, local_uid: &str, source: Option<i64>) -> Result<usize> {
    conn.execute("UPDATE item SET source_app_id = ?2 WHERE uid = ?1 AND source_app_id IS NULL AND ?2 IS NOT NULL", params![local_uid, source])
}

pub fn raise_paste_count(conn: &Connection, uid: &str, count: i64) -> Result<usize> {
    conn.execute(
                "UPDATE item SET paste_count = ?2 WHERE uid = ?1 AND deleted_at IS NULL AND paste_count < ?2",
                params![uid, count],
            )
}

pub fn tombstone_unused_picture_asset(conn: &Connection, uid: &str, now: i64) -> Result<usize> {
    conn.execute("UPDATE asset SET deleted_at = ?2, updated_at = ?2, rev = rev + 1
                            WHERE uid = ?1 AND kind IN (1, 2) AND ref_count = 0 AND deleted_at IS NULL
                            AND NOT EXISTS (SELECT 1 FROM item_image WHERE (image_uid = ?1 OR thumb_uid = ?1) AND deleted_at IS NULL)", params![uid, now])
}

pub fn remove_picture_link(conn: &Connection, uid: &str) -> Result<usize> {
    conn.execute("DELETE FROM item_image WHERE item_uid = ?1", [uid])
}

pub fn tombstone_item(conn: &Connection, uid: &str, now: i64) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE item SET deleted_at = ?2, updated_at = ?2, rev = rev + 1
         WHERE uid = ?1 AND deleted_at IS NULL",
        params![uid, now],
    )?;
    if changed != 0 {
        super::item::trash::mark(conn, uid, now)?;
    }
    Ok(changed)
}

pub fn is_local_trash(conn: &Connection, uid: &str) -> Result<bool> {
    super::item::trash::is_local_trash(conn, uid)
}

pub fn picture_link_ready(
    conn: &Connection,
    item_uid: &str,
    image_uid: &str,
    thumb_uid: Option<&str>,
) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid=?1 AND kind=3 AND deleted_at IS NULL)
            AND EXISTS(SELECT 1 FROM asset WHERE uid=?2 AND kind=1 AND deleted_at IS NULL)
            AND (?3 IS NULL OR EXISTS(
                SELECT 1 FROM asset WHERE uid=?3 AND kind=2 AND deleted_at IS NULL))",
        params![item_uid, image_uid, thumb_uid],
        |row| row.get(0),
    )
}

pub fn put_picture_link(
    conn: &Connection,
    uid: &str,
    image_uid: &str,
    thumb_uid: Option<&str>,
    now: i64,
) -> Result<usize> {
    conn.execute("INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at) VALUES (?1, ?2, ?3, ?4)
                            ON CONFLICT(item_uid) DO UPDATE SET image_uid = excluded.image_uid, thumb_uid = excluded.thumb_uid,
                              updated_at = excluded.updated_at, rev = item_image.rev + 1, deleted_at = NULL",
                    params![uid, image_uid, thumb_uid, now])
}

pub fn put_category(
    conn: &Connection,
    uid: &str,
    name: &str,
    color: i64,
    sort_order: i64,
    now: i64,
) -> Result<usize> {
    conn.execute(
                "INSERT INTO category(uid, name, color, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(uid) DO UPDATE SET name = excluded.name, color = excluded.color, sort_order = excluded.sort_order,
                     updated_at = excluded.updated_at, rev = category.rev + 1, deleted_at = NULL",
                params![uid, name, color, sort_order, now],
            )
}

pub fn put_note(conn: &Connection, uid: &str, body: &str, now: i64) -> Result<usize> {
    conn.execute(
                    "INSERT INTO item_note(item_uid, body, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(item_uid) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at,
                         rev = item_note.rev + 1, deleted_at = NULL", params![uid, body, now],
                )
}

pub fn put_top(conn: &Connection, uid: &str, topped_at: i64, now: i64) -> Result<usize> {
    conn.execute(
                    "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(item_uid) DO UPDATE SET topped_at = excluded.topped_at, updated_at = excluded.updated_at,
                         rev = item_top.rev + 1, deleted_at = NULL", params![uid, topped_at, now],
                )
}

pub fn merge_picture_card_fields(
    conn: &Connection,
    local_uid: &str,
    paste_count: i64,
    uid: &str,
) -> Result<usize> {
    conn.execute("UPDATE item AS local SET paste_count = MAX(local.paste_count, ?2),
        source_app_id = COALESCE(local.source_app_id, incoming.source_app_id),
        text = CASE WHEN local.text = '' THEN incoming.text ELSE local.text END,
        preview = CASE WHEN local.text = '' THEN incoming.preview ELSE local.preview END,
        text_len = CASE WHEN local.text = '' THEN incoming.text_len ELSE local.text_len END,
        content_hash = CASE WHEN local.text = '' THEN incoming.content_hash ELSE local.content_hash END
        FROM item AS incoming WHERE local.uid = ?1 AND incoming.uid = ?3", params![local_uid, paste_count, uid])
}

pub fn retire_merged_picture(conn: &Connection, uid: &str, now: i64) -> Result<usize> {
    conn.execute(
        "UPDATE item SET deleted_at = ?2 WHERE uid = ?1",
        params![uid, now],
    )
}

pub fn release_picture_references(conn: &Connection, uid: &str, now: i64) -> Result<usize> {
    conn.execute(
        "UPDATE asset SET ref_count = MAX(0, ref_count - 1), updated_at = ?2 WHERE uid IN (
                  SELECT image_uid FROM item_image WHERE item_uid = ?1 AND deleted_at IS NULL UNION
                  SELECT thumb_uid FROM item_image WHERE item_uid = ?1 AND deleted_at IS NULL)",
        params![uid, now],
    )
}

pub fn retain_picture_reference(conn: &Connection, id: &str, kind: i64, now: i64) -> Result<usize> {
    conn.execute(
        "UPDATE asset SET ref_count = ref_count + 1, updated_at = ?3
                WHERE uid = ?1 AND kind = ?2 AND deleted_at IS NULL",
        params![id, kind, now],
    )
}

pub fn set_item_revision(conn: &Connection, uid: &str, rev: i64) -> Result<usize> {
    conn.execute("UPDATE item SET rev = ?2 WHERE uid = ?1", params![uid, rev])
}

pub fn merge_text_card_fields(
    conn: &Connection,
    uid: &str,
    source: Option<i64>,
    paste_count: i64,
) -> Result<usize> {
    conn.execute("UPDATE item SET source_app_id = COALESCE(source_app_id, ?2), paste_count = MAX(paste_count, ?3)
                    WHERE uid = ?1 AND ((source_app_id IS NULL AND ?2 IS NOT NULL) OR paste_count < ?3)",
                    params![uid, source, paste_count])
}

pub struct PictureAsset<'a> {
    pub sha256: &'a str,
    pub kind: i64,
    pub path: &'a str,
    pub mime: &'a str,
    pub width: i64,
    pub height: i64,
    pub bytes: i64,
    pub codec: &'a str,
}

pub fn put_picture_asset(
    conn: &Connection,
    uid: &str,
    asset: PictureAsset<'_>,
    now: i64,
) -> Result<usize> {
    conn.execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, width, height, bytes, codec, ref_count, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?10)
             ON CONFLICT(uid) DO UPDATE SET sha256 = excluded.sha256, rel_path = excluded.rel_path,
               mime = excluded.mime, width = excluded.width, height = excluded.height, bytes = excluded.bytes,
               codec = excluded.codec, updated_at = excluded.updated_at, rev = asset.rev + 1, deleted_at = NULL
             WHERE asset.kind = excluded.kind", params![uid, asset.sha256, asset.kind, asset.path, asset.mime, asset.width, asset.height, asset.bytes, asset.codec, now])
}

pub struct ReceivedItem<'a> {
    pub kind: i64,
    pub text: &'a str,
    pub ts: i64,
    pub pinned: i64,
    pub paste_count: i64,
    pub category_id: Option<i64>,
    pub category_changed: bool,
    pub favorite_changed: bool,
    pub source_app_id: Option<i64>,
}

pub fn put_item(conn: &Connection, uid: &str, item: ReceivedItem<'_>, now: i64) -> Result<usize> {
    conn.execute("INSERT INTO item(uid, kind, text, preview, text_len, content_hash, ts, pinned, paste_count, category_id, updated_at, file_count, source_app_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?15)
                     ON CONFLICT(uid) DO UPDATE SET kind = excluded.kind,
                         text = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.text ELSE excluded.text END,
                         preview = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.preview ELSE excluded.preview END,
                         text_len = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.text_len ELSE excluded.text_len END,
                         content_hash = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.content_hash ELSE excluded.content_hash END,
                         source_app_id = COALESCE(item.source_app_id, excluded.source_app_id), ts = excluded.ts,
                         pinned = CASE WHEN ?14 THEN excluded.pinned ELSE item.pinned END,
                         paste_count = MAX(item.paste_count, excluded.paste_count),
                         category_id = CASE WHEN ?13 THEN excluded.category_id ELSE item.category_id END,
                         updated_at = excluded.updated_at, file_count = excluded.file_count, rev = item.rev + 1, deleted_at = NULL", params![uid, item.kind, item.text, preview(item.text, PREVIEW_CHARS), item.text.chars().count() as i64,
        content_hash(Kind::from_code(item.kind), item.text) as i64, item.ts, item.pinned, item.paste_count, item.category_id, now, 0_i64, item.category_changed, item.favorite_changed, item.source_app_id])
}

pub fn has_live_picture_card(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind = 3 AND deleted_at IS NULL)",
        [uid],
        |r| r.get::<_, bool>(0),
    )
}

pub fn live_item_kind(conn: &Connection, uid: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT kind FROM item WHERE uid = ?1 AND deleted_at IS NULL",
        [uid],
        |r| r.get(0),
    )
    .optional()
}

pub fn item_kind(conn: &Connection, uid: &str) -> Result<Option<i64>> {
    conn.query_row("SELECT kind FROM item WHERE uid = ?1", [uid], |r| r.get(0))
        .optional()
}

pub fn category_id(conn: &Connection, category: &str) -> Result<Option<Option<i64>>> {
    conn.query_row(
        "SELECT CASE WHEN deleted_at IS NULL THEN id END FROM category WHERE uid = ?1",
        [category],
        |r| r.get::<_, Option<i64>>(0),
    )
    .optional()
}

pub fn has_live_item(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND deleted_at IS NULL)",
        [uid],
        |r| r.get(0),
    )
}

pub fn live_picture_asset(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset WHERE uid=?1 AND kind IN (1,2) AND deleted_at IS NULL)",
        [uid],
        |row| row.get(0),
    )
}

pub fn patch_v2_item(
    conn: &Connection,
    uid: &str,
    category: Option<Option<i64>>,
    favorite: Option<i64>,
    source: Option<Option<i64>>,
    at: i64,
) -> Result<()> {
    let exists = conn.execute(
        "UPDATE item SET category_id=CASE WHEN ?2 THEN ?3 ELSE category_id END,
           pinned=COALESCE(?4,pinned),source_app_id=CASE WHEN ?5 THEN ?6 ELSE source_app_id END,
           updated_at=?7 WHERE uid=?1 AND deleted_at IS NULL",
        params![uid, category.is_some(), category.flatten(), favorite, source.is_some(),
            source.flatten(), at],
    )?;
    if exists == 1 { Ok(()) } else { Err(rusqlite::Error::InvalidQuery) }
}

pub fn asset_path_for_hash(conn: &Connection, uid: &str, hash: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT rel_path FROM asset WHERE uid = ?1 AND sha256 = ?2",
        params![uid, hash],
        |r| r.get(0),
    )
    .optional()
}

pub fn is_attachment_card(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind IN (3, 4))",
        [uid],
        |row| row.get::<_, bool>(0),
    )
}

pub fn picture_asset(
    conn: &Connection,
    uid: &str,
    kind: i64,
) -> Result<Option<(String, i64, String, String)>> {
    conn.query_row(
            "SELECT sha256, bytes, mime, rel_path FROM asset WHERE uid = ?1 AND kind = ?2 AND deleted_at IS NULL",
            params![uid, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).optional()
}

pub fn text_card_revision(
    conn: &Connection,
    uid: &str,
) -> Result<Option<(i64, i64, String, bool)>> {
    conn.query_row(
        "SELECT kind, rev, text, deleted_at IS NOT NULL FROM item WHERE uid = ?1",
        [uid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .optional()
}

pub fn same_live_text_card(
    conn: &Connection,
    kind: i64,
    fingerprint: i64,
    text: &str,
) -> Result<Option<String>> {
    conn.query_row(
                "SELECT uid FROM item WHERE kind = ?1 AND content_hash = ?2 AND text = ?3 AND deleted_at IS NULL
                 ORDER BY id LIMIT 1",
                params![kind, fingerprint, text], |r| r.get(0),
            ).optional()
}

pub enum RelatedRecord {
    Category,
    Note,
    Top,
}

pub fn tombstone_related(
    conn: &Connection,
    record: RelatedRecord,
    uid: &str,
    now: i64,
) -> Result<usize> {
    let (table, key) = match record {
        RelatedRecord::Category => ("category", "uid"),
        RelatedRecord::Note => ("item_note", "item_uid"),
        RelatedRecord::Top => ("item_top", "item_uid"),
    };
    conn.execute(&format!("UPDATE {table} SET deleted_at = ?2, updated_at = ?2, rev = rev + 1 WHERE {key} = ?1 AND deleted_at IS NULL"), params![uid, now])
}

pub fn pending_settings(conn: &Connection) -> Result<Option<(String, i64)>> {
    conn.query_row(
        "SELECT value, updated_at FROM meta WHERE key = 'sync_pending_settings'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()
}

pub fn save_pending_settings(conn: &Connection, payload: &str, now: i64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value, updated_at) VALUES ('sync_pending_settings', ?1, ?2)",
        params![payload, now],
    )?;
    Ok(())
}

pub fn clear_pending_settings(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM meta WHERE key = 'sync_pending_settings'", [])?;
    Ok(())
}

pub fn set_attachment_scope(conn: &Connection, enabled: bool) -> Result<()> {
    if enabled {
        conn.execute("DELETE FROM meta WHERE key = 'sync_attachments_off'", [])?;
    } else {
        conn.execute_batch(&format!(
            "SAVEPOINT attachment_scope;
             INSERT OR IGNORE INTO meta VALUES('sync_attachments_off', '1', 0);
             INSERT OR IGNORE INTO meta(key, value, updated_at)
             SELECT 'sync_private_attachment:' || uid, '1', 0 FROM item
             WHERE kind = 3 AND NOT ({JOURNAL_ACTIVE});
             RELEASE attachment_scope;"
        ))
        .inspect_err(|_| {
            let _ = conn.execute_batch("ROLLBACK TO attachment_scope; RELEASE attachment_scope;");
        })?;
    }
    Ok(())
}

pub fn set_notes_scope(conn: &Connection, enabled: bool) -> Result<()> {
    if enabled {
        conn.execute(
            "DELETE FROM meta WHERE key = 'sync_notes_categories_off'",
            [],
        )?;
    } else {
        conn.execute_batch(
            "INSERT OR IGNORE INTO meta VALUES
            ('sync_notes_categories_off', '1', 0), ('sync_notes_categories_skip_seed', '1', 0);",
        )?;
    }
    Ok(())
}

pub fn set_pins_scope(conn: &Connection, enabled: bool) -> Result<()> {
    if enabled {
        conn.execute("DELETE FROM meta WHERE key = 'sync_pins_favorites_off'", [])?;
    } else {
        conn.execute_batch(
            "INSERT OR IGNORE INTO meta VALUES
            ('sync_pins_favorites_off', '1', 0), ('sync_pins_favorites_skip_seed', '1', 0);",
        )?;
    }
    Ok(())
}

pub fn set_source_scope(conn: &Connection, scope: &crate::settings::SyncSettings) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value, updated_at)
        VALUES ('sync_publish_source', ?1, 0), ('sync_publish_source_icons', ?2, 0)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (
            i64::from(scope.publish_source),
            i64::from(scope.publish_source_icons),
        ),
    )?;
    Ok(())
}

pub fn mark_settings_scope_boundary(conn: &Connection) -> Result<()> {
    if !has_legacy(conn)? { return Ok(()); }
    conn.execute(
        "INSERT INTO meta(key, value, updated_at)
         VALUES('sync_settings_scope_boundary', (SELECT COALESCE(MAX(seq), 0) FROM sync_change), 0)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [],
    )?;
    Ok(())
}

pub fn can_publish_attachments(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT {ATTACHMENTS_ON}"), [], |row| row.get(0))
}

pub fn has_legacy(conn: &Connection) -> Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name='sync_change' AND type='table')", [], |r| r.get(0))
}

pub(super) fn latest_local_sync_seq(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(origin_seq), 0) FROM sync_field_change
         WHERE origin_device = (SELECT value FROM meta WHERE key = 'device_id')",
        [],
        |row| row.get(0),
    )
}

pub fn local_sync_stream(conn: &Connection) -> Result<String> {
    conn.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| {
        r.get(0)
    })
}

pub fn enable_journal(conn: &Connection) -> Result<bool> {
    Ok(conn.execute(
        "INSERT INTO meta(key, value, updated_at) VALUES('sync_journal_active', '1', 0)
         ON CONFLICT(key) DO UPDATE SET value = '1' WHERE value <> '1'",
        [],
    )? != 0)
}

pub fn remember_legacy_file(conn: &Connection, uid: &str) -> Result<usize> {
    conn.execute("INSERT OR IGNORE INTO meta(key, value, updated_at) VALUES('sync_legacy_file:' || ?1, '1', 0)", [uid])
}

pub fn duplicate_picture_uids(conn: &Connection) -> Result<Vec<String>> {
    let mut read = conn.prepare(
        "WITH pictures AS MATERIALIZED (
            SELECT i.uid, i.id, asset.sha256 FROM item i
            JOIN item_image im ON im.item_uid = i.uid AND im.deleted_at IS NULL
            JOIN asset ON asset.uid = im.image_uid AND asset.kind = 1 AND asset.deleted_at IS NULL
            WHERE i.kind = 3 AND i.deleted_at IS NULL
         ) SELECT uid FROM pictures WHERE sha256 IN (
             SELECT sha256 FROM pictures GROUP BY sha256 HAVING COUNT(*) > 1
         ) ORDER BY id",
    )?;
    read.query_map([], |r| r.get(0))?.collect()
}

pub fn journal_device(conn: &Connection) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = 'device_id' AND EXISTS(
            SELECT 1 FROM meta WHERE key = 'sync_journal_active' AND value = '1')",
        [],
        |r| r.get(0),
    )
    .optional()
}

pub fn journal_active(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT {JOURNAL_ACTIVE}"), [], |r| r.get(0))
}

pub struct TextCardForSend {
    pub uid: String,
    pub kind: i64,
    pub text: String,
    pub content_hash: Option<i64>,
    pub rev: Option<i64>,
    pub source: Option<String>,
    pub paste_count: Option<i64>,
}

pub fn text_card_for_send(conn: &Connection, id: i64, limit: i64) -> Result<TextCardForSend> {
    conn.prepare_cached(&format!("SELECT i.uid, i.kind, i.text, i.content_hash, i.rev,
                    CASE WHEN {} THEN (SELECT name FROM source_app WHERE id = i.source_app_id AND deleted_at IS NULL
                       AND length(trim(name)) BETWEEN 1 AND 255 AND instr(name, '/') = 0
                       AND instr(name, char(92)) = 0 AND instr(name, char(0)) = 0) END, i.paste_count
             FROM item i WHERE i.id = ?1 AND i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 2 AND octet_length(i.text) <= ?2", SOURCE_ON))?.query_row(params![id, limit], |r| Ok(TextCardForSend {
        uid: r.get(0)?, kind: r.get(1)?, text: r.get(2)?, content_hash: r.get(3)?, rev: r.get(4)?, source: r.get(5)?, paste_count: r.get(6)?,
    }))
}

pub fn matching_item_seed(
    conn: &Connection,
    kind: i64,
    text: &str,
    uid: &str,
    origin: &str,
) -> Result<Option<(String, String)>> {
    let mut statement = conn.prepare(
        "SELECT card.uid, seed.change_id FROM sync_change AS seed
         JOIN item AS card ON card.uid = seed.uid
         WHERE seed.entity = 'item' AND seed.op = 'put' AND seed.parent_change_id IS NULL
           AND seed.payload ->> '$.kind' = ?1
           AND substr(seed.payload ->> '$.text', 1, 128) = substr(?2, 1, 128)
           AND seed.payload ->> '$.text' = ?2 COLLATE BINARY
           AND card.deleted_at IS NULL AND card.kind BETWEEN 0 AND 2
           AND card.uid NOT LIKE 'both-%'
           AND NOT EXISTS (SELECT 1 FROM sync_change own
               WHERE own.entity = 'item' AND own.uid = ?3)
           AND NOT EXISTS (SELECT 1 FROM item WHERE uid = ?3)
           AND NOT EXISTS (SELECT 1 FROM sync_change other
               WHERE other.entity = 'item' AND other.parent_change_id IS NULL AND other.origin_device = ?4
                 AND (other.uid = card.uid OR other.uid IN (
                     SELECT remote_uid FROM sync_card_alias WHERE local_uid = card.uid)))
         LIMIT 2",
    )?;
    let mut rows = statement.query(params![kind, text, uid, origin])?;
    let first = rows
        .next()?
        .map(|row| Ok::<_, rusqlite::Error>((row.get(0)?, row.get(1)?)))
        .transpose()?;
    Ok(if rows.next()?.is_some() { None } else { first })
}

pub struct ImportedPicture {
    pub card: String,
    pub link: String,
    pub origin: String,
    pub paste_count: i64,
    pub sha: String,
}

pub fn imported_picture(
    conn: &Connection,
    uid: &str,
    local_device: &str,
) -> Result<Option<ImportedPicture>> {
    conn.query_row(
        "SELECT card.change_id, pic.change_id, card.origin_device, i.paste_count, asset.sha256
         FROM item i JOIN item_image im ON im.item_uid = i.uid AND im.deleted_at IS NULL
         JOIN asset ON asset.uid = im.image_uid AND asset.kind = 1 AND asset.deleted_at IS NULL
         JOIN sync_change card ON card.uid = i.uid AND card.entity = 'item'
         JOIN sync_change pic ON pic.uid = i.uid AND pic.entity = 'image'
         WHERE i.uid = ?1 AND i.kind = 3 AND i.deleted_at IS NULL AND i.uid NOT LIKE 'both-%'
           AND card.op = 'put' AND card.parent_change_id IS NULL AND card.origin_device <> ?2
           AND card.payload ->> '$.kind' = 3
           AND NOT EXISTS(SELECT 1 FROM item_file WHERE item_uid = i.uid)
           AND pic.op = 'put' AND pic.parent_change_id IS NULL AND pic.origin_device = card.origin_device
           AND NOT EXISTS(SELECT 1 FROM sync_change other WHERE other.uid = i.uid
               AND other.entity IN ('item', 'image', 'note', 'top', 'paste')
               AND other.change_id NOT IN (card.change_id, pic.change_id))
           AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = i.uid AND entity IN ('item', 'image', 'note', 'top', 'paste'))
           AND NOT EXISTS(SELECT 1 FROM sync_card_alias WHERE remote_uid = i.uid OR local_uid = i.uid)
           AND NOT EXISTS(SELECT 1 FROM item_note WHERE item_uid = i.uid)
           AND NOT EXISTS(SELECT 1 FROM item_top WHERE item_uid = i.uid)
           AND i.last_pasted_at IS NULL
           AND (SELECT name FROM source_app WHERE id = i.source_app_id) IS (card.payload ->> '$.source.name')
           AND i.text IS (card.payload ->> '$.text')
           AND i.pinned IS (card.payload ->> '$.pinned')
           AND (SELECT uid FROM category WHERE id = i.category_id) IS (card.payload ->> '$.category_uid')
           AND im.image_uid IS (pic.payload ->> '$.image_uid')
           AND im.thumb_uid IS (pic.payload ->> '$.thumb_uid')
           AND asset.sha256 IS (SELECT payload ->> '$.sha256' FROM sync_change
               WHERE entity = 'asset' AND uid = asset.uid AND op = 'put' AND seq < pic.seq
               ORDER BY seq DESC LIMIT 1)",
        params![uid, local_device],
        |row| Ok(ImportedPicture { card: row.get(0)?, link: row.get(1)?, origin: row.get(2)?, paste_count: row.get(3)?, sha: row.get(4)? }),
    ).optional()
}

pub fn matching_picture(
    conn: &Connection,
    sha: &str,
    local_device: &str,
    origin: &str,
) -> Result<Option<(String, String, String)>> {
    let mut candidates = conn.prepare(
        "SELECT i.uid, card.change_id, pic.change_id
         FROM asset JOIN item_image im ON im.image_uid = asset.uid AND im.deleted_at IS NULL
         JOIN item i ON i.uid = im.item_uid
         JOIN sync_change card ON card.uid = i.uid AND card.entity = 'item'
         JOIN sync_change pic ON pic.uid = i.uid AND pic.entity = 'image'
         WHERE asset.kind = 1 AND asset.sha256 = ?1 AND asset.deleted_at IS NULL
           AND i.kind = 3 AND i.deleted_at IS NULL AND i.uid NOT LIKE 'both-%'
           AND card.origin_device = ?2 AND card.op = 'put' AND card.parent_change_id IS NULL
           AND card.payload ->> '$.kind' = 3
           AND pic.origin_device = ?2 AND pic.op = 'put' AND pic.parent_change_id IS NULL
           AND im.image_uid IS (pic.payload ->> '$.image_uid')
           AND asset.sha256 IS (SELECT payload ->> '$.sha256' FROM sync_change
               WHERE entity = 'asset' AND uid = asset.uid AND op = 'put' AND seq < pic.seq
               ORDER BY seq DESC LIMIT 1)
           AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = i.uid AND entity = 'image' AND resolved_at IS NULL)
           AND NOT EXISTS(SELECT 1 FROM sync_card_alias alias
               JOIN sync_change other ON other.uid = alias.remote_uid AND other.entity = 'item'
               WHERE alias.local_uid = i.uid AND other.origin_device = ?3 AND other.parent_change_id IS NULL)
         LIMIT 2",
    )?;
    let mut rows = candidates.query(params![sha, local_device, origin])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let (local_uid, local_card, local_pic): (String, String, String) =
        (row.get(0)?, row.get(1)?, row.get(2)?);
    if rows.next()?.is_some() {
        return Ok(None);
    }
    Ok(Some((local_uid, local_card, local_pic)))
}

pub fn is_legacy_file(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_legacy_file:' || ?1)
             OR EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind = 4)
             OR EXISTS(SELECT 1 FROM sync_change WHERE entity = 'item' AND uid = ?1 AND op = 'put'
                AND CASE WHEN json_valid(payload) THEN COALESCE(payload ->> '$.value', payload) ->> '$.kind' = 4 END)",
        [uid],
        |r| r.get(0),
    )
}

/// 仅无正文历史、单向指到现存卡片的手动映射可以原样接续。
pub fn ambiguous_identity(conn: &Connection) -> Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM sync_card_equivalent e
        WHERE NOT EXISTS(SELECT 1 FROM sync_change x JOIN sync_change y ON y.change_id=e.same_as
          JOIN sync_card_alias a ON a.remote_uid=x.uid AND a.local_uid=y.uid
          WHERE x.change_id=e.change_id AND x.entity='item' AND y.entity=x.entity
            AND x.op='put' AND y.op='put' AND x.parent_change_id IS NULL AND y.parent_change_id IS NULL
            AND x.payload=y.payload AND json_valid(x.payload)))
        OR EXISTS(SELECT 1 FROM sync_card_alias a WHERE
            NOT EXISTS(SELECT 1 FROM item WHERE uid=a.local_uid AND deleted_at IS NULL)
            OR EXISTS(SELECT 1 FROM item WHERE uid=a.remote_uid)
            OR EXISTS(SELECT 1 FROM sync_change x WHERE uid=a.remote_uid AND NOT EXISTS(SELECT 1 FROM sync_card_equivalent e WHERE e.change_id=x.change_id))
            OR EXISTS(SELECT 1 FROM sync_entity_head WHERE uid=a.remote_uid)
            OR EXISTS(SELECT 1 FROM manual_card_identity m WHERE m.remote_uid=a.remote_uid AND m.local_uid<>a.local_uid))", [], |row| row.get(0))
}

pub fn identity_table(conn: &Connection) -> Result<&'static str> {
    Ok(if has_legacy(conn)? { "sync_card_alias" } else { "manual_card_identity" })
}

pub fn has_item_history(conn: &Connection, uid: &str) -> Result<bool> {
    if !has_legacy(conn)? {
        return conn.query_row("SELECT EXISTS(SELECT 1 FROM item WHERE uid=?1 UNION ALL
            SELECT 1 FROM sync_entity_head WHERE entity='item' AND uid=?1)", [uid], |r| r.get(0));
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 UNION ALL
          SELECT 1 FROM sync_change WHERE entity = 'item' AND uid = ?1)",
        [uid],
        |r| r.get(0),
    )
}

pub fn dav_card_sequence(conn: &Connection, id: u64) -> Result<Option<i64>> {
    conn.query_row(
        &format!(
            "SELECT CASE WHEN i.kind = 3 THEN MAX(card.seq, pic.seq) ELSE card.seq END
             FROM item i
             JOIN sync_change card ON card.seq = (SELECT ch.seq FROM sync_change ch
                 WHERE entity = 'item' AND {} ORDER BY ch.seq DESC LIMIT 1)
             LEFT JOIN sync_change pic ON i.kind = 3 AND pic.seq = (SELECT ch.seq FROM sync_change ch
                 WHERE entity = 'image' AND {} ORDER BY ch.seq DESC LIMIT 1)
             WHERE i.id = ?1 AND i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 3
                 AND card.op = 'put' AND (i.kind <> 3 OR pic.op = 'put')",
            head_filter("item", "i.uid"), head_filter("image", "i.uid")
        ),
        [id as i64],
        |row| row.get(0),
    ).optional()
}

pub fn dav_card_sendable(conn: &Connection, id: u64) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM item i WHERE i.id = ?1 AND i.deleted_at IS NULL
            AND (i.kind BETWEEN 0 AND 2 OR (i.kind = 3 AND EXISTS(
                SELECT 1 FROM item_image img
                JOIN asset a ON a.uid = img.image_uid AND a.kind = 1 AND a.deleted_at IS NULL
                WHERE img.item_uid = i.uid AND img.deleted_at IS NULL
                  AND (img.thumb_uid IS NULL OR EXISTS(SELECT 1 FROM asset thumb
                    WHERE thumb.uid = img.thumb_uid AND thumb.kind = 2 AND thumb.deleted_at IS NULL))
            ))))",
        [id as i64], |row| row.get(0),
    )
}

pub fn snapshots_sql(manual: bool) -> String {
    snapshots_with_groups(manual, false)
}

pub fn reseed_snapshots_sql() -> String {
    snapshots_with_groups(false, true)
}

fn snapshots_with_groups(manual: bool, full: bool) -> String {
    let (notes, pins, attachments) = if full { ("1", "1", "1") }
        else { (SEED_NOTES, SEED_PINS, ATTACHMENTS_ON) };
    let seed_card = |uid: &str| {
        format!(
            "({attachments} AND NOT EXISTS(
        SELECT 1 FROM meta WHERE key = 'sync_private_attachment:' || {uid}))"
        )
    };
    ENTITIES.iter().filter_map(|(table, entity, uid, _, columns)| {
        let payload = if *entity == "item" {
            let category = if manual {
                let head = head_filter("category", "c.uid");
                format!("CASE WHEN {notes} THEN (SELECT c.uid FROM category c
                    WHERE c.id = src.category_id AND c.deleted_at IS NULL AND 'put' = (
                        SELECT ch.op FROM sync_change ch WHERE ch.entity = 'category' AND {head}
                        ORDER BY ch.seq DESC LIMIT 1)) END")
            } else {
                format!("CASE WHEN {notes} THEN
                    (SELECT uid FROM category WHERE id = src.category_id AND deleted_at IS NULL) END")
            };
            item_snapshot(columns, "src", &category,
                &format!("CASE WHEN {pins} THEN src.pinned ELSE 0 END"))
        } else { snapshot(columns, "src") };
        let scope_filter = match *entity {
            "category" | "note" => format!("AND {notes}"),
            "top" => format!("AND {pins}"),
            _ => String::new(),
        };
        let visible = seed_card("card.uid");
        let filter = if manual {
            let filter = match *entity {
                "item" => "AND src.id = ?2",
                "image" => "AND src.item_uid = (SELECT uid FROM item WHERE id = ?2)",
                "asset" => "AND src.kind IN (1, 2) AND EXISTS(SELECT 1 FROM item_image img
                    JOIN item card ON card.uid = img.item_uid WHERE card.id = ?2
                    AND img.deleted_at IS NULL AND src.uid IN (img.image_uid, img.thumb_uid))",
                _ => return None,
            };
            let head = head_filter(entity, &format!("src.{uid}"));
            format!("{filter} AND NOT EXISTS(SELECT 1 FROM sync_change ch WHERE ch.entity = '{entity}' AND {head})")
        } else {
            match *entity {
                "item" => format!("AND src.kind <> 4 AND (src.kind <> 3 OR {})", seed_card("src.uid")),
                "asset" => format!("AND src.kind <> 0 AND EXISTS(SELECT 1 FROM item_image AS img
                    JOIN item AS card ON card.uid = img.item_uid WHERE card.deleted_at IS NULL
                    AND img.deleted_at IS NULL AND src.uid IN (img.image_uid, img.thumb_uid) AND {visible})"),
                "image" | "note" | "top" => format!("AND NOT EXISTS(SELECT 1 FROM item AS card
                    WHERE card.uid = src.item_uid AND (card.kind = 4 OR (card.kind = 3 AND NOT {visible})))"),
                _ => String::new(),
            }
        };
        let active = format!("SELECT '{entity}', src.{uid}, src.rev, {payload} FROM {table} AS src WHERE src.deleted_at IS NULL {filter} {scope_filter}");
        if !full { return Some(active); }
        // 仅补记 v1 已有的实体删除，避免将从未同步的本地实体暴露到旧协议。
        let deleted = format!("SELECT '{entity}', src.{uid}, src.rev, NULL, 'del' FROM {table} AS src
            WHERE src.deleted_at IS NOT NULL AND 'put' = (SELECT old.op FROM sync_change AS old
                WHERE old.entity = '{entity}' AND old.uid = src.{uid} ORDER BY old.seq DESC LIMIT 1)");
        Some(format!("SELECT *, 'put' FROM ({active}) UNION ALL {deleted}"))
    }).collect::<Vec<_>>().join(" UNION ALL ")
}

const DAV_SENDABLE: &str = "change.entity NOT IN ('item', 'note', 'top', 'paste') OR (
                NOT EXISTS (SELECT 1 FROM item WHERE uid = change.uid AND kind = 4)
                AND NOT EXISTS (SELECT 1 FROM sync_change AS card
                    WHERE card.entity = 'item' AND card.uid = change.uid AND card.op = 'put'
                    AND CASE WHEN json_valid(card.payload) THEN
                        COALESCE(card.payload ->> '$.value', card.payload) ->> '$.kind' = 4 END)
            )";

pub fn dav_pending_rows(conn: &Connection, after: i64, limit: usize) -> Result<(usize, Vec<(String, String, String)>)> {
    let sql = format!("SELECT count(*) OVER (), change.entity, change.uid, change.op
        FROM sync_change AS change WHERE seq > ?1 AND ({DAV_SENDABLE}) ORDER BY seq LIMIT ?2");
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query(params![after, limit as i64])?;
    let mut count = 0;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        count = row.get::<_, i64>(0)? as usize;
        result.push((row.get(1)?, row.get(2)?, row.get(3)?));
    }
    Ok((count, result))
}

pub fn read_change_with_file_filter<T>(
    conn: &Connection,
    after: i64,
    max_payload: usize,
    exclude_files: bool,
    map: impl FnOnce(&rusqlite::Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    conn.query_row(&format!("SELECT seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at,
            CASE WHEN octet_length(payload) <= ?2 THEN payload ELSE NULL END,
            COALESCE(octet_length(payload) > ?2, 0)
         FROM sync_change AS change WHERE seq > ?1
            AND (NOT ?3 OR ({DAV_SENDABLE})) ORDER BY seq LIMIT 1"), params![after, i64::try_from(max_payload).unwrap_or(i64::MAX), exclude_files], map).optional()
}

pub fn has_settings_scope_boundary(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_settings_scope_boundary')",
        [],
        |r| r.get(0),
    )
}

pub fn prepare_settings_head(conn: &Connection) -> Result<rusqlite::CachedStatement<'_>> {
    conn.prepare_cached("SELECT COALESCE(CASE WHEN payload ->> '$.other_parent' IS NOT NULL THEN payload ->> '$.value' END, payload)
         FROM sync_change WHERE entity = 'setting' AND uid = ?1
            AND seq > COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'sync_settings_scope_boundary'), 0)
         ORDER BY seq DESC LIMIT 1")
}

pub fn dav_sync_state(conn: &Connection, root: &str) -> Result<(i64, i64, String, String)> {
    if !has_legacy(conn)? {
        return conn.query_row("SELECT d.id, 0, m.value, d.direction FROM sync_device d JOIN meta m ON m.key='device_id' WHERE d.kind='webdav' AND d.device_uid=?1 AND d.enabled=1 AND d.direction IN ('both','push','pull')", [root], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)));
    }
    conn.query_row(
        "SELECT d.id, COALESCE(c.push_seq, 0), m.value, d.direction
         FROM sync_device d JOIN meta m ON m.key = 'device_id'
                 LEFT JOIN sync_cursor c ON c.device_row = d.id
         WHERE d.kind = 'webdav' AND d.device_uid = ?1 AND d.enabled = 1 AND d.direction IN ('both', 'push', 'pull')",
        [root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

pub fn notes_scope_enabled(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT {NOTES_ON}"), [], |r| r.get(0))
}

pub fn pins_scope_enabled(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT {PINS_ON}"), [], |r| r.get(0))
}

/// 设置页只展示旧事件标识。
pub fn pending_archive(conn:&Connection)->Result<Option<(String,String,String,String)>> {
    conn.query_row("SELECT key,value->>'$.entity',value->>'$.op',value->>'$.uid'
        FROM meta WHERE key GLOB 'sync_v2_review_pending:*' ORDER BY CASE value->>'$.entity' WHEN 'category' THEN 0 WHEN 'asset' THEN 1 WHEN 'item' THEN 2 WHEN 'image' THEN 3 ELSE 4 END,updated_at,value->>'$.seq',key LIMIT 1",[],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()
}

/// 保留原始事件用于跨根去重，不改动业务数据。
pub fn preserve_archive(conn:&Connection,key:&str)->Result<bool>{
    Ok(conn.execute("UPDATE meta SET key='sync_v2_review_saved:'||(value->>'$.change_id')
        WHERE key=?1 AND key='sync_v2_review_pending:'||(value->>'$.change_id')",[key])?==1)
}
