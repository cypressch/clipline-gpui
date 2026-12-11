use super::*;

pub(super) fn lan_peers(db: &Db) -> Result<Vec<crate::sync_lan_service::Peer>> {
    let mut q = db.connection().prepare("SELECT device_uid, name, COALESCE(addr, ''), enabled, last_ping, last_seen, last_sync, status, updated_at FROM sync_device WHERE kind = 'lan' ORDER BY name, id")?;
    q.query_map([], |r| {
        Ok(crate::sync_lan_service::Peer {
            uid: r.get(0)?,
            name: r.get(1)?,
            addr: r.get(2)?,
            enabled: r.get(3)?,
            last_ping: r.get(4)?,
            last_seen: r.get(5)?,
            last_sync: r.get(6)?,
            status: r.get(7)?,
            probing_since: r.get(8)?,
        })
    })?
    .collect()
}

pub(super) fn register_lan_peer(
    db: &mut Db,
    uid: &str,
    name: &str,
    addr: &str,
    key: &str,
    stream: &str,
) -> Result<()> {
    let n = db.connection().execute("INSERT INTO sync_device(kind, device_uid, name, addr, pubkey, path, enabled, created_at, updated_at)
        VALUES ('lan', ?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)
        ON CONFLICT(kind, device_uid) DO UPDATE SET name = excluded.name, addr = excluded.addr, enabled = 1, updated_at = excluded.updated_at
        WHERE sync_device.pubkey = excluded.pubkey AND sync_device.path = excluded.path",
        rusqlite::params![uid, name, addr, key, stream, now_ms()])?;
    if n != 1 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

pub(super) fn lan_trust(db: &Db, uid: &str) -> Result<(i64, String, String, String, i64)> {
    db.connection().query_row("SELECT d.id,d.pubkey,d.path,d.addr,COALESCE(c.push_seq,0) FROM sync_device d LEFT JOIN sync_cursor c ON c.device_row=d.id WHERE d.kind='lan' AND d.device_uid=?1 AND d.enabled=1 AND d.direction='both'", [uid], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))
}

pub(super) fn valid_lan_cursor(db: &Db, seq: i64) -> Result<bool> {
    db.connection().query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_change WHERE seq = ?1)",
        [seq],
        |r| r.get(0),
    )
}

pub(super) fn finish_lan_round(db: &Db, id: i64) -> Result<()> {
    db.connection().execute(
        "UPDATE sync_device SET last_sync = ?2 WHERE id = ?1 AND kind = 'lan' AND enabled = 1",
        rusqlite::params![id, now_ms()],
    )?;
    Ok(())
}

pub(super) fn local_sync_stream(db: &Db) -> Result<String> {
    records::local_sync_stream(db.connection())
}

pub(super) fn set_lan_peer_enabled(db: &Db, uid: &str, enabled: bool) -> Result<bool> {
    Ok(db.connection().execute(
        "UPDATE sync_device SET enabled = ?2,
           updated_at = CASE WHEN ?2 THEN ?3 ELSE updated_at END,
           last_ping = CASE WHEN ?2 THEN NULL ELSE last_ping END,
           status = CASE WHEN ?2 THEN 'idle' ELSE status END
         WHERE kind = 'lan' AND device_uid = ?1 AND (enabled <> ?2 OR (?2 AND status = 'offline'))",
        rusqlite::params![uid, enabled, now_ms()],
    )? == 1)
}

pub(super) fn mark_lan_presence(
    db: &Db,
    uid: &str,
    probing_since: i64,
    status: &str,
    ping: Option<i64>,
) -> Result<()> {
    db.connection().execute(
        "UPDATE sync_device SET status = ?2, last_ping = COALESCE(?3, last_ping),
           last_seen = COALESCE(?3, last_seen)
         WHERE kind = 'lan' AND device_uid = ?1 AND enabled = 1 AND updated_at = ?4",
        rusqlite::params![uid, status, ping, probing_since],
    )?;
    Ok(())
}

pub(super) fn lan_ping_key(db: &Db, uid: &str) -> Result<String> {
    db.connection().query_row(
        "SELECT pubkey FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND enabled = 1",
        [uid],
        |r| r.get(0),
    )
}

pub(super) fn remove_lan_peer(db: &mut Db, uid: &str) -> Result<bool> {
    let tx = db.connection().unchecked_transaction()?;
    tx.execute("DELETE FROM sync_cursor WHERE device_row IN (
        SELECT id FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND (enabled = 0 OR status = 'offline'))", [uid])?;
    let removed = tx.execute("DELETE FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND (enabled = 0 OR status = 'offline')", [uid])? == 1;
    tx.commit()?;
    Ok(removed)
}
