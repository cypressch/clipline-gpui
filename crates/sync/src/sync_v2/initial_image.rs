//! 初始包的图片关系可等待本机冲突裁决，不阻断其他记录的提交。
use std::{collections::BTreeSet, path::Path};

use clip_store::db::{sync_records, sync_v2::log};
use rusqlite::{Connection, Error, Result, Transaction};
use serde_json::Value;

use super::{Change, Field, Header};

const PREFIX: &str = "sync_v2_initial_image:";

pub(super) fn defer_if_blocked(tx: &Transaction<'_>, change: &Change) -> Result<bool> {
    let Some(link) = change.fields.get(&Field::Image) else {
        return Ok(false);
    };
    if ready(tx, &change.head.uid, link)? {
        return Ok(false);
    }
    sync_records::write_dav_bundle_state(
        tx,
        &format!("{PREFIX}{}", change.head.id),
        &change.head.id,
    )?;
    Ok(true)
}

fn ready(conn: &Connection, uid: &str, link: &Value) -> Result<bool> {
    let image = link["image_uid"].as_str().ok_or(Error::InvalidQuery)?;
    sync_records::picture_link_ready(conn, uid, image, link["thumb_uid"].as_str())
}

pub(crate) fn retry(conn: &Connection, root: &Path) -> Result<bool> {
    let pending = conn
        .prepare_cached(
            "SELECT key,value FROM meta WHERE key GLOB ?1 ORDER BY updated_at,key LIMIT 32",
        )?
        .query_map([format!("{PREFIX}*")], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    if pending.is_empty() {
        return Ok(false);
    }
    let tx = Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let applying = log::begin_apply(&tx)?;
    let mut changed = false;
    for (key, id) in pending {
        if log::is_current(&tx, &id)? {
            let raw = log::header(&tx, &id)?.ok_or(Error::InvalidQuery)?;
            let head: Header = serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?;
            let fields = log::fields(&tx, &id)?
                .into_iter()
                .map(|(field, raw)| {
                    Ok((
                        serde_json::from_value(Value::String(field))
                            .map_err(|_| Error::InvalidQuery)?,
                        serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?,
                    ))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
            let link = fields.get(&Field::Image).ok_or(Error::InvalidQuery)?;
            if !ready(&tx, &head.uid, link)? {
                sync_records::write_dav_bundle_state(&tx, &key, &id)?;
                continue;
            }
            crate::db::sync::incoming::v2::apply(
                &tx,
                root,
                &Change { head, fields },
                &BTreeSet::new(),
            )?;
            changed = true;
        }
        sync_records::delete_dav_bundle_state(&tx, &key)?;
    }
    log::end_apply(&tx, applying)?;
    tx.commit()?;
    Ok(changed)
}
