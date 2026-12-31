//! LAN 自动批次的本地范围判定。线上记录只保留或跳过，原样交给批次编解码。
use super::{Change, SyncDbExt as _, incoming};
use crate::sync_batch::Batch;
use clip_store::{
    db::{Db, device_scope as store, sync_records},
    settings::SyncChunkSize,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use store::Groups;

#[cfg(test)]
mod tests;

const ATTACHMENTS: u8 = 1;
const NOTES: u8 = 2;
const PINS: u8 = 4;
const SOURCE: u8 = 8;
const ICONS: u8 = 16;
const SETTINGS: u8 = 32;

fn allows(groups: Groups, required: u8) -> bool {
    let permitted = u8::from(groups.attachments) * ATTACHMENTS
        | u8::from(groups.notes_categories) * NOTES
        | u8::from(groups.pins_favorites) * PINS
        | u8::from(groups.source) * SOURCE
        | u8::from(groups.source && groups.source_icons) * ICONS
        | u8::from(groups.settings) * SETTINGS;
    required & !permitted == 0
}

fn classify(entity: &str, value: &Value) -> u8 {
    match entity {
        "image" | "asset" => ATTACHMENTS,
        "note" | "category" => NOTES,
        "top" => PINS,
        "setting" => SETTINGS,
        "item" => {
            let mut mask = 0;
            if value["kind"].as_i64() == Some(3) {
                mask |= ATTACHMENTS;
            }
            if nonempty(&value["category_uid"]).is_some() {
                mask |= NOTES;
            }
            if value["pinned"].as_i64() == Some(1) {
                mask |= PINS;
            }
            if nonempty(&value["source"]["name"]).is_some() {
                mask |= SOURCE;
            }
            if value["source"]["icon"].is_string() {
                mask |= SOURCE | ICONS;
            }
            mask
        }
        _ => 0,
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

struct Record<'a> {
    change: &'a Change,
    payload: Value,
    resolved: Option<Value>,
}

impl<'a> Record<'a> {
    fn new(change: &'a Change) -> Result<Self> {
        let payload: Value =
            serde_json::from_str(&change.payload).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let resolved = if change.payload.starts_with("{\"other_parent\":") {
            let raw = payload["value"]
                .as_str()
                .ok_or(rusqlite::Error::InvalidQuery)?;
            Some(serde_json::from_str(raw).map_err(|_| rusqlite::Error::InvalidQuery)?)
        } else {
            None
        };
        Ok(Self {
            change,
            payload,
            resolved,
        })
    }

    fn value(&self) -> &Value {
        self.resolved.as_ref().unwrap_or(&self.payload)
    }

    fn mask(&self) -> u8 {
        classify(&self.change.entity, self.value())
    }

    fn parents(&self) -> impl Iterator<Item = &str> {
        [
            self.change.parent_change_id.as_deref(),
            self.resolved
                .as_ref()
                .and_then(|_| nonempty(&self.payload["other_parent"])),
            self.resolved
                .as_ref()
                .and_then(|_| nonempty(&self.payload["image_head"])),
        ]
        .into_iter()
        .flatten()
    }

    fn entities(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let value = self.value();
        let entity = self.change.entity.as_str();
        let put = self.change.op == "put";
        [
            (
                matches!(entity, "image" | "note" | "top" | "paste"),
                "item",
                Some(self.change.uid.as_str()),
            ),
            (
                entity == "item" && put,
                "category",
                nonempty(&value["category_uid"]),
            ),
            (
                entity == "image" && put,
                "asset",
                nonempty(&value["image_uid"]),
            ),
            (
                entity == "image" && put,
                "asset",
                nonempty(&value["thumb_uid"]),
            ),
        ]
        .into_iter()
        .filter_map(|(used, entity, uid)| {
            if used {
                uid.map(|uid| (entity, uid))
            } else {
                None
            }
        })
    }
}

pub(super) fn save_skip(
    conn: &Connection,
    target: i64,
    direction: &str,
    end: i64,
    change: &Change,
    reason: &'static str,
) -> Result<()> {
    store::remember_skip(
        conn,
        target,
        direction,
        end,
        store::Skip {
            seq: change.seq,
            id: &change.change_id,
            origin: &change.origin_device,
            entity: &change.entity,
            uid: &change.uid,
            reason,
        },
    )
}

#[cfg(test)]
pub(crate) fn receive_scope(db: &Db, target: i64) -> Result<Option<Groups>> {
    Ok(store::snapshot(db.connection(), target)?
        .0
        .map(|scope| scope.receive))
}

fn entity_live(conn: &Connection, entity: &str, uid: &str) -> Result<bool> {
    match entity {
        "item" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM item WHERE deleted_at IS NULL AND
              (uid=?1 OR uid=(SELECT local_uid FROM sync_card_alias WHERE remote_uid=?1)))",
            [uid],
            |r| r.get(0),
        ),
        "category" => Ok(sync_records::category_id(conn, uid)?.is_some()),
        "asset" => conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM asset WHERE uid=?1 AND deleted_at IS NULL)",
            [uid],
            |r| r.get(0),
        ),
        _ => Ok(false),
    }
}

fn known_id(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_change WHERE change_id=?1
            UNION ALL SELECT 1 FROM sync_conflict WHERE CASE WHEN json_valid(remote_json)
                THEN json_extract(remote_json,'$.change_id') END=?1)",
        [id],
        |r| r.get(0),
    )
}

pub(crate) type Skips = BTreeMap<usize, &'static str>;

pub(crate) fn receive_plan(
    db: &Db,
    target: i64,
    groups: Option<Groups>,
    batch: &Batch,
) -> std::result::Result<(Skips, BTreeSet<usize>), incoming::Error> {
    let conn = db.connection();
    let mut skips = Skips::new();
    let mut duplicates = BTreeSet::new();
    if groups.is_none() && !store::has_receive_skips(conn)? {
        return Ok((skips, duplicates));
    }
    let mut denied_ids = BTreeSet::new();
    let mut denied_entities = BTreeSet::new();
    let mut accepted_ids = BTreeSet::new();
    let mut accepted_entities = BTreeSet::new();
    let local = sync_records::local_sync_stream(conn)?;
    for (index, change) in batch.changes().iter().enumerate() {
        if incoming::existing_change(conn, change, &local)? {
            duplicates.insert(index);
            continue;
        }
        let record = Record::new(change)?;
        let mut reason = if store::skipped(conn, target, "receive", &change.change_id)?
            || denied_ids.contains(change.change_id.as_str())
        {
            Some("previous")
        } else {
            groups
                .filter(|group| !allows(*group, record.mask()))
                .map(|_| "scope")
        };
        if reason.is_none() {
            for id in record.parents() {
                if !accepted_ids.contains(id)
                    && !known_id(conn, id)?
                    && (denied_ids.contains(id) || store::receive_dependency_skipped(conn, id)?)
                {
                    reason = Some("dependency");
                    break;
                }
            }
        }
        if reason.is_none() {
            for (entity, uid) in record.entities() {
                if !accepted_entities.contains(&(entity, uid))
                    && !entity_live(conn, entity, uid)?
                    && (denied_entities.contains(&(entity, uid))
                        || store::skipped_entity(conn, entity, uid)?)
                {
                    reason = Some("dependency");
                    break;
                }
            }
        }
        if let Some(reason) = reason {
            skips.insert(index, reason);
            denied_ids.insert(change.change_id.as_str());
            denied_entities.insert((change.entity.as_str(), change.uid.as_str()));
        } else {
            accepted_ids.insert(change.change_id.as_str());
            if change.op == "put" {
                accepted_entities.insert((change.entity.as_str(), change.uid.as_str()));
            }
        }
    }
    Ok((skips, duplicates))
}

pub(crate) fn acknowledge(db: &Db, target: i64, after: i64, end: i64) -> Result<()> {
    let tx = db.connection().unchecked_transaction()?;
    let matches = store::send_state(&tx, target)?
        .is_some_and(|saved| saved.after == Some(after) && saved.end == Some(end));
    if !matches || !db.confirm_sync_push(target, end)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    store::confirm_waiting(&tx, target, end)?;
    store::clear_batch(&tx, target)?;
    tx.commit()
}

#[cfg(test)]
pub(crate) fn outgoing(
    db: &Db,
    target: i64,
    peer: &str,
    sent: i64,
    after: i64,
    size: SyncChunkSize,
) -> Result<Option<Batch>> {
    outgoing_with(db, target, peer, sent, after, size, true)
}

pub(crate) fn outgoing_v1(
    db: &Db, target: i64, peer: &str, sent: i64, after: i64, size: SyncChunkSize,
) -> Result<Option<Batch>> {
    outgoing_with(db, target, peer, sent, after, size, false)
}

fn outgoing_with(
    db: &Db, target: i64, peer: &str, sent: i64, after: i64, size: SyncChunkSize, scoped: bool,
) -> Result<Option<Batch>> {
    let tx = db.connection().unchecked_transaction()?;
    let (scope, revision) = store::snapshot(&tx, target)?;
    let scope = if scoped { scope } else { None };
    let state = store::send_state(&tx, target)?;
    if after < sent {
        return Err(rusqlite::Error::InvalidQuery);
    }
    if after > sent {
        let recorded = state
            .as_ref()
            .is_some_and(|saved| saved.after == Some(sent) && saved.end == Some(after));
        if !recorded || !db.confirm_sync_push(target, after)? {
            return Err(rusqlite::Error::InvalidQuery);
        }
        store::confirm_waiting(&tx, target, after)?;
        store::clear_batch(&tx, target)?;
    }
    let mut boundary = if scoped { state.map_or(after, |saved| after.max(saved.examined)) } else { after };
    let mut examined = boundary;
    let mut waiting = false;
    let filter = scoped && (scope.is_some() || store::has_send_skips(&tx, target)?);
    // 一轮跨过多个纯拒绝页，但不长时间占用数据库。
    for _ in 0..8 {
        let Some(batch) =
            Batch::read_outgoing(db, examined, size).map_err(|_| rusqlite::Error::InvalidQuery)?
        else {
            store::save_batch(&tx, target, revision, boundary, None)?;
            tx.commit()?;
            return Ok(None);
        };
        let batch = batch
            .supported_prefix()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let scanned = batch.cursor();
        let strict = scope.is_some();
        let permitted = scope.map_or(Groups::ALL, |data| data.send);
        let mut accepted = BTreeSet::new();
        let mut deferred = false;
        let filtered = batch.filter_lan(after, |change| {
            if !filter {
                return Ok(true);
            }
            if store::skipped(&tx, target, "send", &change.change_id)? {
                return Ok(false);
            }
            let record = Record::new(change)?;
            let reason = if !allows(permitted, record.mask()) {
                Some("scope")
            } else if !dependencies_to_send(&tx, target, peer, after, strict, &accepted, &record)? {
                Some("dependency")
            } else {
                None
            };
            if let Some(reason) = reason {
                // 依赖未确认时保留可重试窗口，直到水位因后续有效记录自然跨过。
                let temporary =
                    reason == "dependency" && !permanent_parent_skip(&tx, target, &record)?;
                deferred |= temporary;
                save_skip(
                    &tx,
                    target,
                    "send",
                    scanned,
                    change,
                    if temporary { "waiting" } else { reason },
                )?;
                return Ok(false);
            }
            store::forget_waiting(&tx, target, &change.change_id)?;
            accepted.insert(change.change_id.clone());
            Ok(true)
        })?;
        let evidence = (!filtered.changes().is_empty()).then(|| (after, filtered.cursor()));
        if evidence.is_some() {
            store::save_batch(&tx, target, revision, boundary, evidence)?;
            tx.commit()?;
            return Ok(Some(filtered));
        }
        waiting |= deferred;
        if !waiting {
            boundary = scanned;
        }
        examined = scanned;
    }
    store::save_batch(&tx, target, revision, boundary, None)?;
    tx.commit()?;
    Ok(None)
}

fn permanent_parent_skip(conn: &Connection, target: i64, record: &Record<'_>) -> Result<bool> {
    for id in record.parents() {
        if store::skipped(conn, target, "send", id)? {
            return Ok(true);
        }
    }
    for (entity, uid) in record.entities() {
        if let Some((id, _)) = prior_entity(conn, entity, uid, record.change.seq)?
            && store::skipped(conn, target, "send", &id)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn prior_entity(
    conn: &Connection,
    entity: &str,
    uid: &str,
    before: i64,
) -> Result<Option<(String, i64)>> {
    conn.query_row(
        "SELECT change_id, seq FROM sync_change WHERE entity=?1 AND uid IN (
             SELECT ?2 UNION SELECT local_uid FROM sync_card_alias WHERE remote_uid=?2
             UNION SELECT remote_uid FROM sync_card_alias WHERE local_uid=?2)
         AND seq<?3 ORDER BY seq DESC LIMIT 1",
        params![entity, uid, before],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

fn dependencies_to_send(
    conn: &Connection,
    target: i64,
    peer: &str,
    after: i64,
    strict: bool,
    accepted: &BTreeSet<String>,
    record: &Record<'_>,
) -> Result<bool> {
    let ready = |id: &str, seq: Option<i64>| -> Result<bool> {
        if store::skipped(conn, target, "send", id)? {
            return Ok(false);
        }
        Ok(!strict
            || accepted.contains(id)
            || seq.is_some_and(|s| s <= after)
            || (id.split_once(':').is_some_and(|(origin, _)| origin == peer)
                && known_id(conn, id)?))
    };
    for id in record.parents() {
        let seq = if strict {
            conn.query_row(
                "SELECT seq FROM sync_change WHERE change_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        if !ready(id, seq)? {
            return Ok(false);
        }
    }
    for (entity, uid) in record.entities() {
        match prior_entity(conn, entity, uid, record.change.seq)? {
            Some((id, seq)) if ready(&id, Some(seq))? => {}
            None if !strict => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
}
