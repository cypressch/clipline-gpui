use super::*;
use crate::sync_dav::{FieldFault, FieldOutcome};
use db::sync_v2::log;
use rusqlite::Connection;

fn state(conn: &Connection, namespace: &str) -> rusqlite::Result<Option<String>> {
    db::sync_records::read_dav_bundle_state(conn, &format!("sync_dav_field_level:{namespace}"))
}

pub(super) fn field_enable_pending(root: &Path) -> bool {
    let Some(namespace) = dav_root_id(root) else {
        return false;
    };
    db::with(|db| state(db.connection(), &namespace))
        .and_then(Result::ok)
        .flatten()
        .as_deref()
        == Some("field-pending")
}

fn registered_field_state() -> Option<String> {
    let namespace = dav_root_id(&clip_store::paths::data_dir())?;
    db::with(|db| state(db.connection(), &namespace))
        .and_then(Result::ok)
        .flatten()
}

pub fn webdav_field_level() -> bool {
    registered_field_state().as_deref() == Some("field")
}

pub fn webdav_field_detached() -> bool {
    matches!(
        registered_field_state().as_deref(),
        Some("field-detached" | "field-exiting")
    )
}

pub fn continue_upgrade() -> Result<FieldOutcome, FieldFault> {
    let _dav = RUN.try_lock().map_err(|_| FieldFault::Busy)?;
    upgrade_locked()
}

pub(super) fn upgrade_locked() -> Result<FieldOutcome, FieldFault> {
    let _lan = crate::sync_lan_service::TRANSFER.try_lock().map_err(|_| FieldFault::Busy)?;
    let root = clip_store::paths::data_dir();
    let config = load_config(&root).map_err(|_| FieldFault::Connection)?;
    let namespace = &config.namespace;
    let key = format!("sync_dav_field_level:{namespace}");
    let (active, local, saved) = db::with(|db| {
        let conn = db.connection();
        let active = log::active(conn).map_err(|_| FieldFault::LocalState)?;
        db.dav_sync_state(namespace)
            .map_err(|_| FieldFault::LocalState)?;
        let local =
            db::sync_records::local_sync_stream(conn).map_err(|_| FieldFault::LocalState)?;
        let saved = state(conn, namespace).map_err(|_| FieldFault::LocalState)?;
        if saved.as_deref() != Some("field") {
            let (conflicts, pending) =
                log::field_blockers(conn).map_err(|_| FieldFault::LocalState)?;
            if conflicts != 0 {
                return Err(FieldFault::UnresolvedConflict(conflicts));
            }
            if pending {
                return Err(FieldFault::LocalBlocked);
            }
        }
        Ok((active, local, saved))
    })
    .ok_or(FieldFault::LocalState)??;

    if saved.as_deref() == Some("field") {
        return if active { Ok(FieldOutcome::Active) } else { Err(FieldFault::LocalState) };
    }
    if matches!(saved.as_deref(), Some("field-exiting" | "field-detached" | "left")) {
        return Err(FieldFault::CleanupRequired);
    }
    let endpoint = Endpoint::parse(&config.endpoint).map_err(|_| FieldFault::Connection)?;
    let credentials = (config.account.as_str(), config.app_password.as_str());
    let keys = endpoint
        .unlock_cached(credentials, &config.sync_password)
        .map_err(|_| FieldFault::Connection)?;
    if endpoint.namespace(&keys, credentials.0) != *namespace {
        return Err(FieldFault::Authority);
    }
    save_field_level(&key, "field-pending")?;
    let result = endpoint.enable_compact_field(credentials, &keys, &local, &root)?;
    clip_store::hooks::reload_from_disk();
    Ok(result)
}

fn save_field_level(key: &str, value: &str) -> Result<(), FieldFault> {
    db::with(|db| db::sync_records::write_dav_bundle_state(db.connection(), key, value))
        .and_then(Result::ok)
        .ok_or(FieldFault::LocalState)
}
