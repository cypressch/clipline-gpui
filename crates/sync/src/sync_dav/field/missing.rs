use std::path::Path;

use clip_store::{
    db::{self, sync_records},
    settings::SyncChunkSize,
};
use rusqlite::{Connection, Error, Result};

use super::{FieldDav, LogError};
use crate::{sync_activity::{DavStep, Round}, sync_object::ImageObject};

type Descriptor = (String, u64, String);

fn prefix(namespace: &str) -> String {
    format!("sync_v2_field_missing:{namespace}:")
}

// 与已应用的元数据及水位同事务保存，重启后仍可补取。
pub(crate) fn remember<'a>(
    conn: &Connection,
    namespace: &str,
    objects: impl IntoIterator<Item = &'a ImageObject>,
) -> Result<()> {
    remember_objects(conn, &prefix(namespace), objects)
}

pub(super) fn remember_uploads<'a>(
    conn: &Connection,
    namespace: &str,
    objects: impl IntoIterator<Item = &'a ImageObject>,
) -> Result<()> {
    remember_objects(conn, &upload_prefix(namespace), objects)
}

fn upload_prefix(namespace: &str) -> String {
    format!("sync_v2_field_upload:{namespace}:")
}

fn remember_objects<'a>(
    conn: &Connection,
    prefix: &str,
    objects: impl IntoIterator<Item = &'a ImageObject>,
) -> Result<()> {
    for object in objects {
        let descriptor = object.descriptor();
        let key = format!("{prefix}{}", descriptor.0);
        let value = serde_json::to_string(&descriptor).map_err(|_| Error::InvalidQuery)?;
        sync_records::write_dav_bundle_state(conn, &key, &value)?;
    }
    Ok(())
}

fn pending(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    conn.prepare("SELECT key,value FROM meta WHERE key GLOB ?1 ORDER BY updated_at,key LIMIT 1")?
        .query_map([format!("{prefix}*")], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

fn read_object(value: &str) -> std::result::Result<ImageObject, LogError> {
    let (sha, bytes, mime): Descriptor =
        serde_json::from_str(value).map_err(|_| LogError::Diverged)?;
    ImageObject::new(&sha, bytes, &mime).ok_or(LogError::Diverged)
}

impl FieldDav<'_> {
    pub(super) fn retry_baseline_upload(
        &self,
        namespace: &str,
        root: &Path,
        target: i64,
        size: SyncChunkSize,
        activity: &Round,
    ) -> std::result::Result<(), LogError> {
        let entries = db::with(|db| pending(db.connection(), &upload_prefix(namespace)))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        for (key, value) in entries {
            activity.dav_step(DavStep::RetryAssets);
            let object = read_object(&value)?;
            let result = self.upload_object(root, target, size, &object, activity);
            db::with(|db| {
                if result.is_ok() {
                    sync_records::delete_dav_bundle_state(db.connection(), &key)
                } else {
                    sync_records::write_dav_bundle_state(db.connection(), &key, &value)
                }
            })
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
            result?;
            clip_store::hooks::reload_from_disk();
        }
        Ok(())
    }

    pub(super) fn retry_missing(
        &self,
        namespace: &str,
        root: &Path,
        activity: &Round,
    ) -> std::result::Result<(), LogError> {
        let entries = db::with(|db| pending(db.connection(), &prefix(namespace)))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        for (key, value) in entries {
            activity.dav_step(DavStep::RetryAssets);
            let object = read_object(&value)?;
            let still_missing = self.restore_objects(root, [&object], activity)?;
            db::with(|db| {
                if still_missing.is_empty() {
                    sync_records::delete_dav_bundle_state(db.connection(), &key)
                } else {
                    sync_records::write_dav_bundle_state(db.connection(), &key, &value)
                }
            })
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
            if still_missing.is_empty() {
                clip_store::history::refresh_asset_paths();
                clip_store::hooks::reload_from_disk();
            }
        }
        Ok(())
    }
}
