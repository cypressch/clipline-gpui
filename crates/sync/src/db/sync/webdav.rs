use super::*;

/// 每个云端目录和内容密钥各自保存进度，不沿用另一个目录的水位。
pub(super) fn dav_card_seq(db: &Db, id: u64) -> Result<i64> {
    records::item_head_sequence(db.connection(), id as i64)
}

pub(super) fn dav_sync_state(db: &Db, root: &str) -> Result<(i64, i64, String, String)> {
    records::dav_sync_state(db.connection(), root)
}

/// 仅显式配置成功后登记目录；旧目录保留水位但不再运行。
pub(super) fn select_dav_root(
    db: &mut Db,
    root: &str,
    save_credentials: impl FnOnce() -> std::io::Result<()>,
) -> Result<()> {
    let tx = db.connection().unchecked_transaction()?;
    tx.execute("UPDATE sync_device SET enabled = 0 WHERE kind = 'webdav' AND path IS NULL AND device_uid <> ?1 AND enabled = 1", [root])?;
    tx.execute(
        "INSERT INTO sync_device(kind, device_uid, name, enabled, created_at, updated_at)
        VALUES ('webdav', ?1, 'WebDAV', 1, ?2, ?2)
        ON CONFLICT(kind, device_uid) DO UPDATE SET enabled = 1, updated_at = excluded.updated_at",
        rusqlite::params![root, now_ms()],
    )?;
    save_credentials().map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    tx.commit()
}

pub(super) fn last_dav_round(db: &Db, target: i64) -> Result<Option<String>> {
    db.connection().query_row(
        "SELECT state FROM sync_task WHERE device_row = ?1 AND phase = 'dav-round' ORDER BY id DESC LIMIT 1",
        [target], |row| row.get(0),
    ).optional()
}

pub(super) fn dav_badge(db: &Db, target: i64) -> Result<Option<crate::sync_activity::DavBadge>> {
    db.connection().query_row(
        "SELECT COALESCE(d.last_sync, CASE WHEN t.state = 'done' THEN t.updated_at END), t.state
         FROM sync_device d JOIN sync_task t ON t.device_row = d.id
         WHERE d.id = ?1 AND d.enabled = 1 AND t.phase = 'dav-round' ORDER BY t.id DESC LIMIT 1",
        [target], |row| {
            let last_sync: Option<i64> = row.get(0)?;
            let state: String = row.get(1)?;
            Ok(last_sync.map(|last_sync| crate::sync_activity::DavBadge { last_sync, retry: state != "done" }))
        },
    ).optional().map(Option::flatten)
}

/// 使用诊断表将本机密文目录对应到内容哈希，不修改诊断或游标。
pub(super) fn dav_cache_sources(
    db: &Db,
    wire_bytes: usize,
    id: &str,
) -> Result<Vec<(String, i64)>> {
    let mut stmt = db.connection().prepare(
        "SELECT DISTINCT sha256, bytes FROM sync_object WHERE chunk_bytes=?1 AND remote_id=?2",
    )?;
    stmt.query_map(rusqlite::params![wire_bytes as i64, id], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect()
}

/// 诊断不替代云端认证，也不推进批次水位。
pub(super) fn plan_dav_object(
    db: &mut Db,
    target: i64,
    id: &str,
    hash: &str,
    bytes: u64,
    size: clip_store::settings::SyncChunkSize,
) -> Result<()> {
    use crate::sync_crypto::OVERHEAD;
    use crate::sync_crypto::chunk_count;
    use crate::sync_crypto::chunk_payload;
    let count = chunk_count(bytes, size) as i64;
    let capacity = chunk_payload(size);
    let limit = size.wire_bytes() as i64;
    let now = now_ms();
    let tx = db.connection().unchecked_transaction()?;
    tx.execute("INSERT INTO sync_object(device_row, chunk_bytes, sha256, bytes, chunks, state, remote_id, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, 'preparing', ?6, ?7)
                ON CONFLICT(device_row, sha256, chunk_bytes) DO UPDATE SET state='preparing', error=NULL, updated_at=?7",
                rusqlite::params![target, limit, hash, bytes as i64, count, id, now])?;
    {
        let mut stmt = tx.prepare("INSERT OR IGNORE INTO sync_chunk(device_row, chunk_bytes, sha256, idx, bytes, updated_at)
                                   VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        for index in 0..count {
            let wire = (bytes.saturating_sub(index as u64 * capacity).min(capacity)) as i64
                + OVERHEAD as i64;
            stmt.execute(rusqlite::params![target, limit, hash, index, wire, now])?;
        }
    }
    tx.commit()
}

pub(super) fn dav_object_state(
    db: &Db,
    target: i64,
    hash: &str,
    size: usize,
    state: &str,
    error: Option<&str>,
) -> Result<()> {
    db.connection().execute(
        "UPDATE sync_object SET state=?4, error=?5, updated_at=?6
                       WHERE device_row=?1 AND sha256=?2 AND chunk_bytes=?3",
        rusqlite::params![target, hash, size as i64, state, error, now_ms()],
    )?;
    Ok(())
}

pub(super) fn verified_dav_chunk(
    db: &Db,
    target: i64,
    hash: &str,
    id: &str,
    size: usize,
    index: u32,
    limit: usize,
) -> Result<bool> {
    db.connection().query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_chunk c JOIN sync_object o
            USING(device_row, chunk_bytes, sha256)
         WHERE c.device_row=?1 AND c.sha256=?2 AND o.remote_id=?3 AND c.chunk_bytes=?4
           AND c.idx=?5 AND c.bytes=?6 AND c.state='verified')",
        rusqlite::params![target, hash, id, size as i64, index, limit as i64],
        |r| r.get(0),
    )
}

pub(super) fn dav_chunk_state(
    db: &Db,
    target: i64,
    hash: &str,
    size: usize,
    index: u32,
    state: &str,
    error: Option<&str>,
) -> Result<()> {
    db.connection().execute(
        "UPDATE sync_chunk SET state=?5, error=?6, updated_at=?7
                       WHERE device_row=?1 AND sha256=?2 AND chunk_bytes=?3 AND idx=?4",
        rusqlite::params![target, hash, size as i64, index, state, error, now_ms()],
    )?;
    Ok(())
}

pub(super) fn dav_log(db: &Db, level: &str, text: &str) -> Result<()> {
    db.connection().execute(
        "INSERT INTO sync_log(at, level, text) VALUES (?1, ?2, ?3)",
        rusqlite::params![now_ms(), level, text],
    )?;
    db.connection().execute("DELETE FROM sync_log WHERE id <= (SELECT id FROM sync_log ORDER BY id DESC LIMIT 1 OFFSET 512)", [])?;
    Ok(())
}

/// 使用同一条任务记录重试；真实上传/接收进度只从 sync_cursor 读取。
pub(super) fn begin_dav_round(db: &mut Db, target: i64, direction: &str) -> Result<i64> {
    let tx = db.connection().unchecked_transaction()?;
    let now = now_ms();
    let task = tx.query_row(
        "SELECT id FROM sync_task WHERE device_row = ?1 AND phase = 'dav-round' ORDER BY id DESC LIMIT 1",
        [target], |r| r.get::<_, i64>(0),
    ).optional()?;
    let id = if let Some(id) = task {
        // 旧版把最后一次成功存在任务状态里；改为 running 前先保留时间。
        tx.execute("UPDATE sync_device SET last_sync = (SELECT updated_at FROM sync_task WHERE id = ?2 AND state = 'done') WHERE id = ?1 AND last_sync IS NULL", rusqlite::params![target, id])?;
        tx.execute("UPDATE sync_task SET direction = ?2, state = 'running', error = NULL, updated_at = ?3 WHERE id = ?1", rusqlite::params![id, direction, now])?;
        id
    } else {
        tx.query_row(
            "INSERT INTO sync_task(device_row, direction, phase, started_at, updated_at)
            VALUES (?1, ?2, 'dav-round', ?3, ?3) RETURNING id",
            rusqlite::params![target, direction, now],
            |r| r.get(0),
        )?
    };
    tx.execute(
        "INSERT OR IGNORE INTO sync_cursor(device_row, updated_at) VALUES (?1, ?2)",
        rusqlite::params![target, now],
    )?;
    tx.commit()?;
    Ok(id)
}

pub(super) fn finish_dav_round(db: &Db, id: i64, retry: bool) -> Result<()> {
    let (state, error) = if retry {
        ("todo", Some("dav-round-incomplete"))
    } else {
        ("done", None)
    };
    let now = now_ms();
    let tx = db.connection().unchecked_transaction()?;
    let changed = tx.execute("UPDATE sync_task SET state = ?2, error = ?3, updated_at = ?4 WHERE id = ?1 AND state = 'running'",
        rusqlite::params![id, state, error, now])?;
    if changed > 0 && !retry {
        tx.execute("UPDATE sync_device SET last_sync = ?2 WHERE id = (SELECT device_row FROM sync_task WHERE id = ?1)", rusqlite::params![id, now])?;
    }
    tx.commit()
}

pub(super) fn dav_pull_target(db: &Db, root: &str, sender: &str) -> Result<i64> {
    if !crate::sync_batch::valid_device(sender) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let peer = format!("{root}:{sender}");
    db.connection().query_row(
        "INSERT INTO sync_device(kind, device_uid, name, addr, path, direction, enabled, created_at, updated_at)
         SELECT 'webdav', ?3, ?2, ?2, device_uid, 'pull', 1, ?4, ?4
         FROM sync_device WHERE kind = 'webdav' AND device_uid = ?1 AND enabled = 1 AND direction IN ('both', 'pull')
         ON CONFLICT(kind, device_uid) DO UPDATE SET updated_at = excluded.updated_at
         RETURNING id",
        rusqlite::params![root, sender, peer, now_ms()], |r| r.get(0),
    )
}

/// 保存已完整确认的上传水位，重复确认或旧任务回调不能让游标回退。
pub(super) fn confirm_sync_push(db: &Db, target: i64, seq: i64) -> Result<bool> {
    let changed = db.connection().execute(
        "INSERT INTO sync_cursor(device_row, push_seq, updated_at)
         SELECT id, ?2, CAST(unixepoch('subsec') * 1000 AS INTEGER) FROM sync_device
         WHERE id = ?1 AND enabled = 1 AND direction IN ('both', 'push') AND ?2 > 0
           AND EXISTS(SELECT 1 FROM sync_change WHERE seq = ?2)
         ON CONFLICT(device_row) DO UPDATE SET push_seq = excluded.push_seq,
           updated_at = excluded.updated_at WHERE excluded.push_seq > sync_cursor.push_seq",
        [target, seq],
    )?;
    Ok(changed != 0)
}
