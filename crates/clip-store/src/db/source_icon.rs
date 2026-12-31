//! 图标覆盖引用与应用默认图标相互独立。
use rusqlite::{Connection, OptionalExtension, Result, params};
use std::collections::HashMap;

pub(super) fn install(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("source_icon.sql"))?;
    let enabled = format!(
        "({}) AND ({}) AND EXISTS(SELECT 1 FROM sync_cutover WHERE state='active')
         AND NOT EXISTS(SELECT 1 FROM sync_applying)",
        super::journal::SOURCE_ON,
        super::journal::SOURCE_ICON_ON,
    );
    for (event, card, old, new) in [
        ("INSERT", "NEW.item_uid", "app.icon_uid", "NEW.icon_uid"),
        ("UPDATE", "NEW.item_uid", "OLD.icon_uid", "NEW.icon_uid"),
        ("DELETE", "OLD.item_uid", "OLD.icon_uid", "app.icon_uid"),
    ] {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER source_icon_v2_{event} AFTER {event} ON main.item_source_icon
             WHEN {enabled} AND NOT EXISTS(SELECT 1 FROM source_icon_reset)
             BEGIN
               {}
             END;",
            emit(&format!("i.uid={card}"), old, new),
        ))?;
    }
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER source_icon_v2_default AFTER UPDATE OF icon_uid ON main.source_app
         WHEN {enabled} AND OLD.icon_uid IS NOT NEW.icon_uid
         BEGIN
           {}
         END;",
        emit(
            "i.source_app_id=NEW.id AND NOT EXISTS(SELECT 1 FROM item_source_icon ov WHERE ov.item_uid=i.uid)",
            "OLD.icon_uid", "NEW.icon_uid"
        ),
    ))
}

fn emit(cards: &str, before: &str, after: &str) -> String {
    let image = |uid: &str| {
        format!(
            "(SELECT sync_icon(rel_path,sha256) FROM asset WHERE uid={uid}
          AND kind=0 AND deleted_at IS NULL)"
        )
    };
    let old = image(before);
    let new = image(after);
    format!(
        "INSERT INTO sync_v2_emit(entity,uid,op,rev,fields)
         SELECT 'item',i.uid,'put',i.rev,json_object('item.source_icon',json_object('icon',{new}))
         FROM item i JOIN source_app app ON app.id=i.source_app_id AND app.deleted_at IS NULL
         JOIN sync_entity_head head ON head.entity='item' AND head.uid=i.uid
         WHERE {cards} AND i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 3
           AND (i.kind<>3 OR {}) AND {old} IS NOT {new} ORDER BY i.uid;",
        super::journal::ATTACHMENTS_ON,
    )
}

pub(super) fn overrides(conn: &Connection) -> Result<HashMap<String, Option<String>>> {
    conn.prepare_cached("SELECT item_uid, icon_uid FROM item_source_icon")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

pub(super) fn snapshot(card: &str, base: &str) -> String {
    format!(
        "CASE WHEN {} AND json_type({base},'$.source')='object'
         AND EXISTS(SELECT 1 FROM item_source_icon WHERE item_uid={card})
         THEN json_set({base},'$.source.icon',(
             SELECT sync_icon(a.rel_path,a.sha256) FROM item_source_icon ov
             JOIN asset a ON a.uid=ov.icon_uid AND a.kind=0 AND a.deleted_at IS NULL
             WHERE ov.item_uid={card}))
         ELSE {base} END",
        super::journal::SOURCE_ICON_ON,
    )
}

/// 冻结取业务有效值，不受发送开关或此前路径过滤影响。
pub fn snapshot_rows(conn: &Connection) -> Result<Vec<(String, Option<String>, Option<String>)>> {
    conn.prepare_cached(
        "WITH effective AS (
           SELECT i.uid, ov.item_uid IS NOT NULL AS overridden,
                  CASE WHEN ov.item_uid IS NULL THEN app.icon_uid ELSE ov.icon_uid END AS icon_uid
           FROM item i JOIN source_app app ON app.id=i.source_app_id AND app.deleted_at IS NULL
           LEFT JOIN item_source_icon ov ON ov.item_uid=i.uid
           WHERE i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 3
         )
         SELECT e.uid, e.icon_uid, sync_icon(a.rel_path,a.sha256)
         FROM effective e LEFT JOIN asset a ON a.uid=e.icon_uid AND a.kind=0 AND a.deleted_at IS NULL
         WHERE e.overridden OR e.icon_uid IS NOT NULL ORDER BY e.uid",
    )?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
    .collect()
}

pub fn set_received(conn: &Connection, item: &str, icon: Option<&str>) -> Result<()> {
    let inherited = conn
        .query_row(
            "SELECT COALESCE(
                 (SELECT sha256 FROM asset WHERE uid=app.icon_uid AND kind=0 AND deleted_at IS NULL)
                 = (SELECT sha256 FROM asset WHERE uid=?2 AND kind=0 AND deleted_at IS NULL),
                 0
             ) AND NOT EXISTS(
              SELECT 1 FROM item_source_icon WHERE item_uid=?1)
         FROM item i JOIN source_app app ON app.id=i.source_app_id AND app.deleted_at IS NULL
         WHERE i.uid=?1 AND i.deleted_at IS NULL",
            params![item, icon],
            |row| row.get::<_, bool>(0),
        )
        .optional()?
        .ok_or(rusqlite::Error::InvalidQuery)?;
    if icon.is_some() && inherited {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO item_source_icon(item_uid,icon_uid,updated_at) VALUES(?1,?2,?3)
         ON CONFLICT(item_uid) DO UPDATE SET icon_uid=excluded.icon_uid,updated_at=excluded.updated_at
         WHERE item_source_icon.icon_uid IS NOT excluded.icon_uid",
        params![item, icon, super::now_ms()],
    )?;
    Ok(())
}

pub fn shared_default(conn: &Connection, item: &str) -> Result<Option<String>> {
    let (uid, encoded): (Option<String>, Option<String>) = conn.query_row(
        "SELECT app.icon_uid,sync_icon(a.rel_path,a.sha256)
         FROM item i JOIN source_app app ON app.id=i.source_app_id AND app.deleted_at IS NULL
         LEFT JOIN asset a ON a.uid=app.icon_uid AND a.kind=0 AND a.deleted_at IS NULL
         WHERE i.uid=?1 AND i.deleted_at IS NULL",
        [item],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if uid.is_some() && encoded.is_none() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(encoded)
}

pub fn inherit(conn: &Connection, item: &str) -> Result<()> {
    conn.execute("DELETE FROM item_source_icon WHERE item_uid=?1", [item])?;
    Ok(())
}
