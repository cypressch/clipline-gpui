use super::*;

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
    records::mark_settings_scope_boundary(db.connection())
}

/// 默认值不发布首版，避免一台新设备仅凭默认配置就制造分叉。
pub(super) fn journal_settings(
    db: &mut Db,
    before: &clip_store::settings::Settings,
    after: &clip_store::settings::Settings,
    seed: bool,
) -> Result<()> {
    use crate::sync_settings::Setting;
    if !before.sync.sync_allowed_settings || !after.sync.sync_allowed_settings {
        return Ok(());
    }
    let tx = db.connection().unchecked_transaction()?;
    if seed && records::has_settings_scope_boundary(&tx)? {
        return Ok(());
    }
    if !records::journal_active(&tx)? {
        return Ok(());
    }
    let device = records::local_sync_stream(&tx)?;
    for (old, value) in Setting::snapshot(before)
        .into_iter()
        .zip(Setting::snapshot(after))
    {
        if old == value || !value.valid() {
            continue;
        }
        let key = value.key();
        let payload = serde_json::to_string(&value)
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
        tx.execute(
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
    }
    tx.commit()
}

pub(super) fn overlay_sync_settings(
    db: &Db,
    settings: &mut clip_store::settings::Settings,
) -> Result<()> {
    use crate::sync_settings::{Setting, parse};
    let mut head = records::prepare_settings_head(db.connection())?;
    if !settings.sync.sync_allowed_settings {
        return Ok(());
    }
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
