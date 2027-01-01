use super::*;
use clip_store::db::sync_v2::log as v2;

pub(super) fn set_attachment_scope(db: &Db, enabled: bool) -> Result<()> {
    records::set_attachment_scope(db.connection(), enabled)
}

pub(super) fn set_notes_scope(db: &Db, enabled: bool) -> Result<()> {
    records::set_notes_scope(db.connection(), enabled)
}

pub(super) fn set_pins_scope(db: &Db, enabled: bool) -> Result<()> {
    records::set_pins_scope(db.connection(), enabled)
}

pub(super) fn set_source_scope(db: &Db, scope: &clip_store::settings::SyncSettings) -> Result<()> {
    records::set_source_scope(db.connection(), scope)
}

pub(super) fn save_publish_scope(
    db: &Db,
    scope: &clip_store::settings::SyncSettings,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let scope_error = |err| format!("保存同步范围失败：{err}");
    let tx = db
        .connection()
        .unchecked_transaction()
        .map_err(scope_error)?;
    db.set_attachment_scope(scope.publish_attachments)
        .map_err(scope_error)?;
    db.set_notes_scope(scope.publish_notes_categories)
        .map_err(scope_error)?;
    db.set_pins_scope(scope.publish_pins_favorites)
        .map_err(scope_error)?;
    db.set_source_scope(scope).map_err(scope_error)?;
    save()?;
    tx.commit().map_err(scope_error)
}

pub(super) fn can_publish_attachments(db: &Db) -> Result<bool> {
    records::can_publish_attachments(db.connection())
}

/// 保留同步日志的父版本，但不在重新开启时应用已经收到的旧设置。
pub(super) fn mark_settings_scope_boundary(db: &Db) -> Result<()> {
    let conn = db.connection();
    if v2::active(conn)? {
        v2::mark_setting_boundary(conn)
    } else {
        records::mark_settings_scope_boundary(conn)
    }
}

/// 默认值不发布首版，避免一台新设备仅凭默认配置就制造分叉。
pub(super) fn journal_settings(
    db: &mut Db,
    before: &clip_store::settings::Settings,
    after: &clip_store::settings::Settings,
    seed: bool,
) -> Result<()> {
    if !before.sync.sync_allowed_settings || !after.sync.sync_allowed_settings {
        return Ok(());
    }
    let tx = db.connection().unchecked_transaction()?;
    if seed && records::has_settings_scope_boundary(&tx)? {
        return Ok(());
    }
    if !records::journal_active(&tx)? && !v2::active(&tx)? {
        return Ok(());
    }
    let device = records::local_sync_stream(&tx)?;
    let pending = if seed { pending_settings(&tx)?.0 } else { Pending::new() };
    for (old, value) in Setting::snapshot(before)
        .into_iter()
        .zip(Setting::snapshot(after))
    {
        if old == value || !value.valid() || pending.contains_key(value.key()) {
            continue;
        }
        append_setting(&tx, &device, &value, seed)?;
    }
    tx.commit()
}

use crate::sync_settings::Setting;
type Pending = std::collections::BTreeMap<String, (Setting, Setting)>;
const SETTINGS_QUIET_MS: i64 = 1000;

fn pending_settings(conn: &rusqlite::Connection) -> Result<(Pending, i64)> {
    match records::pending_settings(conn)? {
        Some((json, at)) => Ok((serde_json::from_str(&json).map_err(json_error)?, at)),
        None => Ok((Pending::new(), 0)),
    }
}

fn json_error(err: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(err))
}

pub(super) fn stage_settings(
    db: &Db,
    before: &clip_store::settings::Settings,
    after: &clip_store::settings::Settings,
) -> Result<bool> {
    let conn = db.connection();
    if !before.sync.sync_allowed_settings || !after.sync.sync_allowed_settings {
        records::clear_pending_settings(conn)?;
        return Ok(false);
    }
    let changes: Vec<_> = Setting::snapshot(before).into_iter().zip(Setting::snapshot(after))
        .filter(|(old, value)| old != value && value.valid())
        .collect();
    if changes.is_empty() {
        return Ok(false);
    }
    let (mut pending, _) = pending_settings(conn)?;
    for (old, value) in changes {
        let key = value.key();
        pending.entry(key.to_owned()).and_modify(|pair| pair.1 = value.clone())
            .or_insert((old, value));
        if pending[key].0 == pending[key].1 {
            pending.remove(key);
        }
    }
    if pending.is_empty() {
        records::clear_pending_settings(conn)?;
        return Ok(false);
    }
    records::save_pending_settings(conn, &serde_json::to_string(&pending).map_err(json_error)?, now_ms())?;
    Ok(true)
}

pub(super) fn flush_settings(db: &Db, force: bool) -> Result<Option<std::time::Duration>> {
    let tx = db.connection().unchecked_transaction()?;
    let (pending, edited_at) = pending_settings(&tx)?;
    if pending.is_empty() {
        return Ok(None);
    }
    let remaining = edited_at.saturating_add(SETTINGS_QUIET_MS)
        .saturating_sub(now_ms()).clamp(0, SETTINGS_QUIET_MS);
    if !force && remaining != 0 {
        return Ok(Some(std::time::Duration::from_millis(remaining as u64)));
    }
    if !records::journal_active(&tx)? && !v2::active(&tx)? {
        return Ok(None);
    }
    let device = records::local_sync_stream(&tx)?;
    for (_, value) in pending.values() {
        append_setting(&tx, &device, value, false)?;
    }
    records::clear_pending_settings(&tx)?;
    tx.commit()?;
    Ok(None)
}

pub(super) fn reseed_v1_settings(
    conn: &rusqlite::Connection, device: &str, settings: &clip_store::settings::Settings,
) -> Result<()> {
    if settings.sync.sync_allowed_settings {
        for value in Setting::snapshot(settings).into_iter().filter(Setting::valid) {
            append_setting(conn, device, &value, false)?;
        }
    }
    Ok(())
}

fn append_setting(
    conn: &rusqlite::Connection,
    device: &str,
    value: &Setting,
    seed: bool,
) -> Result<()> {
    let key = value.key();
    let payload = serde_json::to_string(value).map_err(json_error)?;
    if v2::active(conn)? {
        return v2::append_setting(conn, key, &payload, seed);
    }
    conn.execute(
            "WITH head AS (SELECT change_id, rev, COALESCE(CASE WHEN payload ->> '$.other_parent' IS NOT NULL
                   THEN payload ->> '$.value' END, payload) AS value
                 FROM sync_change WHERE entity = 'setting' AND uid = ?1 ORDER BY seq DESC LIMIT 1),
             next AS (SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0) + 1 AS seq,
                             ?5 AS device)
             INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
             SELECT seq, device || ':' || seq, device, seq, (SELECT change_id FROM head), 'setting', ?1, 'put',
                    COALESCE((SELECT rev FROM head), 0) + 1, ?3, ?2 FROM next
             WHERE NOT EXISTS(SELECT 1 FROM head WHERE ?4 OR value = ?2)",
            rusqlite::params![key, payload, now_ms(), seed, device],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_store::settings::Settings;

    #[test]
    fn rapid_settings_edits_publish_only_final_values_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.db");
        let mut db = crate::open_sync_test_db(&path).unwrap();
        db.start_sync_journal().unwrap();
        let original = Settings::default();
        let mut middle = original.clone();
        middle.radius_scale = 140;
        middle.card_scale = 120;
        middle.theme = "silver".into();
        assert!(stage_settings(&db, &original, &middle).unwrap());
        let mut latest = middle.clone();
        latest.radius_scale = 180;
        latest.card_scale = original.card_scale;
        latest.theme = "graphite".into();
        assert!(stage_settings(&db, &middle, &latest).unwrap());
        assert!(flush_settings(&db, false).unwrap().is_some());
        assert!(db.next_sync_change(0, 4096).unwrap().is_none());
        drop(db);

        let db = crate::open_sync_test_db(&path).unwrap();
        assert!(flush_settings(&db, true).unwrap().is_none());
        let mut local = original;
        db.overlay_sync_settings(&mut local).unwrap();
        assert_eq!(local.radius_scale, 180);
        assert_eq!(local.card_scale, latest.card_scale);
        assert_eq!(local.theme, "graphite");
        let count: i64 = db.connection().query_row(
            "SELECT COUNT(*) FROM sync_change WHERE entity = 'setting'",
            [],
            |row| row.get(0),
        ).unwrap();
        assert_eq!(count, 2);
    }
}

pub(super) fn overlay_sync_settings(
    db: &Db,
    settings: &mut clip_store::settings::Settings,
) -> Result<()> {
    use crate::sync_settings::{Setting, parse};
    if !settings.sync.sync_allowed_settings {
        return Ok(());
    }
    let conn = db.connection();
    // 新库尚未启用字段同步，也没有旧日志，保留磁盘设置。
    let active = v2::active(conn)?;
    if !active && !records::has_legacy(conn)? { return Ok(()); }
    let mut head = if active {
        v2::prepare_setting(conn)?
    } else {
        records::prepare_settings_head(conn)?
    };
    for current in Setting::snapshot(settings) {
        let raw: Option<String> = head
            .query_row([current.key()], |row| row.get(0))
            .optional()?;
        if let Some(value) = raw.and_then(|raw| parse(current.key(), &raw)) {
            value.apply(settings);
        }
    }
    Ok(())
}
