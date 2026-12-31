use super::*;

/// 读取下一条已固定的载荷。超限时不把载荷载入内存；旧预览无载荷的行仍报错。
pub(super) fn next_sync_change(
    db: &Db,
    after: i64,
    max_payload: usize,
) -> Result<Option<JournalRow>> {
    db.read_sync_change(after, max_payload, false)
}

pub(super) fn read_sync_change(
    db: &Db,
    after: i64,
    max_payload: usize,
    exclude_files: bool,
) -> Result<Option<JournalRow>> {
    records::read_change_with_file_filter(db.connection(), after, max_payload, exclude_files, |r| {
        if r.get::<_, bool>(11)? {
            return Ok(JournalRow::OverLimit);
        }
        Ok(JournalRow::Change(Change {
            seq: r.get(0)?,
            change_id: r.get(1)?,
            origin_device: r.get(2)?,
            origin_seq: r.get(3)?,
            parent_change_id: r.get(4)?,
            entity: r.get(5)?,
            uid: r.get(6)?,
            op: r.get(7)?,
            rev: r.get(8)?,
            at: r.get(9)?,
            payload: r.get(10)?,
        }))
    })
}

pub(super) fn matches_sync_history(db: &Db, changes: &[Change]) -> Result<bool> {
    for expected in changes {
        let actual = db.next_sync_change(expected.seq - 1, expected.payload.len())?;
        if !matches!(actual, Some(JournalRow::Change(actual)) if actual == *expected) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 第一次启用时固定存量载荷，和开启增量日志在同一事务内生效。
pub(super) fn start_sync_journal(db: &mut Db) -> Result<()> {
    let tx = db.connection().unchecked_transaction()?;
    clip_store::db::sync_v2::ensure_v1_writable(&tx)?;
    if !records::enable_journal(&tx)? {
        return Ok(());
    }
    let device = records::local_sync_stream(&tx)?;
    append_snapshots(&tx, false, &[&device])?;
    tx.commit()
}

#[cfg(test)]
pub(crate) fn prepare_manual_cards(db: &Db, ids: &[u64], confirmed: i64) -> Result<Option<i64>> {
    let tx = db.connection().unchecked_transaction()?;
    clip_store::db::sync_v2::ensure_v1_writable(&tx)?;
    let device = records::local_sync_stream(&tx)?;
    let mut through = None;
    for &id in ids {
        if !records::dav_card_sendable(&tx, id)? {
            return Ok(None);
        }
        let seq = match records::dav_card_sequence(&tx, id)? {
            Some(seq) => seq,
            None => {
                append_snapshots(&tx, true, &[&device, &(id as i64)])?;
                let Some(seq) = records::dav_card_sequence(&tx, id)? else {
                    return Ok(None);
                };
                seq
            }
        };
        through = Some(through.unwrap_or(confirmed).max(seq));
    }
    tx.commit()?;
    Ok(through)
}

pub(crate) fn reseed_v1(tx: &rusqlite::Transaction<'_>, settings: &clip_store::settings::Settings) -> Result<()> {
    clip_store::db::sync_v2::ensure_v1_writable(tx)?;
    records::enable_journal(tx)?;
    let device = records::local_sync_stream(tx)?;
    append_seed(tx, &records::reseed_snapshots_sql(), &[&device], true)?;
    super::scope::reseed_v1_settings(tx, &device, settings)
}

fn append_snapshots(conn: &rusqlite::Connection, manual: bool, params: &[&dyn rusqlite::ToSql]) -> Result<()> {
    let snapshots = records::snapshots_sql(manual);
    append_seed(conn, &format!("SELECT *, 'put' FROM ({snapshots})"), params, false)
}

fn append_seed(conn: &rusqlite::Connection, snapshots: &str, params: &[&dyn rusqlite::ToSql], rebase: bool) -> Result<()> {
    let parent = if rebase {
        "(SELECT ch.change_id FROM sync_change ch WHERE ch.entity=numbered.entity
          AND ch.uid=numbered.uid ORDER BY ch.seq DESC LIMIT 1)"
    } else { "NULL" };
    conn.execute(&format!(
        "WITH snapshots(entity, uid, rev, payload, op) AS ({snapshots}), numbered AS MATERIALIZED (
             SELECT entity, uid, rev, payload, op,
                    COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0)
                     + row_number() OVER (ORDER BY CASE
                         WHEN entity = 'category' THEN 0 WHEN entity = 'asset' THEN 1
                         WHEN entity = 'item' AND json_extract(payload, '$.kind') <> 4 THEN 2
                         WHEN entity = 'image' THEN 3 WHEN entity = 'item' THEN 4 ELSE 5 END,
                         entity, uid) AS next_seq,
                    ?1 AS device
             FROM snapshots
         )
         INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
         SELECT next_seq, device || ':' || next_seq, device, next_seq, {parent}, entity, uid, op, rev,
                CAST(unixepoch('subsec') * 1000 AS INTEGER), payload FROM numbered ORDER BY next_seq;",
    ), params)?;
    Ok(())
}
