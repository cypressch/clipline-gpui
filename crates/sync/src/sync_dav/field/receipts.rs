//! 只回读已认证的字段包，不访问媒体对象、不重复应用业务变更。
use super::{FieldDav, LogError, Seed};
use crate::{sync_activity::{DavStep, Round}, sync_v2::Change};
use clip_store::db::{self, sync_records as records, sync_v2::log};
use rusqlite::{OptionalExtension, Transaction};

fn verify(tx: &Transaction<'_>, root: &str, changes: &[Change]) -> rusqlite::Result<()> {
    for change in changes {
        let id = &change.head.id;
        if !log::field_seen(tx, root, id)? {
            continue;
        }
        let Some(raw) = log::header(tx, id)? else {
            continue;
        };
        if serde_json::from_str(&raw).ok().as_ref() != Some(&change.head) {
            continue;
        }
        let mut exact = change.clone();
        exact.fields.clear();
        for (family, payload) in log::fields(tx, id)? {
            let Ok(field) = serde_json::from_value(serde_json::Value::String(family)) else {
                continue;
            };
            if let Some(remote) = change.fields.get(&field)
                && serde_json::from_str::<serde_json::Value>(&payload)
                    .ok()
                    .as_ref()
                    == Some(remote)
            {
                exact.fields.insert(field, remote.clone());
            }
        }
        super::confirm_fields(tx, root, &exact)?;
    }
    Ok(())
}

impl FieldDav<'_> {
    pub(super) fn repair_receipts(
        &self,
        seed: &Seed,
        root: &str,
        activity: &Round,
    ) -> Result<(), LogError> {
        let key = format!("sync_v2_receipts:{root}");
        let state = db::with(|db| records::read_dav_bundle_state(db.connection(), &key))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        if !matches!(state.as_deref(), Some("base" | "logs")) {
            return Ok(());
        }
        activity.dav_step(DavStep::RepairReceipts);
        if state.as_deref() == Some("base") {
            let Some(base) = self.read_base(seed)? else {
                return Ok(());
            };
            save(seed, root, &base, &key, "logs")?;
        }
        for _ in 0..4 {
            if activity.maintenance_should_stop() {
                break;
            }
            let next=db::with(|db|db.connection().query_row(
                "SELECT key,value->>0,value->>1 FROM meta WHERE key GLOB ?1 OR key GLOB ?2 ORDER BY key LIMIT 1",
                [format!("sync_v2_replay:dav:field:wire:{root}:*"),format!("sync_v2_replay:dav:field:pull:{root}:*")],
                |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).optional())
                .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
            let Some((lane, after, end)) = next else {
                save(seed, root, &[], &key, "done")?;
                break;
            };
            let peer = lane.rsplit_once(':').ok_or(LogError::Diverged)?.1;
            let batch = self.read_log(seed, peer, after, end)?;
            let progress = format!("[{},{end}]", batch.end());
            save(
                seed,
                root,
                batch.changes(),
                &lane,
                if batch.end() == end { "" } else { &progress },
            )?;
        }
        Ok(())
    }
}

fn save(
    seed: &Seed,
    root: &str,
    changes: &[Change],
    key: &str,
    value: &str,
) -> Result<(), LogError> {
    db::with(|db| {
        let tx = db.connection().unchecked_transaction()?;
        let raw = records::read_dav_bundle_state(&tx, &format!("sync_v2_field_seed:{root}"))?;
        if raw
            .and_then(|s| serde_json::from_str::<Seed>(&s).ok())
            .as_ref()
            != Some(seed)
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        verify(&tx, root, changes)?;
        if value.is_empty() {
            records::delete_dav_bundle_state(&tx, key)?;
        } else {
            records::write_dav_bundle_state(&tx, key, value)?;
        }
        tx.commit()
    })
    .ok_or(LogError::DbUnavailable)?
    .map_err(LogError::Database)?;
    clip_store::hooks::reload_from_disk();
    Ok(())
}
