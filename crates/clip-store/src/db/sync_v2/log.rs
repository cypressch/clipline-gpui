//! v2 入站日志和当前头，线上的字段值与本地业务映射分开处理。
use rusqlite::{Connection, OptionalExtension, Result, Transaction, params};

pub struct Record<'a> {
    pub id: &'a str,
    pub header: &'a str,
    pub entity: &'a str,
    pub uid: &'a str,
    pub parent: Option<&'a str>,
    pub other_parent: Option<&'a str>,
    pub image_head: Option<&'a str>,
}

pub enum Head {
    Existing,
    Apply,
    RetainOnly,
}

pub fn cursor(conn: &Connection, lane: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT cursor FROM sync_field_cursor WHERE lane=?1",
            [lane],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

pub fn latest_seq(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM sync_field_change",
        [],
        |row| row.get(0),
    )
}

pub fn seq_floor(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name='sync_field_change'),0)",
        [], |row| row.get(0),
    )
}

pub fn field_seen(conn: &Connection, root: &str, change: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_field_dav_seen WHERE root=?1 AND change_id=?2)",
        params![root, change], |row| row.get(0),
    )
}

pub fn remember_field_seen(tx: &Transaction<'_>, root: &str, change: &str) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO sync_field_dav_seen(root,change_id) VALUES(?1,?2)",
        params![root, change],
    )?;
    Ok(())
}

pub fn next(conn: &Connection, after: i64) -> Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT seq,header FROM sync_field_change WHERE seq>?1 ORDER BY seq LIMIT 1",
        [after],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

pub fn fields(conn: &Connection, id: &str) -> Result<Vec<(String, String)>> {
    conn.prepare_cached(
        "SELECT family,payload FROM sync_field WHERE change_id=?1 ORDER BY family",
    )?
    .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

pub fn item_head_is_deleted(conn: &Connection, uid: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM sync_entity_head h JOIN sync_field_change c USING(change_id)
             WHERE h.entity='item' AND h.uid=?1 AND json_extract(c.header,'$.op')='del'
         )",
        [uid],
        |row| row.get(0),
    )
}

pub fn header(conn: &Connection, id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT header FROM sync_field_change WHERE change_id=?1",
        [id],
        |row| row.get(0),
    )
    .optional()
}

pub fn skipped(conn: &Connection, id: &str) -> Result<Vec<String>> {
    conn.prepare_cached("SELECT family FROM sync_scope_skip WHERE change_id=?1")?
        .query_map([id], |row| row.get(0))?
        .collect()
}

pub(in crate::db) const LAST_FIELD_SKIPPED_SQL: &str =
    "SELECT EXISTS(SELECT 1 FROM sync_scope_skip s
      WHERE s.change_id=c.change_id AND s.family=?3)
     FROM sync_field_change c
     WHERE c.entity=?1 AND c.uid=?2
       AND (c.op='del'
         OR EXISTS(SELECT 1 FROM json_each(c.header,'$.fields_present') f WHERE f.value=?3))
     ORDER BY c.seq DESC LIMIT 1";

pub fn last_field_skipped(
    conn: &Connection,
    entity: &str,
    uid: &str,
    family: &str,
) -> Result<bool> {
    Ok(conn
        .query_row(
            LAST_FIELD_SKIPPED_SQL,
            params![entity, uid, family],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

pub fn check_active(conn: &Connection) -> Result<()> {
    if active(conn)? {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}

pub fn active(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_cutover WHERE state='active')",
        [],
        |row| row.get(0),
    )
}

pub fn field_blockers(conn: &Connection) -> Result<(u64, bool)> {
    if !super::super::sync_records::has_legacy(conn)? {
        return conn.query_row("SELECT count(*), EXISTS(SELECT 1 FROM meta WHERE key GLOB 'sync_v2_lan_batch:*') FROM sync_field_conflict WHERE resolved_by IS NULL", [], |r| Ok((r.get::<_,i64>(0)? as u64,r.get(1)?)));
    }
    conn.query_row(
        "SELECT (SELECT count(*) FROM sync_conflict WHERE resolved_at IS NULL)
                  + (SELECT count(*) FROM sync_field_conflict WHERE resolved_by IS NULL),
                EXISTS(SELECT 1 FROM lan_scope_state s JOIN sync_device d ON d.id=s.device_row
                       WHERE d.enabled=1 AND s.batch_end IS NOT NULL)
                OR EXISTS(SELECT 1 FROM meta WHERE key GLOB 'sync_v2_lan_batch:*')",
        [], |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)),
    )
}

pub fn activate_field(tx: &Transaction<'_>, epoch: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane)
         VALUES(1,?1,'active',zeroblob(32),'')",
        [epoch],
    )?;
    Ok(())
}

pub fn append_field_snapshot(
    tx: &Transaction<'_>, entity: &str, uid: &str, op: &str, rev: i64, fields: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO temp.sync_v2_emit(entity,uid,op,rev,fields) VALUES(?1,?2,?3,?4,?5)",
        params![entity, uid, op, rev, fields],
    )?;
    Ok(())
}

pub fn append_setting(conn: &Connection, key: &str, payload: &str, seed: bool) -> Result<()> {
    check_active(conn)?;
    conn.execute(
        "INSERT INTO temp.sync_v2_emit(entity,uid,op,rev,fields)
         SELECT 'setting',?1,'put',COALESCE((SELECT json_extract(ch.header,'$.rev')
           FROM sync_entity_head h JOIN sync_field_change ch USING(change_id)
           WHERE h.entity='setting' AND h.uid=?1),0)+1,json_object('setting.body',json(?2))
         WHERE NOT EXISTS(SELECT 1 FROM sync_entity_head h
           JOIN sync_field f USING(change_id)
           WHERE h.entity='setting' AND h.uid=?1 AND f.family='setting.body'
           AND (?3 OR json(f.payload)=json(?2)))",
        params![key, payload, seed],
    )?;
    Ok(())
}

pub fn apply_setting(conn: &Connection, key: &str, id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_setting_applied(key,change_id) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET change_id=excluded.change_id",
        params![key, id],
    )?;
    Ok(())
}

pub fn prepare_setting(conn: &Connection) -> Result<rusqlite::CachedStatement<'_>> {
    conn.prepare_cached(
        "SELECT f.payload FROM sync_setting_applied a
         JOIN sync_field_change ch USING(change_id) JOIN sync_field f USING(change_id)
         WHERE a.key=?1 AND f.family='setting.body' AND ch.seq>
           COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key='sync_settings_scope_boundary_v2'),0)",
    )
}

pub fn mark_setting_boundary(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key,value,updated_at) VALUES('sync_settings_scope_boundary_v2',?1,0)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [latest_seq(conn)?],
    )?;
    Ok(())
}

pub fn dav_archive(conn: &Connection, namespace: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key='sync_v2_dav_archive:'||?1",
        [namespace],
        |row| row.get(0),
    )
    .optional()
}

pub fn dav_push_lane(namespace: &str, device: &str) -> String {
    format!("dav:push:{namespace}:{device}")
}

pub fn bind_dav_archive(tx: &Transaction<'_>, namespace: &str, heads: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO meta(key,value,updated_at) VALUES('sync_v2_dav_archive:'||?1,?2,0)",
        params![namespace, heads],
    )?;
    Ok(())
}

pub fn lan_evidence(conn: &Connection, lane: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key='sync_v2_lan_batch:'||?1",
        [lane],
        |row| row.get(0),
    )
    .optional()
}

pub fn hold_lan_batch(conn: &Connection, lane: &str, evidence: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key,value,updated_at) VALUES('sync_v2_lan_batch:'||?1,?2,0)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![lane, evidence],
    )?;
    Ok(())
}

pub fn acknowledge_lan_batch(conn: &Connection, lane: &str, after: i64, end: i64) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if cursor(&tx, lane)? != after {
        return Err(rusqlite::Error::InvalidQuery);
    }
    advance(&tx, lane, end)?;
    // 旧账核对只接受收到回执且实际携带正文的版本，范围过滤后的空头不算。
    if crate::db::sync_records::has_legacy(&tx)? {
        tx.execute("INSERT OR IGNORE INTO meta(key,value,updated_at)
            SELECT 'sync_v2_lan_core:'||?1||':'||j.value,'1',0 FROM meta m,json_each(m.value,'$.cores') j
            WHERE m.key='sync_v2_lan_batch:'||?1 AND j.type='text'
              AND m.value ->> '$.after'=?2 AND m.value ->> '$.end'=?3", params![lane,after,end])?;
    }
    tx.execute(
        "DELETE FROM meta WHERE key='sync_v2_lan_batch:'||?1",
        [lane],
    )?;
    tx.commit()
}

pub fn advance(tx: &Transaction<'_>, lane: &str, end: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO sync_field_cursor(lane,cursor) VALUES(?1,?2)
         ON CONFLICT(lane) DO UPDATE SET cursor=excluded.cursor",
        params![lane, end],
    )?;
    Ok(())
}

pub fn begin_apply(tx: &Transaction<'_>) -> Result<i64> {
    tx.execute("INSERT INTO temp.sync_applying(active) VALUES(1)", [])?;
    Ok(tx.last_insert_rowid())
}

pub fn end_apply(tx: &Transaction<'_>, row: i64) -> Result<()> {
    tx.execute("DELETE FROM temp.sync_applying WHERE rowid=?1", [row])?;
    Ok(())
}

pub fn head(tx: &Transaction<'_>, record: &Record<'_>, can_apply: bool) -> Result<Head> {
    let header: serde_json::Value =
        serde_json::from_str(record.header).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let digest = header["code_digest"].as_str();
    let (head_entity, head_uid) = match digest {
        Some(digest) => ("item.code_mark", format!("{}:{digest}", record.uid)),
        None => (record.entity, record.uid.to_owned()),
    };
    let commutative = record.entity == "paste";
    if commutative
        && (record.parent.is_some() || record.other_parent.is_some() || record.image_head.is_some())
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let existing: Option<String> = tx
        .query_row(
            "SELECT header FROM sync_field_change WHERE change_id=?1",
            [record.id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        return if same_json(&existing, record.header)? {
            Ok(Head::Existing)
        } else {
            Err(rusqlite::Error::InvalidQuery)
        };
    }
    for (id, entity) in record
        .parent
        .into_iter()
        .map(|id| (id, record.entity))
        .chain(
            record
                .other_parent
                .into_iter()
                .map(|id| (id, record.entity)),
        )
        .chain(record.image_head.into_iter().map(|id| (id, "image")))
    {
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_field_change WHERE change_id=?1
              AND entity=?2 AND uid=?3 AND json_extract(header,'$.code_digest') IS ?4)",
            params![id, entity, record.uid, digest],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    let current: Option<String> = tx
        .query_row(
            "SELECT change_id FROM sync_entity_head WHERE entity=?1 AND uid=?2",
            params![head_entity, head_uid],
            |row| row.get(0),
        )
        .optional()?;
    tx.execute(
        "INSERT INTO sync_field_change(change_id,header) VALUES(?1,?2)",
        params![record.id, record.header],
    )?;
    if !can_apply {
        return Ok(Head::RetainOnly);
    }
    if commutative {
        return Ok(Head::Apply);
    }
    if let Some(current) = current.as_deref() {
        if Some(current) != record.parent && Some(current) != record.other_parent {
            tx.execute(
                "INSERT INTO sync_field_conflict(local_id,incoming_id) VALUES(?1,?2)",
                params![current, record.id],
            )?;
            return Ok(Head::RetainOnly);
        }
    }
    tx.execute(
        "INSERT INTO sync_entity_head(entity,uid,change_id) VALUES(?1,?2,?3)
         ON CONFLICT(entity,uid) DO UPDATE SET change_id=excluded.change_id",
        params![head_entity, head_uid, record.id],
    )?;
    Ok(Head::Apply)
}

pub fn close_conflict(tx: &Transaction<'_>, id: &str, first: &str, second: &str) -> Result<()> {
    tx.execute(
        "UPDATE sync_field_conflict SET resolved_by=?1 WHERE resolved_by IS NULL
          AND ((local_id=?2 AND incoming_id=?3) OR (local_id=?3 AND incoming_id=?2))",
        params![id, first, second],
    )?;
    Ok(())
}

pub fn open_conflict(conn: &Connection, local: &str, incoming: &str) -> Result<(String, String)> {
    conn.query_row(
        "SELECT l.header,r.header FROM sync_field_conflict c
         JOIN sync_field_change l ON l.change_id=c.local_id
         JOIN sync_field_change r ON r.change_id=c.incoming_id
         WHERE c.local_id=?1 AND c.incoming_id=?2 AND c.resolved_by IS NULL",
        params![local, incoming],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

pub fn add_field(tx: &Transaction<'_>, id: &str, family: &str, payload: &str) -> Result<bool> {
    if let Some(existing) = tx
        .query_row(
            "SELECT payload FROM sync_field WHERE change_id=?1 AND family=?2",
            params![id, family],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        return if same_json(&existing, payload)? {
            Ok(false)
        } else {
            Err(rusqlite::Error::InvalidQuery)
        };
    }
    Ok(tx.execute(
        "INSERT INTO sync_field(change_id,family,payload) SELECT ?1,?2,?3
         WHERE NOT EXISTS(SELECT 1 FROM sync_scope_skip WHERE change_id=?1 AND family=?2)",
        params![id, family, payload],
    )? == 1)
}

pub fn add_skip(tx: &Transaction<'_>, id: &str, family: &str, reason: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO sync_scope_skip(change_id,family,reason) SELECT ?1,?2,?3
         WHERE NOT EXISTS(SELECT 1 FROM sync_field WHERE change_id=?1 AND family=?2)
         ON CONFLICT(change_id,family) DO NOTHING",
        params![id, family, reason],
    )?;
    Ok(())
}

pub fn is_current(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_entity_head WHERE change_id=?1)",
        [id],
        |row| row.get(0),
    )
}

fn same_json(left: &str, right: &str) -> Result<bool> {
    let parse = |value: &str| {
        serde_json::from_str::<serde_json::Value>(value).map_err(|_| rusqlite::Error::InvalidQuery)
    };
    Ok(left == right || parse(left)? == parse(right)?)
}

/// 旧端未读的记录不可当作已合并。别名跨设备映射无法自动证明时暂停升级。
pub fn upgrade_direction(
    conn: &Connection, root: &str, local: &str, heads: &std::collections::BTreeMap<String, i64>,
) -> Result<Option<String>> {
    let (_, pushed, _, direction) = crate::db::sync_records::dav_sync_state(conn, root)?;
    if !crate::db::sync_records::has_legacy(conn)? {
        for (peer,end) in heads {
            if *end==0 {continue;}
            if peer==local || !active(conn)? || !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key='sync_v2_import:'||?1||':'||?2 AND CAST(value AS INTEGER)=?3)",
                params![root,peer,end],|r|r.get::<_,bool>(0))? {return Ok(None);}
        }
        return Ok(Some(direction));
    }
    if crate::db::sync_records::ambiguous_identity(conn)? {
        return Ok(None);
    }
    // 本机未发布的删除可能已没有业务行，不能以当前快照代替日志。
    // 远端水位消失或倒退也不能当作空目录重新首发。
    if archive_incomplete(conn, root, local, pushed, heads)? {
        return Ok(None);
    }
    for (peer, end) in heads {
        let confirmed = if peer == local {
            pushed
        } else {
            conn.query_row(
                "SELECT COALESCE(MAX(c.pull_seq),0) FROM sync_device d
                 JOIN sync_cursor c ON c.device_row=d.id
                 WHERE d.kind='webdav' AND d.path=?1 AND d.device_uid=?1||':'||?2",
                [root, peer], |row| row.get(0),
            )?
        };
        if *end > confirmed { return Ok(None); }
    }
    Ok(Some(direction))
}

fn archive_incomplete(
    conn: &Connection, root: &str, local: &str, pushed: i64,
    heads: &std::collections::BTreeMap<String, i64>,
) -> Result<bool> {
    if pushed != heads.get(local).copied().unwrap_or_default() {
        return Ok(true);
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_change WHERE seq > ?1 AND op='del')
         OR EXISTS(SELECT 1 FROM sync_device d JOIN sync_cursor c ON d.id=c.device_row
            WHERE d.kind='webdav' AND d.path=?2 AND c.pull_seq>0
              AND NOT EXISTS(SELECT 1 FROM json_each(?3) h
                 WHERE d.device_uid=?2||':'||h.key AND h.value=c.pull_seq))",
        rusqlite::params![pushed, root, serde_json::to_string(heads).map_err(|_| rusqlite::Error::InvalidQuery)?],
        |row| row.get(0),
    )
}

pub fn dav_family_confirmed(conn: &Connection, root: &str, id: &str, family: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_dav_confirmed WHERE root=?1 AND change_id=?2 AND family=?3)",
        params![root, id, family], |row| row.get(0),
    )
}

pub fn confirm_dav_family(conn: &Connection, root: &str, id: &str, family: &str) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO sync_dav_confirmed(root,change_id,family) VALUES(?1,?2,?3)",
        [root, id, family])?;
    Ok(())
}

// 卡片列表、菜单和任务面板共用同一判定。父链只沿已采用分支追溯，避免冲突分支冒充确认。
pub fn card_status_sql() -> String {
    status_sql(true)
}

fn status_sql(code_marks: bool) -> String {
    use crate::db::journal::{ATTACHMENTS_ON, NOTES_ON, PINS_ON, SOURCE_ON, SOURCE_ICON_ON};
    format!("CASE
        WHEN i.kind=4 OR (i.kind=3 AND NOT ({ATTACHMENTS_ON})) THEN 3
        WHEN NOT EXISTS(SELECT 1 FROM dav) THEN 0
        WHEN EXISTS(SELECT 1 FROM sync_field_conflict c JOIN sync_field_change ch ON ch.change_id=c.incoming_id
            WHERE c.resolved_by IS NULL AND ch.uid=i.uid AND ch.entity IN ('item','image','note','top')) THEN 4
        WHEN i.kind=3 AND (NOT EXISTS(SELECT 1 FROM item_image im WHERE im.item_uid=i.uid AND im.deleted_at IS NULL)
            OR EXISTS(SELECT 1 FROM item_image im WHERE im.item_uid=i.uid AND
                (NOT EXISTS(SELECT 1 FROM asset a WHERE a.uid=im.image_uid AND a.deleted_at IS NULL)
                OR (im.thumb_uid IS NOT NULL AND NOT EXISTS(SELECT 1 FROM asset a WHERE a.uid=im.thumb_uid AND a.deleted_at IS NULL))))
            OR EXISTS(SELECT 1 FROM item_image im JOIN asset a ON a.uid IN (im.image_uid,im.thumb_uid)
                JOIN dav WHERE im.item_uid=i.uid AND (a.deleted_at IS NOT NULL OR EXISTS(
                    SELECT 1 FROM meta WHERE key IN ('sync_v2_field_upload:'||dav.root||':'||a.sha256,
                        'sync_v2_field_missing:'||dav.root||':'||a.sha256))
                    OR NOT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_dav_confirmed r USING(change_id)
                        WHERE h.entity='asset' AND h.uid=a.uid AND r.root=dav.root AND r.family='asset.body')))
            OR NOT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_field f USING(change_id)
                JOIN item_image im ON im.item_uid=h.uid
                WHERE h.uid=i.uid AND h.entity='image' AND f.family='image.body'
                  AND im.image_uid=json_extract(f.payload,'$.image_uid')
                  AND im.thumb_uid IS json_extract(f.payload,'$.thumb_uid')
                  AND NOT EXISTS(SELECT 1 FROM meta WHERE key='sync_v2_initial_image:'||h.change_id))) THEN 2
        WHEN NOT EXISTS(SELECT 1 FROM sync_entity_head h WHERE h.entity='item' AND h.uid=i.uid) THEN 0
        ELSE (
          WITH RECURSIVE chain(id) AS (
            SELECT change_id FROM sync_entity_head WHERE uid=i.uid AND
                (entity='item' OR (entity='image' AND i.kind=3)
                 OR (entity='note' AND ({NOTES_ON})) OR (entity='top' AND ({PINS_ON})))
            UNION SELECT change_id FROM sync_entity_head
              WHERE {code_marks} AND i.kind=0 AND entity='item.code_mark' AND uid=i.uid||':'||code_digest(i.text)
            UNION SELECT ch.parent FROM chain JOIN sync_field_change ch ON ch.change_id=chain.id
              WHERE ch.parent IS NOT NULL AND ch.uid=i.uid
          ), latest AS (
            SELECT ch.entity,coalesce(f.family,'') family,ch.change_id,max(ch.seq)
            FROM chain JOIN sync_field_change ch ON ch.change_id=chain.id
            LEFT JOIN sync_field f ON f.change_id=ch.change_id
            WHERE (f.family IS NOT NULL OR ch.op='del') AND CASE f.family
                WHEN 'item.source' THEN ({SOURCE_ON})
                WHEN 'item.source_icon' THEN ({SOURCE_ON}) AND ({SOURCE_ICON_ON})
                WHEN 'item.category' THEN ({NOTES_ON})
                WHEN 'item.favorite' THEN ({PINS_ON}) ELSE 1 END
            GROUP BY ch.entity,coalesce(f.family,'')
          )
          SELECT CASE WHEN EXISTS(SELECT 1 FROM latest l JOIN dav WHERE NOT EXISTS(
            SELECT 1 FROM sync_dav_confirmed r WHERE r.root=dav.root AND r.change_id=l.change_id AND r.family=l.family)) THEN 0
            WHEN EXISTS(SELECT 1 FROM latest WHERE family='item.core') THEN 1 ELSE 0 END
        ) END")
}

pub const DAV_ROOT: &str = "WITH dav AS MATERIALIZED (
    SELECT d.device_uid root FROM sync_device d JOIN meta m ON m.key='sync_dav_field_level:'||d.device_uid
    WHERE d.kind='webdav' AND d.enabled=1 AND d.path IS NULL AND m.value='field'
    ORDER BY d.id DESC LIMIT 1)";

pub fn code_only_selection(conn: &Connection, ids: &[u64]) -> Result<bool> {
    let selection = serde_json::to_string(ids).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let status = status_sql(false);
    conn.query_row(&format!("{DAV_ROOT}
        SELECT NOT EXISTS(SELECT 1 FROM json_each(?1) j LEFT JOIN item i ON i.id=j.value
            WHERE i.id IS NULL OR i.deleted_at IS NOT NULL OR i.kind<>0 OR ({status})<>1)"),
        [selection], |row| row.get(0))
}

/// 仅当前正文摘要及其版本父链需要补齐，云端已确认的父记录无需重发。
pub fn selected_code_sequences(conn: &Connection, root: &str, ids: &[u64]) -> Result<Vec<i64>> {
    let selection = serde_json::to_string(ids).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE required(id) AS (
            SELECT h.change_id FROM json_each(?1) j JOIN item i ON i.id=j.value
             JOIN sync_entity_head h ON h.entity='item.code_mark'
                  AND h.uid=i.uid||':'||code_digest(i.text)
             WHERE i.kind=0 AND i.deleted_at IS NULL
               AND NOT EXISTS(SELECT 1 FROM sync_dav_confirmed s WHERE s.root=?2
                   AND s.change_id=h.change_id AND s.family='item.code_mark')
            UNION SELECT c.parent FROM required r JOIN sync_field_change c ON c.change_id=r.id
                WHERE c.parent IS NOT NULL
            UNION SELECT c.header ->> 'other_parent' FROM required r JOIN sync_field_change c ON c.change_id=r.id
                WHERE c.header ->> 'other_parent' IS NOT NULL
        )
        SELECT c.seq FROM required r JOIN sync_field_change c ON c.change_id=r.id
         JOIN sync_field f ON f.change_id=r.id AND f.family='item.code_mark'
         WHERE NOT EXISTS(SELECT 1 FROM sync_dav_confirmed s
             WHERE s.root=?2 AND s.change_id=r.id AND s.family='item.code_mark')
         ORDER BY c.seq LIMIT 256",
    )?;
    stmt.query_map(params![selection, root], |r| r.get(0))?.collect()
}

pub fn pending_selection(conn: &Connection, ids: &[u64]) -> Result<Vec<u64>> {
    let selection = serde_json::to_string(ids).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let status = card_status_sql();
    let mut stmt = conn.prepare_cached(&format!("{DAV_ROOT}
        SELECT i.id FROM json_each(?1) j JOIN item i ON i.id=j.value
        WHERE i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 3
        AND (i.kind<>3 OR EXISTS(SELECT 1 FROM item_image im JOIN asset a ON a.uid=im.image_uid
          WHERE im.item_uid=i.uid AND im.deleted_at IS NULL AND a.deleted_at IS NULL AND a.kind=1
          AND (im.thumb_uid IS NULL OR EXISTS(SELECT 1 FROM asset b WHERE b.uid=im.thumb_uid AND b.kind=2 AND b.deleted_at IS NULL))))
        AND ({status}) IN (0,3) ORDER BY j.key"))?;
    stmt.query_map([selection], |r| Ok(r.get::<_, i64>(0)? as u64))?.collect()
}

#[test]
fn archive_review_rejects_missing_heads_and_unsent_deletes() -> Result<()> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE sync_change(seq INTEGER, op TEXT);
         CREATE TABLE sync_device(id INTEGER, kind TEXT, path TEXT, device_uid TEXT);
         CREATE TABLE sync_cursor(device_row INTEGER, pull_seq INTEGER);
         INSERT INTO sync_device VALUES(1,'webdav','a','a:peer');
         INSERT INTO sync_cursor VALUES(1,8);",
    )?;
    let mut heads = std::collections::BTreeMap::new();
    let blocked = |root, pushed, heads: &std::collections::BTreeMap<String, i64>| {
        archive_incomplete(&conn, root, "local", pushed, heads)
    };
    assert!(blocked("a", 0, &heads)?);
    assert!(!blocked("b", 0, &heads)?);
    heads.insert("peer".to_owned(), 8);
    assert!(!blocked("a", 0, &heads)?);
    assert!(blocked("a", 2, &heads)?);
    conn.execute_batch("INSERT INTO sync_change VALUES(2,'del')")?;
    assert!(blocked("a", 0, &heads)?);
    heads.insert("local".to_owned(), 2);
    assert!(!blocked("a", 2, &heads)?);
    Ok(())
}

/// 一张待上传卡只占一行，子项仅包含字段名和操作。
pub struct PendingDavCard {
    pub uid: String,
    pub changes: Vec<(String, String)>,
}

pub fn pending_dav_cards(conn: &Connection, root: &str, device: &str, limit: i64) -> Result<(usize, Vec<String>)> {
    let (count, rows) = pending_dav_details(conn, root, device, limit)?;
    Ok((count, rows.into_iter().map(|row| row.uid).collect()))
}

pub fn pending_dav_details(conn: &Connection, root: &str, device: &str, limit: i64) -> Result<(usize, Vec<PendingDavCard>)> {
    use crate::db::journal::{ATTACHMENTS_ON,NOTES_ON,PINS_ON,SOURCE_ON,SOURCE_ICON_ON};
    let after=cursor(conn,&dav_push_lane(root,device))?;
    let mut stmt=conn.prepare_cached(&format!("WITH pending AS MATERIALIZED (
        SELECT c.uid,c.entity,c.change_id,c.op,c.parent,manual.change_id IS NOT NULL selected FROM sync_field_change c
        LEFT JOIN sync_manual_dav_change manual USING(change_id)
        WHERE c.seq>?1 AND c.entity IN ('item','image','asset','note','top')
        AND c.header ->> 'code_digest' IS NULL
        AND NOT EXISTS(SELECT 1 FROM sync_field_dav_seen s WHERE s.root=?2 AND s.change_id=c.change_id)
        AND CASE c.entity WHEN 'note' THEN ({NOTES_ON}) WHEN 'top' THEN ({PINS_ON})
            WHEN 'item' THEN c.op='del' OR EXISTS(SELECT 1 FROM sync_field f WHERE f.change_id=c.change_id
                AND CASE f.family WHEN 'item.category' THEN ({NOTES_ON}) WHEN 'item.favorite' THEN ({PINS_ON})
                    WHEN 'item.source' THEN ({SOURCE_ON}) WHEN 'item.source_icon' THEN ({SOURCE_ON}) AND ({SOURCE_ICON_ON})
                    ELSE 1 END)
            ELSE 1 END
    ), detail AS (
        SELECT p.uid,p.selected,p.op,p.parent,
               COALESCE(f.family,CASE WHEN p.entity='item' THEN 'item.core' ELSE p.entity||'.body' END) family,
               CASE f.family
                 WHEN 'item.category' THEN f.payload ->> 'category_uid' IS NULL
                 WHEN 'item.source' THEN f.payload ->> 'name' IS NULL
                 WHEN 'item.source_icon' THEN f.payload ->> 'icon' IS NULL
                 WHEN 'item.favorite' THEN f.payload ->> 'pinned'=0
                 ELSE 0 END cleared
        FROM pending p LEFT JOIN sync_field f USING(change_id)
        WHERE p.entity<>'asset' AND CASE f.family
           WHEN 'item.category' THEN ({NOTES_ON}) WHEN 'item.favorite' THEN ({PINS_ON})
           WHEN 'item.source' THEN ({SOURCE_ON}) WHEN 'item.source_icon' THEN ({SOURCE_ON}) AND ({SOURCE_ICON_ON})
           ELSE 1 END
        UNION ALL SELECT ch.uid,0,ch.op,ch.parent,f.family,f.payload ->> 'mode'='auto'
          FROM sync_entity_head h JOIN sync_field_change ch USING(change_id)
          JOIN sync_field f USING(change_id) JOIN item i ON i.uid=ch.uid AND i.kind=0
          WHERE h.entity='item.code_mark' AND h.uid=i.uid||':'||code_digest(i.text)
            AND NOT EXISTS(SELECT 1 FROM sync_dav_confirmed r WHERE r.root=?2 AND r.change_id=h.change_id AND r.family='item.code_mark')
        UNION ALL SELECT im.item_uid,p.selected,p.op,p.parent,'asset.body',0 FROM pending p JOIN item_image im
            ON p.uid IN (im.image_uid,im.thumb_uid) WHERE p.entity='asset' AND im.deleted_at IS NULL
        UNION ALL SELECT im.item_uid,1,'put','media','asset.body',0 FROM meta m
            JOIN asset a ON a.sha256=substr(m.key,length('sync_v2_field_upload:'||?2||':')+1)
            JOIN item_image im ON a.uid IN (im.image_uid,im.thumb_uid)
            WHERE m.key GLOB 'sync_v2_field_upload:'||?2||':*' AND a.deleted_at IS NULL AND im.deleted_at IS NULL
    ), changes AS (
        SELECT DISTINCT i.id,d.uid,i.ts,d.family,
          CASE WHEN d.op='del' OR d.cleared THEN 'delete'
               WHEN d.parent IS NULL THEN 'add' ELSE 'edit' END action
        FROM detail d LEFT JOIN item i ON i.uid=d.uid
        WHERE ((i.id IS NOT NULL AND i.deleted_at IS NULL) OR (d.op='del' AND d.family='item.core'))
          AND COALESCE(i.kind,0) BETWEEN 0 AND 3 AND (COALESCE(i.kind,0)<>3 OR d.selected OR ({ATTACHMENTS_ON}))
          AND NOT EXISTS(SELECT 1 FROM sync_field_conflict x JOIN sync_field_change ch ON ch.change_id=x.incoming_id
              WHERE x.resolved_by IS NULL AND ch.uid=d.uid AND ch.entity IN ('item','image','note','top'))
    )
    SELECT count(*) OVER(),uid,json_group_array(json_array(family,action))
    FROM changes GROUP BY uid ORDER BY ts DESC,id DESC LIMIT ?3"))?;
    let mut rows = stmt.query(params![after,root,limit])?;
    let mut cards = Vec::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total = row.get::<_, i64>(0)? as usize;
        let details: String = row.get(2)?;
        cards.push(PendingDavCard {
            uid: row.get(1)?,
            changes: serde_json::from_str(&details).map_err(|_| rusqlite::Error::InvalidQuery)?,
        });
    }
    Ok((total, cards))
}

#[test]
fn upload_panel_counts_work_not_missing_receipts()->Result<()>{
    let db=crate::db::Db::open_at(std::path::Path::new(":memory:"))?;
    let c=db.connection();
    c.execute_batch("INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
        VALUES(1,'trial','active','seed',zeroblob(32));
        WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<285)
        INSERT INTO item(uid,kind,text,ts,updated_at) SELECT 'card-'||x,0,'text',x,x FROM n;")?;
    let lane=dav_push_lane("a","dev");
    let end=latest_seq(c)?;
    assert!(end>=285);
    c.execute("INSERT INTO sync_field_cursor VALUES(?1,?2)",params![lane,end])?;
    assert_eq!(pending_dav_cards(c,"a","dev",200)?.0,0);
    let (count,list)=pending_dav_cards(c,"b","dev",200)?;
    assert_eq!((count,list.len()),(285,200));
    c.execute_batch("UPDATE item SET text='edited' WHERE uid='card-1';
        INSERT INTO item_note(item_uid,body,updated_at) VALUES('card-1','note',1);
        UPDATE item SET deleted_at=3 WHERE uid='card-2';
        UPDATE item SET paste_count=2 WHERE uid='card-3';")?;
    let (count, cards) = pending_dav_details(c, "a", "dev", 200)?;
    assert_eq!(count, 2);
    assert_eq!(cards[0].uid, "card-2");
    assert_eq!(cards[0].changes, [("item.core".into(), "delete".into())]);
    assert_eq!(cards[1].uid, "card-1");
    assert!(cards[1].changes.contains(&("note.body".into(), "add".into())));
    assert!(cards[1].changes.contains(&("item.core".into(), "edit".into())));
    c.execute("UPDATE sync_field_cursor SET cursor=?1 WHERE lane=?2",params![latest_seq(c)?,lane])?;
    assert_eq!(pending_dav_cards(c,"a","dev",200)?.0,0);
    Ok(())
}

#[test]
fn code_mark_panel_uses_current_field_receipt_even_with_unscanned_history() -> Result<()> {
    use crate::db::code_marks::CodeChoice;
    let mut db = crate::db::Db::open_at(std::path::Path::new(":memory:"))?;
    db.connection().execute_batch(
        "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
            VALUES(1,'trial','active','seed',zeroblob(32));
         INSERT INTO item(id,uid,kind,text,ts,updated_at) VALUES(1,'card',0,'body',1,1);
         INSERT INTO sync_field_cursor VALUES('dav:push:root:dev',1);",
    )?;
    assert!(db.set_code_choice(1, "body", CodeChoice::Text)?);
    assert!(db.set_code_choice(1, "body", CodeChoice::Code(Some("rust".into())))?);
    let conn = db.connection();
    let id: String = conn.query_row(
        "SELECT change_id FROM sync_entity_head WHERE entity='item.code_mark'", [], |row| row.get(0),
    )?;
    let tx = conn.unchecked_transaction()?;
    remember_field_seen(&tx, "root", &id)?;
    tx.commit()?;
    let (count, cards) = pending_dav_details(conn, "root", "dev", 10)?;
    assert_eq!(count, 1);
    assert_eq!(cards[0].changes, [("item.code_mark".into(), "edit".into())]);
    assert_eq!(selected_code_sequences(conn, "root", &[1])?.len(), 2);
    confirm_dav_family(conn, "root", &id, "item.code_mark")?;
    assert_eq!(pending_dav_details(conn, "root", "dev", 10)?.0, 0);
    assert_eq!(cursor(conn, &dav_push_lane("root", "dev"))?, 1);
    Ok(())
}

/// 裁决以业务表当前值为准，独立字段沿本机第一父链回溯，不能读入未采用的第二父片段。
pub fn review_values(conn:&Connection, uid:&str, head:&str)->Result<std::collections::BTreeMap<String,String>> {
    let mut values=std::collections::BTreeMap::new();
    let mut q=conn.prepare_cached("WITH RECURSIVE chain(id,n) AS (
        SELECT ?1,0 UNION ALL SELECT json_extract(c.header,'$.parent'),n+1
        FROM chain JOIN sync_field_change c ON c.change_id=chain.id WHERE n<4096)
        SELECT family,payload FROM chain JOIN sync_field ON change_id=chain.id ORDER BY n")?;
    for row in q.query_map([head],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?{
        let(k,v)=row?;values.entry(k).or_insert(v);
    }
    let mut q=conn.prepare_cached("SELECT i.kind,i.text,i.pinned,c.name,s.name,n.body,i.deleted_at,
        (SELECT name FROM category WHERE uid=?1),i.file_count,
        (SELECT path FROM item_file WHERE item_uid=i.uid ORDER BY pos LIMIT 1),
        (SELECT printf('%d × %d',a.width,a.height) FROM item_image im JOIN asset a ON a.uid=im.image_uid WHERE im.item_uid=i.uid),
        (SELECT topped_at FROM item_top WHERE item_uid=i.uid AND deleted_at IS NULL)
        FROM (SELECT ?1 AS uid) u LEFT JOIN item i ON i.uid=u.uid
        LEFT JOIN category c ON c.id=i.category_id LEFT JOIN source_app s ON s.id=i.source_app_id
        LEFT JOIN item_note n ON n.item_uid=i.uid AND n.deleted_at IS NULL")?;
    q.query_row([uid],|r|{
        if let Some(kind)=r.get::<_,Option<i64>>(0)? {
            let text:String=r.get(1)?;
            values.insert("item.core".into(),serde_json::json!({"kind":kind,"text":text}).to_string());
            values.insert("item.favorite".into(),serde_json::json!({"pinned":r.get::<_,i64>(2)?}).to_string());
            for (k,i) in [("item.category",3),("item.source",4),("note.body",5)] {
                values.insert(k.into(),serde_json::json!(r.get::<_,Option<String>>(i)?).to_string());
            }
            if r.get::<_,Option<i64>>(6)?.is_none() && kind==0 {values.insert("@digest".into(),crate::db::code_marks::digest(&text));}
            values.insert("top.body".into(),serde_json::json!(r.get::<_,Option<i64>>(11)?).to_string());
            values.insert("@kind".into(),kind.to_string());
            let first=r.get::<_,Option<String>>(9)?.unwrap_or_default();
            let label=match kind {3=>r.get::<_,Option<String>>(10)?.unwrap_or_else(||uid.to_owned()),4=>format!("{} × {}",first.rsplit(['/', '\\']).next().unwrap_or(""),r.get::<_,i64>(8)?),_=>text.lines().find(|s|!s.trim().is_empty()).unwrap_or("").to_owned()};
            values.insert("@title".into(),crate::privacy::display(&label).chars().take(72).collect());
        } else if let Some(name)=r.get::<_,Option<String>>(7)? {values.insert("@title".into(),crate::privacy::display(&name).into_owned());}
        Ok(())
    })?;
    Ok(values)
}

pub fn review_category(conn:&Connection,uid:&str)->Result<Option<String>>{
    conn.query_row("SELECT name FROM category WHERE uid=?1 AND deleted_at IS NULL",[uid],|r|r.get(0)).optional()
}
