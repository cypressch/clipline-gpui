//! 入站日志：业务写入、冲突留档与接收进度共用一个事务。
#![allow(dead_code)]

use super::Change;
use super::SyncDbExt as _;
use crate::storage::sync_batch::Batch;
use crate::storage::sync_batch::valid_device;
use crate::storage::sync_files::FileObject;
use crate::storage::sync_object::ImageObject;
use base64::Engine as _;
use clip_core::model::{Kind, content_hash, preview};
use clip_store::db::Db;
use clip_store::db::item::PREVIEW_CHARS;
use clip_store::db::journal::card_streams;
use clip_store::db::journal::head_filter;
use clip_store::db::new_uid;
use clip_store::db::now_ms;
use image::ImageDecoder as _;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;

#[derive(Debug)]
pub(crate) enum Error {
    Db(rusqlite::Error),
    Payload(serde_json::Error),
    Invalid,
    Unsupported,
    MissingDependency,
    Stale,
    Diverged,
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Payload(error)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    pub changed: usize,
    pub conflicts: usize,
}

/// 应用端同步操作，复用存储库的写连接。
pub(in crate::storage) trait IncomingDbExt {
    fn sync_pull_cursor(&self, target: i64, sender: &str) -> Result<i64, Error>;
    fn apply_sync_batch(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
    ) -> Result<Applied, Error>;
    fn apply_sync_batch_with_images(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
        images: &BTreeSet<ImageObject>,
    ) -> Result<Applied, Error>;
    fn cards_to_send(&self, ids: &[u64]) -> Result<Vec<SentCard>, Error>;
    fn receive_sent_cards(&mut self, peer: &str, cards: Vec<SentCard>) -> Result<usize, Error>;
}

/// 应用界面用同一写连接提交冲突裁决。
pub(crate) trait ConflictDbExt {
    fn resolve_sync_conflict(&mut self, id: i64, choice: ConflictChoice) -> Result<(), Error>;
}

impl ConflictDbExt for Db {
    fn resolve_sync_conflict(&mut self, id: i64, choice: ConflictChoice) -> Result<(), Error> {
        let root = self.root().to_path_buf();
        let publish_attachments = self.can_publish_attachments()?;
        let tx = self.connection().unchecked_transaction()?;
        let saved: Option<(String, String)> = tx.query_row(
            "SELECT local_json ->> '$.change_id', remote_json FROM sync_conflict WHERE id = ?1 AND resolved_at IS NULL",
            [id], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        let (local_id, remote) = saved.ok_or(Error::Stale)?;
        let remote: Change = serde_json::from_str(&remote)?;
        let uid = card_uid(&tx, &remote.entity, &remote.uid)?;
        let head = head_filter(&remote.entity, "?2");
        let local = tx
            .query_row(
                &format!(
                    "SELECT change_id, op, rev, payload, parent_change_id FROM sync_change AS ch
                WHERE entity = ?1 AND {head} ORDER BY seq DESC LIMIT 1"
                ),
                params![remote.entity, uid],
                |r| {
                    Ok(Change {
                        seq: 0,
                        origin_device: String::new(),
                        origin_seq: 0,
                        at: 0,
                        entity: remote.entity.clone(),
                        uid: remote.uid.clone(),
                        change_id: r.get(0)?,
                        op: r.get(1)?,
                        rev: r.get(2)?,
                        payload: r.get(3)?,
                        parent_change_id: r.get(4)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::Stale)?;
        if local.change_id != local_id {
            return Err(Error::Stale);
        }
        let (left, left_merge) = decode(&local)?;
        let (right, right_merge) = decode(&remote)?;
        if skip_file_change(&tx, &remote)? {
            return Err(Error::Unsupported);
        }
        let attachment_conflict = matches!(remote.entity.as_str(), "image" | "asset")
            || matches!(&left, Payload::Item(Item { kind: 3 | 4, .. }))
            || matches!(&right, Payload::Item(Item { kind: 3 | 4, .. }))
            || (matches!(remote.entity.as_str(), "note" | "top")
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind IN (3, 4))",
                    [&remote.uid],
                    |row| row.get::<_, bool>(0),
                )?);
        let publish_pins: bool =
            tx.query_row(&format!("SELECT {}", super::PINS_ON), [], |r| r.get(0))?;
        if (attachment_conflict && !publish_attachments)
            || (remote.entity == "top" && !publish_pins)
            || (remote.entity == "note" && !super::notes_scope_enabled(&tx)?)
        {
            return Err(Error::Unsupported);
        }
        let reference_delete = matches!(remote.entity.as_str(), "image" | "asset")
            && (local.op == "del" || remote.op == "del");
        if (!reference_delete && (!left.can_resolve() || !right.can_resolve()))
            || (local.op == "del" && remote.op == "del")
        {
            return Err(Error::Unsupported);
        }
        if matches!((&left, &right), (Payload::Asset(a), Payload::Asset(b)) if a.kind != b.kind) {
            return Err(Error::Unsupported);
        }
        let is_picture = matches!(&left, Payload::Item(Item { kind: 3, .. }))
            || matches!(&right, Payload::Item(Item { kind: 3, .. }));
        let image_head = if is_picture {
            Some(image_head(&tx, &uid)?.ok_or(Error::MissingDependency)?)
        } else {
            None
        };
        if is_picture && has_image_conflict(&tx, &uid)? {
            return Err(Error::Stale);
        }
        if matches!((&left, &right), (Payload::Item(a), Payload::Item(b)) if a.kind != b.kind && (a.kind >= 3 || b.kind >= 3))
        {
            return Err(Error::Unsupported);
        }
        let left_value = left_merge.map_or(local.payload, |merge| merge.value);
        let right_value = right_merge.map_or(remote.payload, |merge| merge.value);
        let mut copy = None;
        let (op, value, label) = match choice {
            ConflictChoice::Local => (local.op, left_value, "local"),
            ConflictChoice::Remote => (remote.op, right_value, "remote"),
            ConflictChoice::Both => {
                if !matches!((&left, &right), (Payload::Item(a), Payload::Item(b)) if a.kind < 3 && b.kind < 3)
                {
                    return Err(Error::Unsupported);
                }
                copy = Some(right_value);
                (local.op, left_value, "both")
            }
            ConflictChoice::MergeNotes => {
                let (Payload::Note(a), Payload::Note(b)) = (left, right) else {
                    return Err(Error::Unsupported);
                };
                let body = if a.body == b.body {
                    a.body
                } else {
                    format!("{}\n\n{}", a.body, b.body)
                };
                (
                    "put".into(),
                    serde_json::json!({"body": body}).to_string(),
                    "notes",
                )
            }
        };
        // 引用和共享资源的墓碑只允许裁决为保留，不能让现有卡片失去图片。
        if reference_delete && op == "del" {
            return Err(Error::Unsupported);
        }
        let (seq, device): (i64, String) = tx.query_row(
            "SELECT MAX(COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0),
                        COALESCE((SELECT MAX(seq) FROM sync_change), 0)) + 1,
                 (SELECT value FROM meta WHERE key = 'device_id')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let now = now_ms();
        let resolution_seq = seq
            .checked_add(i64::from(copy.is_some()))
            .ok_or(Error::Invalid)?;
        let change = Change {
            seq: resolution_seq,
            change_id: format!("{device}:{resolution_seq}"),
            origin_device: device.clone(),
            origin_seq: resolution_seq,
            parent_change_id: Some(local_id.clone()),
            entity: remote.entity,
            uid,
            op,
            rev: local
                .rev
                .max(remote.rev)
                .checked_add(1)
                .ok_or(Error::Invalid)?,
            at: now,
            payload: if remote.origin_device == DIRECT_ORIGIN && remote.origin_seq == 0 {
                value
            } else {
                serde_json::to_string(&Resolution {
                    other_parent: remote.change_id.clone(),
                    value,
                    image_head,
                })?
            },
        };
        if change.entity == "item" && change.op == "del" && has_child_conflict(&tx, &change.uid)? {
            return Err(Error::Stale);
        }
        if skip_file_change(&tx, &change)? {
            return Err(Error::Unsupported);
        }
        tx.execute("INSERT INTO temp.sync_applying VALUES (1)", [])?;
        // 副本用独立 UID；先发副本再发裁决，分批时也不会先消掉对端正文。
        if let Some(value) = copy {
            let copy = Change {
                seq,
                change_id: format!("{device}:{seq}"),
                origin_device: device,
                origin_seq: seq,
                parent_change_id: None,
                entity: "item".into(),
                uid: format!("both-{}", new_uid()),
                op: "put".into(),
                rev: 1,
                at: now,
                payload: value,
            };
            write_resolution(&tx, &root, &copy)?;
        }
        write_resolution(&tx, &root, &change)?;
        close_pair(
            &tx,
            &change.entity,
            &change.uid,
            &local_id,
            &remote.change_id,
            now,
            label,
        )?;
        tx.execute("DELETE FROM temp.sync_applying", [])?;
        tx.commit()?;
        Ok(())
    }
}

impl IncomingDbExt for Db {
    /// 每个对端日志流有独立的设备行；WebDAV 根目录配置行不充当远端日志流。
    fn sync_pull_cursor(&self, target: i64, sender: &str) -> Result<i64, Error> {
        pull_cursor(self.connection(), target, sender)
    }

    fn apply_sync_batch(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
    ) -> Result<Applied, Error> {
        self.apply_sync_batch_with_images(target, sender, batch, &BTreeSet::new())
    }

    fn apply_sync_batch_with_images(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
        images: &BTreeSet<ImageObject>,
    ) -> Result<Applied, Error> {
        if !valid_device(sender) || batch.sender() != Some(sender) {
            return Err(Error::Invalid);
        }
        let tx = self.connection().unchecked_transaction()?;
        if pull_cursor(&tx, target, sender)? != batch.after() {
            return Err(Error::Stale);
        }
        // 必须先固定本机存量，不能把未入日志的本机版误当作不存在。
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_journal_active' AND value = '1')",
            [],
            |r| r.get(0),
        )?;
        if !active {
            return Err(Error::Stale);
        }
        let last = batch.changes().last().ok_or(Error::Invalid)?;
        let local_device: String =
            tx.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| {
                r.get(0)
            })?;
        let now = now_ms();
        tx.execute("INSERT INTO temp.sync_applying VALUES (1)", [])?;
        let mut applied = Applied::default();
        for change in batch.changes() {
            if skip_file_change(&tx, change)? {
                continue;
            }
            apply(
                &tx,
                self.root(),
                change,
                &local_device,
                now,
                &mut applied,
                images,
            )?;
        }
        tx.execute(
            "INSERT INTO sync_cursor(device_row, pull_seq, remote_head, remote_change_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(device_row) DO UPDATE SET pull_seq = excluded.pull_seq,
                 remote_head = excluded.remote_head, remote_change_id = excluded.remote_change_id,
                 updated_at = excluded.updated_at",
            params![target, last.seq, sender, last.change_id, now],
        )?;
        tx.execute("DELETE FROM temp.sync_applying", [])?;
        tx.commit()?;
        Ok(applied)
    }
    /// 确认时重检本机版本；裁决、日志和冲突状态一次提交。
    fn cards_to_send(&self, ids: &[u64]) -> Result<Vec<SentCard>, Error> {
        if ids.is_empty() || ids.len() > CARD_SEND_LIMIT {
            return Err(Error::Invalid);
        }
        let mut read = self.connection().prepare(&format!(
            "SELECT i.uid, i.kind, i.text, i.content_hash, i.rev,
                    CASE WHEN {} THEN (SELECT name FROM source_app WHERE id = i.source_app_id AND deleted_at IS NULL
                       AND length(trim(name)) BETWEEN 1 AND 255 AND instr(name, '/') = 0
                       AND instr(name, char(92)) = 0 AND instr(name, char(0)) = 0) END, i.paste_count
             FROM item i WHERE i.id = ?1 AND i.deleted_at IS NULL AND i.kind BETWEEN 0 AND 2 AND octet_length(i.text) <= ?2",
            super::SOURCE_ON,
        ))?;
        let mut remaining = CARD_SEND_BYTES;
        ids.iter()
            .map(|id| {
                let card = read.query_row(params![*id as i64, remaining as i64], |r| {
                    Ok(SentCard {
                        uid: r.get(0)?,
                        kind: r.get(1)?,
                        text: r.get(2)?,
                        content_hash: r.get(3)?,
                        rev: r.get(4)?,
                        source: r.get(5)?,
                        paste_count: r.get(6)?,
                    })
                })?;
                remaining -= card.text.len();
                Ok(card)
            })
            .collect()
    }

    fn receive_sent_cards(&mut self, peer: &str, cards: Vec<SentCard>) -> Result<usize, Error> {
        use sha2::{Digest, Sha256};
        if !valid_device(peer)
            || cards.is_empty()
            || cards.len() > CARD_SEND_LIMIT
            || cards.iter().map(|c| c.text.len()).sum::<usize>() > CARD_SEND_BYTES
        {
            return Err(Error::Invalid);
        }
        let tx = self.connection().unchecked_transaction()?;
        let now = now_ms();
        let mut inserted = 0;
        for card in cards {
            if !valid_device(&card.uid) || !(0..=2).contains(&card.kind) {
                return Err(Error::Invalid);
            }
            // 同一设备的同一版正文重发不重复建卡，也不覆盖接收方的后续编辑。
            let mut hash = Sha256::new();
            hash.update(format!(
                "clipline/direct-card/v1/{peer}/{}/{}/",
                card.uid, card.kind
            ));
            hash.update(card.text.as_bytes());
            let digest = hash.finalize();
            let uid = format!("sent-{digest:x}");
            if let (Some(fingerprint), Some(rev)) = (card.content_hash, card.rev) {
                if rev <= 0
                    || rev == i64::MAX
                    || card
                        .source
                        .as_ref()
                        .is_some_and(|s| s.chars().count() > 255 || s.contains(['/', '\\', '\0']))
                    || card.paste_count.is_some_and(|n| n < 0)
                {
                    return Err(Error::Invalid);
                }
                let uid_or_alias = card_uid(&tx, "item", &card.uid)?;
                let local: Option<(i64, i64, String, bool)> = tx
                    .query_row(
                        "SELECT kind, rev, text, deleted_at IS NOT NULL FROM item WHERE uid = ?1",
                        [&uid_or_alias],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?;
                if let Some((kind, local_rev, text, deleted)) = local {
                    if !deleted && rev > local_rev && kind < 3 {
                        if kind == card.kind && text == card.text {
                            tx.execute(
                                "UPDATE item SET rev = ?2 WHERE uid = ?1",
                                params![uid_or_alias, rev],
                            )?;
                        } else if direct_conflict(&tx, &uid_or_alias, &uid, &card, local_rev, now)?
                        {
                            inserted += 1;
                        }
                    }
                    continue;
                }
                // 哈希只缩小查找范围；仍比较正文，避免碰撞或错误指纹认领别的卡。
                let same: Option<String> = tx.query_row(
                    "SELECT uid FROM item WHERE kind = ?1 AND content_hash = ?2 AND text = ?3 AND deleted_at IS NULL
                     ORDER BY id LIMIT 1",
                    params![card.kind, fingerprint, card.text], |r| r.get(0),
                ).optional()?;
                if let Some(same) = same {
                    tx.execute("INSERT OR IGNORE INTO sync_card_alias(remote_uid, local_uid) VALUES (?1, ?2)", params![card.uid, same])?;
                    let source = card
                        .source
                        .as_deref()
                        .and_then(|name| Db::source_app_upsert_at(&tx, name, "", false));
                    inserted += tx.execute("UPDATE item SET source_app_id = COALESCE(source_app_id, ?2), paste_count = MAX(paste_count, ?3)
                        WHERE uid = ?1 AND ((source_app_id IS NULL AND ?2 IS NOT NULL) OR paste_count < ?3)",
                        params![same, source, card.paste_count.unwrap_or(0)])?;
                    continue;
                }
            }
            let known: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 UNION ALL
                  SELECT 1 FROM sync_change WHERE entity = 'item' AND uid = ?1)",
                [&uid],
                |r| r.get(0),
            )?;
            if known {
                continue;
            }
            let item = Payload::Item(Item {
                kind: card.kind,
                text: card.text,
                ts: now,
                pinned: 0,
                category_uid: None,
                paste_count: if card.rev.is_some() {
                    card.paste_count.unwrap_or(0)
                } else {
                    0
                },
                files: None,
                source: if card.rev.is_some() && card.content_hash.is_some() {
                    card.source.map(|name| Source { name, icon: None })
                } else {
                    None
                },
            });
            if item.write(&tx, self.root(), &uid, now, &BTreeSet::new(), None)? {
                inserted += 1;
                if let (Some(rev), Some(_)) = (card.rev, card.content_hash) {
                    tx.execute("UPDATE item SET rev = ?2 WHERE uid = ?1", params![uid, rev])?;
                    tx.execute("INSERT OR IGNORE INTO sync_card_alias(remote_uid, local_uid) VALUES (?1, ?2)", params![card.uid, uid])?;
                }
            }
        }
        tx.commit()?;
        Ok(inserted)
    }
}

fn skip_file_change(tx: &Transaction<'_>, change: &Change) -> Result<bool, Error> {
    if !matches!(change.entity.as_str(), "item" | "note" | "top" | "paste") {
        return Ok(false);
    }
    // 旧批次仍按原水位确认。只记文件卡身份，后续独立到达的备注和墓碑也能跳过。
    if change.entity == "item"
        && change.op == "put"
        && matches!(decode(change)?.0, Payload::Item(item) if item.kind == 4)
    {
        tx.execute(
            "INSERT OR IGNORE INTO meta(key, value, updated_at) VALUES('sync_legacy_file:' || ?1, '1', 0)",
            [&change.uid],
        )?;
        return Ok(true);
    }
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_legacy_file:' || ?1)
             OR EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind = 4)
             OR EXISTS(SELECT 1 FROM sync_change WHERE entity = 'item' AND uid = ?1 AND op = 'put'
                AND CASE WHEN json_valid(payload) THEN COALESCE(payload ->> '$.value', payload) ->> '$.kind' = 4 END)",
        [&change.uid],
        |r| r.get(0),
    )?)
}

fn pull_cursor(conn: &rusqlite::Connection, target: i64, sender: &str) -> Result<i64, Error> {
    conn.query_row(
        "SELECT COALESCE(c.pull_seq, 0), c.remote_head
         FROM sync_device d LEFT JOIN sync_cursor c ON d.id = c.device_row
         WHERE d.id = ?1 AND d.enabled = 1 AND d.direction IN ('both', 'pull')
           AND ((d.kind = 'lan' AND (d.path = ?2 OR (d.path IS NULL AND d.device_uid = ?2))) OR (d.kind = 'webdav' AND d.device_uid = ?2) OR (d.kind = 'webdav' AND d.direction = 'pull' AND d.addr = ?2
             AND EXISTS(SELECT 1 FROM sync_device root WHERE root.kind = 'webdav'
               AND root.device_uid = d.path AND root.enabled = 1 AND root.direction IN ('both', 'pull'))))",
        params![target, sender],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
    ).optional()?.filter(|(seq, stream)| *seq == 0 || stream.as_deref() == Some(sender))
        .map(|(seq, _)| seq).ok_or(Error::Stale)
}

fn valid_change_id(value: &str) -> bool {
    value.split_once(':').is_some_and(|(device, seq)| {
        valid_device(device)
            && seq
                .parse::<i64>()
                .is_ok_and(|n| n > 0 && n.to_string() == seq)
    })
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Resolution {
    other_parent: String,
    value: String,
    // 图片卡裁决同时固定图片引用分支，不能覆盖独立更新过的引用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_head: Option<String>,
}

// 沿用日志表与原协议载荷；不识别裁决的旧预览端会拒收该载荷，不会静默覆盖。
fn decode(change: &Change) -> Result<(Payload, Option<Resolution>), Error> {
    let parse = |raw: &str| {
        if change.entity == "setting" {
            if change.op != "put"
                || crate::storage::sync_settings::parse(&change.uid, raw).is_none()
            {
                return Err(Error::Invalid);
            }
            Ok(Payload::Setting)
        } else {
            Payload::parse(&change.entity, &change.op, raw)
        }
    };
    if change.payload.starts_with("{\"other_parent\":") {
        let merge: Resolution = serde_json::from_str(&change.payload)?;
        let parent = change.parent_change_id.as_deref().ok_or(Error::Invalid)?;
        if !valid_change_id(parent)
            || !valid_change_id(&merge.other_parent)
            || merge.other_parent == parent
            || merge.other_parent == change.change_id
        {
            return Err(Error::Invalid);
        }
        let payload = parse(&merge.value)?;
        let image_card = matches!(&payload, Payload::Item(item) if item.kind == 3);
        if image_card && merge.image_head.is_none()
            || merge.image_head.as_ref().is_some_and(|id| {
                !valid_change_id(id)
                    || !matches!(
                        &payload,
                        Payload::Item(Item { kind: 3, .. }) | Payload::Delete("item", _)
                    )
            })
        {
            return Err(Error::Invalid);
        }
        if !payload.can_resolve() {
            return Err(Error::Unsupported);
        }
        return Ok((payload, Some(merge)));
    }
    Ok((parse(&change.payload)?, None))
}

fn close_pair(
    tx: &Transaction<'_>,
    entity: &str,
    uid: &str,
    first: &str,
    second: &str,
    now: i64,
    choice: &str,
) -> Result<usize, Error> {
    Ok(tx.execute(
        "UPDATE sync_conflict SET resolved_at = ?5, choice = ?6
         WHERE entity = ?1 AND uid = ?2 AND resolved_at IS NULL AND (
           ((local_json ->> '$.change_id') = ?3 AND (remote_json ->> '$.change_id') = ?4) OR
           ((local_json ->> '$.change_id') = ?4 AND (remote_json ->> '$.change_id') = ?3))",
        params![entity, uid, first, second, now, choice],
    )?)
}

#[derive(Clone, Copy)]
pub(crate) enum ConflictChoice {
    Local,
    Remote,
    Both,
    MergeNotes,
}

fn write_resolution(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    change: &Change,
) -> Result<(), Error> {
    // 换到最小分块后，单条记录也必须能发送。
    if !Batch::fits_alone(
        change,
        change.seq - 1,
        clip_store::settings::SyncChunkSize::Mb8,
    )? {
        return Err(Error::Unsupported);
    }
    let (payload, resolution) = decode(change)?;
    let picture = resolution_image(tx, root, change, &payload, resolution.as_ref())?;
    write_resolved_payload(
        tx,
        root,
        change,
        payload,
        picture,
        &BTreeSet::new(),
        change.at,
    )?;
    insert_change(tx, change)?;
    Ok(())
}

fn insert_change(tx: &Transaction<'_>, change: &Change) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO sync_change(change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![change.change_id, change.origin_device, change.origin_seq, change.parent_change_id,
            change.entity, change.uid, change.op, change.rev, change.at, change.payload],
    )?;
    Ok(())
}

fn matching_card_resolution(
    tx: &Transaction<'_>,
    uid: &str,
    remote: &Change,
    merge: &Resolution,
) -> rusqlite::Result<Option<(String, String, String)>> {
    let filter = head_filter("item", "?1");
    tx.query_row(
        &format!(
            "SELECT change_id, op, payload FROM sync_change AS ch
         WHERE entity = 'item' AND {filter}
           AND parent_change_id IN (?2, ?3)
           AND CASE WHEN json_valid(payload) THEN
               (parent_change_id = ?2 AND payload ->> '$.other_parent' = ?3) OR
               (parent_change_id = ?3 AND payload ->> '$.other_parent' = ?2) END
         ORDER BY seq DESC LIMIT 1"
        ),
        params![uid, remote.parent_change_id, merge.other_parent],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
}

fn reconcile_card_resolution(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    uid: &str,
    remote: &Change,
    incoming: Payload,
    merge: &Resolution,
    local: (String, String, String),
    head: Option<&str>,
    now: i64,
) -> Result<bool, Error> {
    let (local_id, local_op, local_payload) = local;
    let local: Resolution = serde_json::from_str(&local_payload)?;
    let local_image = local
        .image_head
        .as_deref()
        .map(|id| equivalent_change(tx, id))
        .transpose()?;
    let remote_image = merge
        .image_head
        .as_deref()
        .map(|id| equivalent_change(tx, id))
        .transpose()?;
    let same_result = local_op == remote.op
        && local_image == remote_image
        && serde_json::from_str::<serde_json::Value>(&local.value)?
            == serde_json::from_str::<serde_json::Value>(&merge.value)?;
    // 同一对父版本的裁决按事件 ID 取固定赢家。若已有后续编辑，保留它的版本头。
    let remote_wins = head == Some(local_id.as_str()) && remote.change_id > local_id;
    let mut changed = false;
    if remote_wins && !same_result {
        if remote.op == "del" && has_child_conflict(tx, uid)?
            || remote_image.is_some()
                && (image_head(tx, uid)? != remote_image || has_image_conflict(tx, uid)?)
        {
            return Err(Error::MissingDependency);
        }
        let picture = resolution_image(tx, root, remote, &incoming, Some(merge))?;
        changed =
            write_resolved_payload(tx, root, remote, incoming, picture, &BTreeSet::new(), now)?;
    }
    insert_change(tx, remote)?;
    let (loser, winner) = if remote_wins {
        (local_id.as_str(), remote.change_id.as_str())
    } else {
        (remote.change_id.as_str(), local_id.as_str())
    };
    tx.execute(
        "UPDATE sync_card_equivalent SET same_as = ?2 WHERE same_as = ?1",
        params![loser, winner],
    )?;
    tx.execute(
        "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2)",
        params![loser, winner],
    )?;
    Ok(changed)
}

// 旧版已经确认了接收水位，直接从留档合并裁决。
pub(super) fn recover_card_resolutions(
    tx: &Transaction<'_>,
    root: &std::path::Path,
) -> rusqlite::Result<()> {
    let mut statement = tx.prepare(
        "SELECT id, uid, local_json ->> '$.change_id', remote_json FROM sync_conflict
         WHERE resolved_at IS NULL AND entity = 'item' AND json_valid(local_json)",
    )?;
    let pending = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, uid, local_id, saved) in pending {
        let (Some(local_id), Ok(remote)) = (local_id, serde_json::from_str::<Change>(&saved))
        else {
            continue;
        };
        let Ok((incoming, Some(merge))) = decode(&remote) else {
            continue;
        };
        let same_card: bool = tx.query_row(
            "SELECT COALESCE((SELECT local_uid FROM sync_card_alias WHERE remote_uid = ?1), ?1) = ?2",
            params![remote.uid, uid],
            |row| row.get(0),
        )?;
        if remote.entity != "item" || !same_card {
            continue;
        }
        let Some(local) = matching_card_resolution(tx, &uid, &remote, &merge)? else {
            continue;
        };
        if local.0 != local_id {
            continue;
        }
        let filter = head_filter("item", "?1");
        let head: Option<String> = tx.query_row(
            &format!("SELECT change_id FROM sync_change AS ch WHERE entity = 'item' AND {filter} ORDER BY seq DESC LIMIT 1"),
            [&uid], |row| row.get(0),
        ).optional()?;
        let now = now_ms();
        tx.execute_batch("SAVEPOINT recover_card_resolution")?;
        match reconcile_card_resolution(
            tx,
            root,
            &uid,
            &remote,
            incoming,
            &merge,
            local,
            head.as_deref(),
            now,
        ) {
            Ok(_) => {
                tx.execute(
                    "UPDATE sync_conflict SET resolved_at = ?2, choice = 'auto' WHERE id = ?1",
                    params![id, now],
                )?;
            }
            Err(Error::Db(error)) => return Err(error),
            Err(_) => tx.execute_batch("ROLLBACK TO recover_card_resolution")?,
        }
        tx.execute_batch("RELEASE recover_card_resolution")?;
    }
    Ok(())
}

fn equivalent_change(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<String> {
    tx.query_row(
        "SELECT COALESCE((SELECT same_as FROM sync_card_equivalent WHERE change_id = ?1), ?1)",
        [id],
        |row| row.get(0),
    )
}

fn card_uid(tx: &Transaction<'_>, entity: &str, uid: &str) -> Result<String, Error> {
    if !matches!(entity, "item" | "image" | "note" | "top" | "paste") {
        return Ok(uid.to_owned());
    }
    Ok(tx.query_row(
        "SELECT COALESCE((SELECT local_uid FROM sync_card_alias WHERE remote_uid = ?1), ?1)",
        [uid],
        |r| r.get(0),
    )?)
}

// 用首版全文识别两边各自已有的卡，也能匹配本机随后已经编辑过的版本。
fn matching_seed(
    tx: &Transaction<'_>,
    remote: &Change,
    item: &Item,
) -> Result<Option<(String, String)>, Error> {
    let mut statement = tx.prepare(
        "SELECT card.uid, seed.change_id FROM sync_change AS seed
         JOIN item AS card ON card.uid = seed.uid
         WHERE seed.entity = 'item' AND seed.op = 'put' AND seed.parent_change_id IS NULL
           AND seed.payload ->> '$.kind' = ?1
           AND substr(seed.payload ->> '$.text', 1, 128) = substr(?2, 1, 128)
           AND seed.payload ->> '$.text' = ?2 COLLATE BINARY
           AND card.deleted_at IS NULL AND card.kind BETWEEN 0 AND 2
           AND card.uid NOT LIKE 'both-%'
           AND NOT EXISTS (SELECT 1 FROM sync_change own
               WHERE own.entity = 'item' AND own.uid = ?3)
           AND NOT EXISTS (SELECT 1 FROM item WHERE uid = ?3)
           AND NOT EXISTS (SELECT 1 FROM sync_change other
               WHERE other.entity = 'item' AND other.parent_change_id IS NULL AND other.origin_device = ?4
                 AND (other.uid = card.uid OR other.uid IN (
                     SELECT remote_uid FROM sync_card_alias WHERE local_uid = card.uid)))
         LIMIT 2",
    )?;
    let mut rows = statement.query(params![
        item.kind,
        item.text,
        remote.uid,
        remote.origin_device
    ])?;
    let first = rows
        .next()?
        .map(|row| Ok::<_, rusqlite::Error>((row.get(0)?, row.get(1)?)))
        .transpose()?;
    Ok(if rows.next()?.is_some() { None } else { first })
}

// 首张图的引用可与卡片分批到达。等原图入库后再关联，原始两条日志照常保留。
fn merge_imported_picture(
    tx: &Transaction<'_>,
    uid: &str,
    local_device: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let imported: Option<(String, String, String, i64, String)> = tx.query_row(
        "SELECT card.change_id, pic.change_id, card.origin_device, i.paste_count, asset.sha256
         FROM item i JOIN item_image im ON im.item_uid = i.uid AND im.deleted_at IS NULL
         JOIN asset ON asset.uid = im.image_uid AND asset.kind = 1 AND asset.deleted_at IS NULL
         JOIN sync_change card ON card.uid = i.uid AND card.entity = 'item'
         JOIN sync_change pic ON pic.uid = i.uid AND pic.entity = 'image'
         WHERE i.uid = ?1 AND i.kind = 3 AND i.deleted_at IS NULL AND i.uid NOT LIKE 'both-%'
           AND card.op = 'put' AND card.parent_change_id IS NULL AND card.origin_device <> ?2
           AND card.payload ->> '$.kind' = 3
           AND NOT EXISTS(SELECT 1 FROM item_file WHERE item_uid = i.uid)
           AND pic.op = 'put' AND pic.parent_change_id IS NULL AND pic.origin_device = card.origin_device
           AND NOT EXISTS(SELECT 1 FROM sync_change other WHERE other.uid = i.uid
               AND other.entity IN ('item', 'image', 'note', 'top', 'paste')
               AND other.change_id NOT IN (card.change_id, pic.change_id))
           AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = i.uid AND entity IN ('item', 'image', 'note', 'top', 'paste'))
           AND NOT EXISTS(SELECT 1 FROM sync_card_alias WHERE remote_uid = i.uid OR local_uid = i.uid)
           AND NOT EXISTS(SELECT 1 FROM item_note WHERE item_uid = i.uid)
           AND NOT EXISTS(SELECT 1 FROM item_top WHERE item_uid = i.uid)
           AND i.last_pasted_at IS NULL
           AND (SELECT name FROM source_app WHERE id = i.source_app_id) IS (card.payload ->> '$.source.name')
           AND i.text IS (card.payload ->> '$.text')
           AND i.pinned IS (card.payload ->> '$.pinned')
           AND (SELECT uid FROM category WHERE id = i.category_id) IS (card.payload ->> '$.category_uid')
           AND im.image_uid IS (pic.payload ->> '$.image_uid')
           AND im.thumb_uid IS (pic.payload ->> '$.thumb_uid')
           AND asset.sha256 IS (SELECT payload ->> '$.sha256' FROM sync_change
               WHERE entity = 'asset' AND uid = asset.uid AND op = 'put' AND seq < pic.seq
               ORDER BY seq DESC LIMIT 1)",
        params![uid, local_device],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional()?;
    let Some((card, pic, origin, paste_count, sha)) = imported else {
        return Ok(());
    };
    let mut candidates = tx.prepare(
        "SELECT i.uid, card.change_id, pic.change_id
         FROM asset JOIN item_image im ON im.image_uid = asset.uid AND im.deleted_at IS NULL
         JOIN item i ON i.uid = im.item_uid
         JOIN sync_change card ON card.uid = i.uid AND card.entity = 'item'
         JOIN sync_change pic ON pic.uid = i.uid AND pic.entity = 'image'
         WHERE asset.kind = 1 AND asset.sha256 = ?1 AND asset.deleted_at IS NULL
           AND i.kind = 3 AND i.deleted_at IS NULL AND i.uid NOT LIKE 'both-%'
           AND card.origin_device = ?2 AND card.op = 'put' AND card.parent_change_id IS NULL
           AND card.payload ->> '$.kind' = 3
           AND pic.origin_device = ?2 AND pic.op = 'put' AND pic.parent_change_id IS NULL
           AND im.image_uid IS (pic.payload ->> '$.image_uid')
           AND asset.sha256 IS (SELECT payload ->> '$.sha256' FROM sync_change
               WHERE entity = 'asset' AND uid = asset.uid AND op = 'put' AND seq < pic.seq
               ORDER BY seq DESC LIMIT 1)
           AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = i.uid AND entity = 'image' AND resolved_at IS NULL)
           AND NOT EXISTS(SELECT 1 FROM sync_card_alias alias
               JOIN sync_change other ON other.uid = alias.remote_uid AND other.entity = 'item'
               WHERE alias.local_uid = i.uid AND other.origin_device = ?3 AND other.parent_change_id IS NULL)
         LIMIT 2",
    )?;
    let mut rows = candidates.query(params![sha, local_device, origin])?;
    let Some(row) = rows.next()? else {
        return Ok(());
    };
    let (local_uid, local_card, local_pic): (String, String, String) =
        (row.get(0)?, row.get(1)?, row.get(2)?);
    if rows.next()?.is_some() {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO sync_card_alias(remote_uid, local_uid) VALUES (?1, ?2)",
        params![uid, local_uid],
    )?;
    tx.execute(
        "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2), (?3, ?4)",
        params![card, local_card, pic, local_pic],
    )?;
    tx.execute("UPDATE item AS local SET paste_count = MAX(local.paste_count, ?2),
        source_app_id = COALESCE(local.source_app_id, incoming.source_app_id),
        text = CASE WHEN local.text = '' THEN incoming.text ELSE local.text END,
        preview = CASE WHEN local.text = '' THEN incoming.preview ELSE local.preview END,
        text_len = CASE WHEN local.text = '' THEN incoming.text_len ELSE local.text_len END,
        content_hash = CASE WHEN local.text = '' THEN incoming.content_hash ELSE local.content_hash END
        FROM item AS incoming WHERE local.uid = ?1 AND incoming.uid = ?3", params![local_uid, paste_count, uid])?;
    release_image_refs(tx, uid, now)?;
    tx.execute("DELETE FROM item_image WHERE item_uid = ?1", [uid])?;
    tx.execute(
        "UPDATE item SET deleted_at = ?2 WHERE uid = ?1",
        params![uid, now],
    )?;
    Ok(())
}

pub(super) fn recover_imported_pictures(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let local_device: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = 'device_id' AND EXISTS(
            SELECT 1 FROM meta WHERE key = 'sync_journal_active' AND value = '1')",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(local_device) = local_device else {
        return Ok(());
    };
    let mut candidates = tx.prepare(
        "WITH pictures AS MATERIALIZED (
            SELECT i.uid, i.id, asset.sha256 FROM item i
            JOIN item_image im ON im.item_uid = i.uid AND im.deleted_at IS NULL
            JOIN asset ON asset.uid = im.image_uid AND asset.kind = 1 AND asset.deleted_at IS NULL
            WHERE i.kind = 3 AND i.deleted_at IS NULL
         ) SELECT uid FROM pictures WHERE sha256 IN (
             SELECT sha256 FROM pictures GROUP BY sha256 HAVING COUNT(*) > 1
         ) ORDER BY id",
    )?;
    let uids = candidates
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let now = now_ms();
    for uid in uids {
        merge_imported_picture(tx, &uid, &local_device, now)?;
    }
    Ok(())
}

fn apply(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    remote: &Change,
    local_device: &str,
    now: i64,
    applied: &mut Applied,
    images: &BTreeSet<ImageObject>,
) -> Result<(), Error> {
    let Change {
        change_id,
        origin_device,
        origin_seq,
        parent_change_id,
        entity,
        uid,
        op,
        rev,
        at,
        payload,
        ..
    } = remote;
    if !valid_device(uid)
        || !valid_device(origin_device)
        || *origin_seq <= 0
        || *change_id != format!("{origin_device}:{origin_seq}")
        || parent_change_id
            .as_deref()
            .is_some_and(|p| p == change_id || !valid_change_id(p))
        || *rev <= 0
        || *at < 0
    {
        return Err(Error::Invalid);
    }
    let (incoming, resolution) = decode(remote)?;
    let same = tx
        .query_row(
            "SELECT parent_change_id IS ?2 AND entity = ?3 AND uid = ?4 AND op = ?5
             AND rev = ?6 AND at = ?7 AND payload IS ?8
         FROM sync_change WHERE change_id = ?1",
            params![
                change_id,
                parent_change_id,
                entity,
                uid,
                op,
                rev,
                at,
                payload
            ],
            |r| r.get::<_, bool>(0),
        )
        .optional()?;
    if let Some(same) = same {
        return if same { Ok(()) } else { Err(Error::Diverged) };
    }
    // 只能回收已经见过的本机事件，不能由对端认领本机下一条序号。
    if origin_device == local_device {
        return Err(Error::Diverged);
    }
    // 冲突版本没成为活跃版本，也不转发；重复收到时不再生成冲突纸签。
    if let Some(saved) = tx
        .query_row(
            "SELECT remote_json FROM sync_conflict WHERE
             CASE WHEN json_valid(remote_json) THEN json_extract(remote_json, '$.change_id') END = ?1 LIMIT 1",
            [change_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        let mut saved: Change = serde_json::from_str(&saved)?;
        saved.seq = remote.seq; // 发送方本地的水位可以不同。
        return if &saved == remote {
            Ok(())
        } else {
            Err(Error::Diverged)
        };
    }
    let commutative = matches!(incoming, Payload::Paste(_));
    if commutative && parent_change_id.is_some() {
        return Err(Error::Invalid);
    }
    let wire_uid = uid;
    let uid = card_uid(tx, entity, wire_uid)?;
    let parent = parent_change_id.as_deref();
    // 手动投递可能先登记别名；后到的真实首版日志仍需关联等价父版本。
    if uid != *wire_uid
        && parent.is_none()
        && let Payload::Item(item) = &incoming
        && item.kind < 3
    {
        let seed: Option<String> = tx.query_row(
            "SELECT change_id FROM sync_change WHERE entity = 'item' AND uid = ?1 AND op = 'put'
             AND parent_change_id IS NULL AND payload ->> '$.kind' = ?2 AND payload ->> '$.text' = ?3
             ORDER BY seq LIMIT 1", params![uid, item.kind, item.text], |r| r.get(0),
        ).optional()?;
        if let Some(seed) = seed {
            insert_change(tx, remote)?;
            tx.execute(
                "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2)",
                params![change_id, seed],
            )?;
            return Ok(());
        }
    }
    if uid == *wire_uid
        && parent.is_none()
        && let Payload::Item(item) = &incoming
        && item.kind < 3
        && !wire_uid.starts_with("both-")
        && let Some((local_uid, seed)) = matching_seed(tx, remote, item)?
    {
        tx.execute(
            "INSERT INTO sync_card_alias(remote_uid, local_uid) VALUES (?1, ?2)",
            params![wire_uid, local_uid],
        )?;
        insert_change(tx, remote)?;
        tx.execute(
            "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2)",
            params![change_id, seed],
        )?;
        let source = item.source_id(tx, root)?;
        let filled = tx.execute("UPDATE item SET source_app_id = ?2 WHERE uid = ?1 AND source_app_id IS NULL AND ?2 IS NOT NULL", params![local_uid, source])?;
        if Payload::Paste(item.paste_count).write(tx, root, &local_uid, now, images, None)?
            || filled > 0
        {
            applied.changed += 1;
        }
        return Ok(());
    }
    let head_filter = head_filter(entity, "?2");
    let current: Option<(String, i64, Option<String>)> = tx.query_row(
        &format!("SELECT change_id, rev, payload FROM sync_change AS ch WHERE entity = ?1 AND {head_filter} ORDER BY seq DESC LIMIT 1"),
        params![entity, uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    let streams = if matches!(entity.as_str(), "item" | "image" | "note" | "top" | "paste") {
        card_streams("?3")
    } else {
        "SELECT ?3".into()
    };
    let known = |id: &str| {
        tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM sync_change WHERE change_id = ?1 AND entity = ?2 AND uid IN ({streams})
                UNION ALL SELECT 1 FROM sync_conflict WHERE (remote_json ->> '$.change_id') = ?1 AND entity = ?2 AND uid = ?3)"),
            params![id, entity, uid], |r| r.get::<_, bool>(0),
        )
    };
    let equivalent = |id: &str| equivalent_change(tx, id);
    let root_side = parent.is_none() && matches!(&incoming, Payload::Note(_) | Payload::Top(_));
    if root_side
        && let Some((head, _, Some(value))) = &current
        && serde_json::from_str::<serde_json::Value>(value)?
            == serde_json::from_str::<serde_json::Value>(payload)?
    {
        insert_change(tx, remote)?;
        tx.execute(
            "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2)",
            params![change_id, head],
        )?;
        return Ok(());
    }
    // 删卡会隐藏子项；若子项有待裁决版本，卡片必须继续可见。
    let child_conflict = entity == "item" && op == "del" && has_child_conflict(tx, &uid)?;
    let head = current.as_ref().map(|row| row.0.as_str());
    let matches_head = |candidate: Option<&str>| -> Result<bool, Error> {
        Ok(match (head, candidate) {
            (Some(head), Some(candidate)) => head == equivalent(candidate)?,
            (None, None) => true,
            _ => false,
        })
    };
    let accepts_parent = if let Some(merge) = &resolution {
        let other = merge.other_parent.as_str();
        // 裁决的两个父版本都须已知，并属于同一张卡。
        if !known(parent.ok_or(Error::Invalid)?)? || !known(other)? {
            return Err(Error::MissingDependency);
        }
        if entity == "item"
            && let Some(local) = matching_card_resolution(tx, &uid, remote, merge)?
        {
            if reconcile_card_resolution(tx, root, &uid, remote, incoming, merge, local, head, now)?
            {
                applied.changed += 1;
            }
            return Ok(());
        }
        // 已确认的删卡裁决遇上未处理子项时，保留本批以便重试。
        if child_conflict {
            return Err(Error::MissingDependency);
        }
        let same_image = if let Some(expected) = &merge.image_head {
            let known_image: bool = tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM sync_change WHERE change_id = ?1 AND entity = 'image' AND uid IN ({})
                   UNION ALL SELECT 1 FROM sync_conflict WHERE remote_json ->> '$.change_id' = ?1 AND entity = 'image' AND uid = ?2)", card_streams("?2")),
                params![expected, uid], |r| r.get(0),
            )?;
            if !known_image {
                return Err(Error::MissingDependency);
            }
            image_head(tx, &uid)?.as_ref() == Some(&equivalent(expected)?)
                && !has_image_conflict(tx, &uid)?
        } else {
            true
        };
        same_image && (matches_head(parent)? || matches_head(Some(other))?)
    } else {
        matches_head(parent)?
    };
    if !commutative && (child_conflict || !accepts_parent) {
        if let Some(parent) = parent_change_id {
            let unrelated: bool = tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM sync_change WHERE change_id = ?1 AND (entity <> ?2 OR uid NOT IN ({streams})))"),
                params![parent, entity, uid], |r| r.get(0),
            )?;
            if unrelated {
                return Err(Error::Invalid);
            }
        }
        let Some((local_id, local_rev, Some(local_payload))) = current else {
            return Err(Error::MissingDependency);
        };
        let local_value: serde_json::Value = serde_json::from_str(&local_payload)?;
        let local_value = if local_value.get("other_parent").is_some()
            && let Some(value) = local_value.get("value").and_then(|v| v.as_str())
        {
            serde_json::from_str(value)?
        } else {
            local_value
        };
        let local_json = serde_json::json!({"change_id": local_id, "payload": local_value});
        tx.execute(
            "INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![entity, uid, local_rev, rev, local_json.to_string(), serde_json::to_string(remote)?, now],
        )?;
        applied.conflicts += 1;
        return Ok(());
    }
    let picture = resolution_image(tx, root, remote, &incoming, resolution.as_ref())?;
    let changed = if resolution.is_some() {
        write_resolved_payload(tx, root, remote, incoming, picture, images, now)?
    } else {
        incoming.write(tx, root, &uid, now, images, parent)?
    };
    insert_change(tx, remote)?;
    if entity == "image" && op == "put" && parent.is_none() && uid == *wire_uid {
        merge_imported_picture(tx, &uid, local_device, now)?;
    }
    let closed = if let Some(merge) = resolution {
        close_pair(
            tx,
            entity,
            &uid,
            &equivalent(parent.ok_or(Error::Invalid)?)?,
            &equivalent(&merge.other_parent)?,
            now,
            "peer",
        )? > 0
    } else {
        false
    };
    if changed || closed {
        applied.changed += 1;
    }
    Ok(())
}

pub(in crate::storage) const CARD_SEND_LIMIT: usize = 100;
pub(in crate::storage) const CARD_SEND_BYTES: usize = 1_000_000;

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::storage) struct SentCard {
    uid: String,
    kind: i64,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_hash: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paste_count: Option<i64>,
}

impl SentCard {
    pub(in crate::storage) fn into_legacy(mut self) -> Self {
        self.content_hash = None;
        self.rev = None;
        self.source = None;
        self.paste_count = None;
        self
    }
}

// 正文副本没有日志事件 ID；裁决时只继承真正存在的日志父版本。
const DIRECT_ORIGIN: &str = "direct-card";

fn direct_conflict(
    tx: &Transaction<'_>,
    uid: &str,
    digest_uid: &str,
    card: &SentCard,
    local_rev: i64,
    now: i64,
) -> Result<bool, Error> {
    let filter = head_filter("item", "?1");
    let head: Option<(String, String)> = tx.query_row(
        &format!("SELECT change_id, payload FROM sync_change AS ch WHERE entity = 'item' AND {filter} ORDER BY seq DESC LIMIT 1"),
        [uid], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    let (local_id, payload) = head.ok_or(Error::MissingDependency)?;
    let local: serde_json::Value = serde_json::from_str(&payload)?;
    let mut remote = if let Some(value) = local.get("value").and_then(|v| v.as_str()) {
        serde_json::from_str(value)?
    } else {
        local.clone()
    };
    remote["kind"] = card.kind.into();
    remote["text"] = card.text.as_str().into();
    let rev = card.rev.ok_or(Error::Invalid)?;
    let change = Change {
        seq: 0,
        change_id: format!("{DIRECT_ORIGIN}/{digest_uid}/{rev}"),
        origin_device: DIRECT_ORIGIN.into(),
        origin_seq: 0,
        parent_change_id: None,
        entity: "item".into(),
        uid: uid.into(),
        op: "put".into(),
        rev,
        at: now,
        payload: serde_json::to_string(&remote)?,
    };
    Ok(tx.execute("INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
        SELECT 'item', ?1, ?2, ?3, ?4, ?5, ?6 WHERE NOT EXISTS(
            SELECT 1 FROM sync_conflict WHERE entity = 'item' AND remote_json ->> '$.change_id' = ?7)",
        params![uid, local_rev, rev, serde_json::json!({"change_id": local_id, "payload": local}).to_string(),
            serde_json::to_string(&change)?, now, change.change_id])? > 0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    kind: i64,
    text: String,
    ts: i64,
    pinned: i64,
    category_uid: Option<String>,
    paste_count: i64,
    #[serde(default)]
    files: Option<Vec<FileObject>>,
    #[serde(default)]
    source: Option<Source>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    name: String,
    icon: Option<String>,
}

impl Item {
    fn source_id(
        &self,
        tx: &Transaction<'_>,
        root: &std::path::Path,
    ) -> Result<Option<i64>, Error> {
        use clip_store::db::asset::AssetKind;
        use clip_store::db::asset::NewAsset;
        let Some(source) = &self.source else {
            return Ok(None);
        };
        let icon = source.icon.as_deref().and_then(|icon| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(icon)
                .ok()?;
            if bytes.len() > super::MAX_ICON_BYTES {
                return None;
            }
            let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(&bytes)).ok()?;
            let (w, h) = decoder.dimensions();
            if !(1..=512).contains(&w) || !(1..=512).contains(&h) {
                return None;
            }
            // 只落能完整解码的小 PNG；坏图不阻断正文或来源名称。
            let len = decoder.total_bytes() as usize;
            decoder.read_image(&mut vec![0; len]).ok()?;
            Db::store_asset_at(
                tx,
                root,
                NewAsset {
                    kind: AssetKind::Icon,
                    bucket: "data/icons",
                    bytes: &bytes,
                    width: 0,
                    height: 0,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
        });
        Db::source_app_upsert_at(
            tx,
            &source.name,
            icon.as_ref().map_or("", |asset| asset.uid.as_str()),
            false,
        )
        .map(Some)
        .ok_or(Error::Invalid)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Category {
    name: String,
    color: i64,
    sort_order: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Top {
    topped_at: i64,
}

pub(in crate::storage) fn validate_payload(change: &Change) -> Result<(), Error> {
    decode(change).map(drop)
}

pub(in crate::storage) fn file_objects(change: &Change) -> Result<Vec<FileObject>, Error> {
    if change.entity != "item" || change.op != "put" {
        return Ok(Vec::new());
    }
    match decode(change)?.0 {
        Payload::Item(item) => Ok(item.files.unwrap_or_default()),
        _ => unreachable!(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    kind: i64,
    sha256: String,
    mime: String,
    width: i64,
    height: i64,
    bytes: u64,
    codec: String,
}

impl Asset {
    fn object(&self) -> Result<ImageObject, Error> {
        ImageObject::new(&self.sha256, self.bytes, &self.mime).ok_or(Error::Invalid)
    }

    fn write(&self, tx: &Transaction<'_>, uid: &str, path: &str, now: i64) -> Result<bool, Error> {
        let count = tx.execute(
            "INSERT INTO asset(uid, sha256, kind, rel_path, mime, width, height, bytes, codec, ref_count, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?10)
             ON CONFLICT(uid) DO UPDATE SET sha256 = excluded.sha256, rel_path = excluded.rel_path,
               mime = excluded.mime, width = excluded.width, height = excluded.height, bytes = excluded.bytes,
               codec = excluded.codec, updated_at = excluded.updated_at, rev = asset.rev + 1, deleted_at = NULL
             WHERE asset.kind = excluded.kind",
            params![uid, self.sha256, self.kind, path, self.mime, self.width, self.height,
                self.bytes as i64, self.codec, now],
        )?;
        if count == 0 {
            return Err(Error::Invalid);
        }
        Ok(true)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    image_uid: String,
    thumb_uid: Option<String>,
}

pub(in crate::storage) fn image_object(change: &Change) -> Result<Option<ImageObject>, Error> {
    if change.entity != "asset" || change.op != "put" {
        return Ok(None);
    }
    match decode(change)?.0 {
        Payload::Asset(asset) => asset.object().map(Some),
        _ => unreachable!(),
    }
}

// SQL 表名只来自静态白名单，无法从载荷传入。
enum Payload {
    Item(Item),
    Category(Category),
    Note(Note),
    Top(Top),
    Paste(i64),
    Setting,
    Asset(Asset),
    Image(Image),
    Delete(&'static str, &'static str),
}

impl Payload {
    fn can_resolve(&self) -> bool {
        matches!(self, Self::Item(_) | Self::Setting)
            || matches!(
                self,
                Self::Asset(_)
                    | Self::Image(_)
                    | Self::Note(_)
                    | Self::Top(_)
                    | Self::Delete("item" | "item_note" | "item_top", _)
            )
    }

    fn parse(entity: &str, op: &str, raw: &str) -> Result<Self, Error> {
        if entity == "paste" {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Paste {
                count: i64,
            }
            if op != "put" {
                return Err(Error::Invalid);
            }
            let Paste { count } = serde_json::from_str(raw)?;
            if count < 0 {
                return Err(Error::Invalid);
            }
            return Ok(Self::Paste(count));
        }
        let (table, key) = match entity {
            "item" => ("item", "uid"),
            "category" => ("category", "uid"),
            "asset" => ("asset", "uid"),
            "image" => ("item_image", "item_uid"),
            "note" => ("item_note", "item_uid"),
            "top" => ("item_top", "item_uid"),
            _ => return Err(Error::Unsupported),
        };
        match op {
            "del" => {
                serde_json::from_str::<()>(raw)?;
                Ok(Self::Delete(table, key))
            }
            "put" => Ok(match entity {
                "item" => {
                    let item: Item = serde_json::from_str(raw)?;
                    if !(0..=4).contains(&item.kind)
                        || (item.kind == 4 && (!item.text.is_empty() || item.source.is_some()))
                        || (item.kind == 3
                            && (item.text.chars().count() > 255
                                || item.text.contains(['/', '\\', '\0'])))
                        || item.source.as_ref().is_some_and(|s| {
                            s.name.trim().is_empty()
                                || s.name.chars().count() > 255
                                || s.name.contains(['/', '\\', '\0'])
                                || s.icon.as_ref().is_some_and(|icon| {
                                    icon.len() > super::MAX_ICON_BYTES.div_ceil(3) * 4
                                })
                        })
                        || item.files.as_ref().is_some_and(|files| {
                            item.kind != 4
                                || files.is_empty()
                                || files.len() > 256
                                || !files.iter().all(FileObject::valid)
                                || files.iter().map(|f| f.bytes).sum::<u64>()
                                    > crate::storage::sync_crypto::object_limit(
                                        clip_store::settings::SyncChunkSize::Mb50,
                                    )
                        })
                        || !(0..=1).contains(&item.pinned)
                        || item.paste_count < 0
                        || item.ts < 0
                        || item
                            .category_uid
                            .as_deref()
                            .is_some_and(|id| !valid_device(id))
                    {
                        return Err(Error::Invalid);
                    }
                    Self::Item(item)
                }
                "asset" => {
                    let asset: Asset = serde_json::from_str(raw)?;
                    asset.object()?;
                    if !matches!(asset.kind, 1 | 2)
                        || asset.width < 0
                        || asset.height < 0
                        || asset.mime.len() > 64
                        || !asset.mime.starts_with("image/")
                        || !matches!(asset.codec.as_str(), "kept" | "lossless" | "lossy")
                    {
                        return Err(Error::Invalid);
                    }
                    Self::Asset(asset)
                }
                "image" => {
                    let image: Image = serde_json::from_str(raw)?;
                    if !valid_device(&image.image_uid)
                        || image
                            .thumb_uid
                            .as_deref()
                            .is_some_and(|id| !valid_device(id))
                    {
                        return Err(Error::Invalid);
                    }
                    Self::Image(image)
                }
                "category" => Self::Category(serde_json::from_str(raw)?),
                "note" => Self::Note(serde_json::from_str(raw)?),
                "top" => Self::Top(serde_json::from_str(raw)?),
                _ => unreachable!(),
            }),
            _ => Err(Error::Invalid),
        }
    }

    fn write(
        self,
        tx: &Transaction<'_>,
        root: &std::path::Path,
        uid: &str,
        now: i64,
        images: &BTreeSet<ImageObject>,
        parent: Option<&str>,
    ) -> Result<bool, Error> {
        let changed = match self {
            // 设置的活跃值直接来自事务提交后的日志头，不另外写文件。
            Self::Setting => 0,
            // 计数独立于正文版本；并发复制不制造冲突，也不会复活已删除的卡。
            Self::Paste(count) => tx.execute(
                "UPDATE item SET paste_count = ?2 WHERE uid = ?1 AND deleted_at IS NULL AND paste_count < ?2",
                params![uid, count],
            )?,
            Self::Delete("asset", _) => {
                // 正在引用的本机资源不能被远端删除事件弄丢。
                tx.execute("UPDATE asset SET deleted_at = ?2, updated_at = ?2, rev = rev + 1
                            WHERE uid = ?1 AND kind IN (1, 2) AND ref_count = 0 AND deleted_at IS NULL
                            AND NOT EXISTS (SELECT 1 FROM item_image WHERE (image_uid = ?1 OR thumb_uid = ?1) AND deleted_at IS NULL)", params![uid, now])?
            }
            Self::Delete("item_image", _) => {
                // 实际删图由删卡事件完成，防止两条日志分批或删卡留档时产生空卡。
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND kind = 3 AND deleted_at IS NULL)", [uid], |r| r.get::<_, bool>(0))? {
                    return Ok(false);
                }
                update_image_refs(tx, uid, None, now)?;
                tx.execute("DELETE FROM item_image WHERE item_uid = ?1", [uid])?
            }
            Self::Asset(asset) => {
                let object = asset.object()?;
                if !images.contains(&object) { return Err(Error::MissingDependency); }
                return asset.write(tx, uid, &object.relative_path(), now);
            }
            Self::Image(image) => {
                let kind: Option<i64> = tx.query_row("SELECT kind FROM item WHERE uid = ?1 AND deleted_at IS NULL", [uid], |r| r.get(0)).optional()?;
                if kind != Some(3) { return Err(Error::MissingDependency); }
                update_image_refs(tx, uid, Some(&image), now)?;
                tx.execute("INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at) VALUES (?1, ?2, ?3, ?4)
                            ON CONFLICT(item_uid) DO UPDATE SET image_uid = excluded.image_uid, thumb_uid = excluded.thumb_uid,
                              updated_at = excluded.updated_at, rev = item_image.rev + 1, deleted_at = NULL",
                    params![uid, image.image_uid, image.thumb_uid, now])?
            }
            Self::Delete("item", _) => {
                update_image_refs(tx, uid, None, now)?;
                tx.execute("DELETE FROM item_image WHERE item_uid = ?1", [uid])?;
                tx.execute("DELETE FROM item_file WHERE item_uid = ?1", [uid])?;
                tx.execute("UPDATE item SET deleted_at = ?2, updated_at = ?2, rev = rev + 1 WHERE uid = ?1 AND deleted_at IS NULL", params![uid, now])?
            }
            Self::Delete(table, key) => tx.execute(
                &format!("UPDATE {table} SET deleted_at = ?2, updated_at = ?2, rev = rev + 1 WHERE {key} = ?1 AND deleted_at IS NULL"),
                params![uid, now],
            )?,
            Self::Item(item) => {
                let previous: Option<i64> = tx.query_row("SELECT kind FROM item WHERE uid = ?1", [uid], |r| r.get(0)).optional()?;
                if previous.is_some_and(|kind| kind != item.kind && (kind >= 3 || item.kind >= 3)) {
                    return Err(Error::Invalid);
                }
                // 正文版本未修改侧字段时，保留本机的归类和收藏。
                let (category_changed, favorite_changed): (bool, bool) = tx.query_row(
                    "SELECT value IS NULL OR json_type(value) <> 'object' OR (value ->> '$.category_uid') IS NOT ?1,
                            (value ->> '$.pinned') IS NOT ?2
                     FROM (SELECT (SELECT COALESCE(payload ->> '$.value', payload)
                                  FROM sync_change WHERE change_id = ?3) AS value)",
                    params![item.category_uid, item.pinned, parent], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let category_id = if category_changed && let Some(category) = &item.category_uid {
                    tx.query_row("SELECT CASE WHEN deleted_at IS NULL THEN id END FROM category WHERE uid = ?1",
                        [category], |r| r.get::<_, Option<i64>>(0)).optional()?.ok_or(Error::MissingDependency)?
                } else {
                    None
                };
                if item.kind == 4 {
                    return Err(Error::Unsupported);
                }
                let kind = Kind::from_code(item.kind);
                let file_count = 0_i64;
                let source = item.source_id(tx, root)?;
                tx.execute(
                    "INSERT INTO item(uid, kind, text, preview, text_len, content_hash, ts, pinned, paste_count, category_id, updated_at, file_count, source_app_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?15)
                     ON CONFLICT(uid) DO UPDATE SET kind = excluded.kind,
                         text = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.text ELSE excluded.text END,
                         preview = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.preview ELSE excluded.preview END,
                         text_len = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.text_len ELSE excluded.text_len END,
                         content_hash = CASE WHEN ?2 = 3 AND ?3 = '' THEN item.content_hash ELSE excluded.content_hash END,
                         source_app_id = COALESCE(item.source_app_id, excluded.source_app_id), ts = excluded.ts,
                         pinned = CASE WHEN ?14 THEN excluded.pinned ELSE item.pinned END,
                         paste_count = MAX(item.paste_count, excluded.paste_count),
                         category_id = CASE WHEN ?13 THEN excluded.category_id ELSE item.category_id END,
                         updated_at = excluded.updated_at, file_count = excluded.file_count, rev = item.rev + 1, deleted_at = NULL",
                    params![uid, item.kind, item.text, preview(&item.text, PREVIEW_CHARS), item.text.chars().count() as i64,
                        content_hash(kind, &item.text) as i64, item.ts, item.pinned, item.paste_count, category_id, now, file_count, category_changed, favorite_changed, source],
                )?
            }
            Self::Category(category) => tx.execute(
                "INSERT INTO category(uid, name, color, sort_order, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(uid) DO UPDATE SET name = excluded.name, color = excluded.color, sort_order = excluded.sort_order,
                     updated_at = excluded.updated_at, rev = category.rev + 1, deleted_at = NULL",
                params![uid, category.name, category.color, category.sort_order, now],
            )?,
            Self::Note(note) => {
                require_item(tx, uid)?;
                tx.execute(
                    "INSERT INTO item_note(item_uid, body, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(item_uid) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at,
                         rev = item_note.rev + 1, deleted_at = NULL", params![uid, note.body, now],
                )?
            }
            Self::Top(top) => {
                require_item(tx, uid)?;
                tx.execute(
                    "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(item_uid) DO UPDATE SET topped_at = excluded.topped_at, updated_at = excluded.updated_at,
                         rev = item_top.rev + 1, deleted_at = NULL", params![uid, top.topped_at, now],
                )?
            }
        };
        Ok(changed != 0)
    }
}

fn has_child_conflict(conn: &rusqlite::Connection, uid: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = ?1 AND resolved_at IS NULL
         AND entity IN ('note', 'top', 'image', 'files'))",
        [uid],
        |r| r.get(0),
    )
}

fn write_resolved_payload(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    change: &Change,
    payload: Payload,
    picture: Option<Image>,
    images: &BTreeSet<ImageObject>,
    now: i64,
) -> Result<bool, Error> {
    if let Payload::Asset(asset) = &payload {
        let object = asset.object()?;
        // 本机留档可能仍在正常图片桶，远端留档则在同步对象桶；不使用对端路径。
        let local_path: Option<String> = tx
            .query_row(
                "SELECT rel_path FROM asset WHERE uid = ?1 AND sha256 = ?2",
                params![change.uid, asset.sha256],
                |r| r.get(0),
            )
            .optional()?;
        let canonical = object.relative_path();
        let path = [local_path.as_deref(), Some(&canonical)]
            .into_iter()
            .flatten()
            .find(|path| verify_image_file(&object, &root.join(path)).is_ok())
            .ok_or(Error::MissingDependency)?;
        return asset.write(tx, &change.uid, path, now);
    }
    let uid = card_uid(tx, &change.entity, &change.uid)?;
    if matches!(&payload, Payload::Image(_))
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND deleted_at IS NULL)",
            [&uid],
            |r| r.get::<_, bool>(0),
        )?
    {
        // 图片引用可先裁决并记入日志；是否复活卡片由独立的卡片裁决决定。
        return Ok(false);
    }
    // 裁决可能从另一条分支收到，侧字段应与本机实际活跃版比较。
    let parent: Option<String> = if matches!(payload, Payload::Item(_)) {
        let head = head_filter("item", "?1");
        tx.query_row(
            &format!(
                "SELECT change_id FROM sync_change AS ch
                WHERE entity = 'item' AND {head} ORDER BY seq DESC LIMIT 1"
            ),
            [&uid],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    let mut changed = payload.write(tx, root, &uid, now, images, parent.as_deref())?;
    if let Some(image) = picture {
        changed |= Payload::Image(image).write(tx, root, &uid, now, images, None)?;
    }
    Ok(changed)
}

fn has_image_conflict(tx: &Transaction<'_>, uid: &str) -> rusqlite::Result<bool> {
    tx.query_row("SELECT EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'image' AND uid = ?1 AND resolved_at IS NULL)", [uid], |r| r.get(0))
}

fn image_head(tx: &Transaction<'_>, uid: &str) -> rusqlite::Result<Option<String>> {
    let filter = head_filter("image", "?1");
    tx.query_row(&format!("SELECT change_id FROM sync_change AS ch WHERE entity = 'image' AND {filter} ORDER BY seq DESC LIMIT 1"), [uid], |r| r.get(0)).optional()
}

fn resolution_image(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    change: &Change,
    payload: &Payload,
    resolution: Option<&Resolution>,
) -> Result<Option<Image>, Error> {
    let Some(merge) = resolution else {
        return Ok(None);
    };
    if let Payload::Image(image) = payload {
        verify_image_refs(tx, root, image)?;
    }
    let Some(head) = &merge.image_head else {
        return Ok(None);
    };
    if change.op == "del" {
        return Ok(None);
    }
    // 只沿已确认的引用分支找图片；反复删除、恢复可以产生连续墓碑。
    let uid = card_uid(tx, "image", &change.uid)?;
    let streams = card_streams("?2");
    let value: String = tx.query_row(
        &format!("WITH RECURSIVE chain AS (
            SELECT seq, op, parent_change_id, payload FROM sync_change WHERE change_id = ?1 AND entity = 'image' AND uid IN ({streams})
            UNION ALL
            SELECT src.seq, src.op, src.parent_change_id, src.payload FROM chain
            JOIN sync_change src ON src.change_id = chain.parent_change_id
             AND src.entity = 'image' AND src.uid IN ({streams}) AND src.seq < chain.seq WHERE chain.op = 'del'
         ) SELECT COALESCE(payload ->> '$.value', payload) FROM chain WHERE op = 'put' LIMIT 1"),
        params![equivalent_change(tx, head)?, uid], |r| r.get(0),
    ).optional()?.ok_or(Error::MissingDependency)?;
    let Payload::Image(image) = Payload::parse("image", "put", &value)? else {
        unreachable!()
    };
    verify_image_refs(tx, root, &image)?;
    Ok(Some(image))
}

fn verify_image_refs(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    image: &Image,
) -> Result<(), Error> {
    for (uid, kind) in [
        (Some(image.image_uid.as_str()), 1),
        (image.thumb_uid.as_deref(), 2),
    ] {
        let Some(uid) = uid else { continue };
        let (sha, bytes, mime, path): (String, i64, String, String) = tx.query_row(
            "SELECT sha256, bytes, mime, rel_path FROM asset WHERE uid = ?1 AND kind = ?2 AND deleted_at IS NULL",
            params![uid, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).optional()?.ok_or(Error::MissingDependency)?;
        let bytes = u64::try_from(bytes).map_err(|_| Error::Invalid)?;
        let object = ImageObject::new(&sha, bytes, &mime).ok_or(Error::Invalid)?;
        verify_image_file(&object, &root.join(path))?;
    }
    Ok(())
}

fn verify_image_file(object: &ImageObject, path: &std::path::Path) -> Result<(), Error> {
    let mut file = std::fs::File::open(path).map_err(|_| Error::MissingDependency)?;
    object
        .verify_format(&mut file)
        .map_err(|_| Error::MissingDependency)?;
    std::io::Seek::rewind(&mut file).map_err(|_| Error::MissingDependency)?;
    object.verify(file).map_err(|_| Error::MissingDependency)
}

fn release_image_refs(tx: &Transaction<'_>, uid: &str, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE asset SET ref_count = MAX(0, ref_count - 1), updated_at = ?2 WHERE uid IN (
                  SELECT image_uid FROM item_image WHERE item_uid = ?1 AND deleted_at IS NULL UNION
                  SELECT thumb_uid FROM item_image WHERE item_uid = ?1 AND deleted_at IS NULL)",
        params![uid, now],
    )?;
    Ok(())
}

fn update_image_refs(
    tx: &Transaction<'_>,
    uid: &str,
    image: Option<&Image>,
    now: i64,
) -> Result<(), Error> {
    release_image_refs(tx, uid, now)?;
    if let Some(image) = image {
        for (id, kind) in [
            (Some(image.image_uid.as_str()), 1),
            (image.thumb_uid.as_deref(), 2),
        ] {
            if let Some(id) = id
                && tx.execute(
                    "UPDATE asset SET ref_count = ref_count + 1, updated_at = ?3
                WHERE uid = ?1 AND kind = ?2 AND deleted_at IS NULL",
                    params![id, kind, now],
                )? != 1
            {
                return Err(Error::MissingDependency);
            }
        }
    }
    Ok(())
}

fn require_item(tx: &Transaction<'_>, uid: &str) -> Result<(), Error> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM item WHERE uid = ?1 AND deleted_at IS NULL)",
        [uid],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(Error::MissingDependency);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sync_crypto::Keys;
    use crate::storage::sync_dav::Error as DavError;
    use crate::storage::sync_dav::LogError;
    use crate::storage::sync_dav::walk_logs;
    use clip_store::settings::SyncChunkSize;

    fn direct_card_db() -> Db {
        let mut db = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let hash = content_hash(Kind::Text, "original") as i64;
        db.connection().execute("INSERT INTO item(uid,kind,text,content_hash,ts,updated_at) VALUES('card',0,'original',?1,1,1)", [hash]).unwrap();
        db.start_sync_journal().unwrap();
        db
    }

    fn direct_card(uid: &str, body: &str, rev: i64) -> SentCard {
        SentCard {
            uid: uid.into(),
            kind: 0,
            text: body.into(),
            content_hash: Some(content_hash(Kind::Text, body) as i64),
            rev: Some(rev),
            source: Some("Test editor".into()),
            paste_count: Some(3),
        }
    }

    #[test]
    fn manual_card_same_uid_and_revision_does_not_replace_text() {
        let mut db = direct_card_db();
        assert_eq!(
            db.receive_sent_cards("peer", vec![direct_card("card", "unexpected", 1)])
                .unwrap(),
            0
        );
        assert_eq!(text(&db), "original");
        assert_eq!(db.count_items(), 1);
    }

    #[test]
    fn manual_card_newer_conflict_preserves_both_texts_until_resolution() {
        let mut db = direct_card_db();
        for _ in 0..2 {
            db.receive_sent_cards("peer", vec![direct_card("card", "remote edit", 2)])
                .unwrap();
        }
        assert_eq!(text(&db), "original");
        assert_eq!(db.count_items(), 1);
        let (id, count): (i64, i64) = db
            .connection()
            .query_row("SELECT min(id), count(*) FROM sync_conflict", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(count, 1);
        db.resolve_sync_conflict(id, ConflictChoice::Remote)
            .unwrap();
        assert_eq!(text(&db), "remote edit");
    }

    #[test]
    fn manual_card_equal_content_merges_alias_and_paste_count() {
        let mut db = direct_card_db();
        db.receive_sent_cards("peer", vec![direct_card("other-card", "original", 1)])
            .unwrap();
        assert_eq!(db.count_items(), 1);
        let alias: String = db
            .connection()
            .query_row(
                "SELECT local_uid FROM sync_card_alias WHERE remote_uid='other-card'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alias, "card");
        let (count, source): (i64, String) = db.connection().query_row("SELECT i.paste_count, s.name FROM item i JOIN source_app s ON s.id=i.source_app_id", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((count, source.as_str()), (3, "Test editor"));
    }

    #[test]
    fn same_picture_label_with_different_asset_sha_stays_separate() {
        use sha2::{Digest, Sha256};
        let mut a = direct_card_db();
        let mut b = direct_card_db();
        let mut images = BTreeSet::new();
        for (db, uid, bytes) in [
            (&mut a, "remote-photo", b"one"),
            (&mut b, "local-photo", b"two"),
        ] {
            let asset = format!("{uid}-asset");
            let object =
                ImageObject::new(&format!("{:x}", Sha256::digest(bytes)), 3, "image/png").unwrap();
            db.connection().execute("INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,ref_count,created_at,updated_at)
                VALUES(?1,?2,1,?3,'image/png',3,1,1,1)", params![asset, object.hex(), object.relative_path()]).unwrap();
            db.connection()
                .execute(
                    "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES(?1,3,'photo',1,1)",
                    [uid],
                )
                .unwrap();
            db.connection()
                .execute(
                    "INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES(?1,?2,1)",
                    params![uid, asset],
                )
                .unwrap();
            images.insert(object);
        }
        let peer = sender(&a);
        let target = add_peer(&b, &peer);
        b.apply_sync_batch_with_images(target, &peer, &receive(&a, &peer, 0), &images)
            .unwrap();
        let pictures: i64 = b
            .connection()
            .query_row(
                "SELECT count(*) FROM item WHERE kind = 3 AND deleted_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pictures, 2);
    }

    fn sender(db: &Db) -> String {
        db.connection()
            .query_row(
                "SELECT value FROM meta WHERE key = 'device_id'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn add_peer(db: &Db, peer: &str) -> i64 {
        db.connection()
            .execute(
                "INSERT INTO sync_device(kind, device_uid, name, enabled, created_at, updated_at)
                         VALUES('webdav', ?1, ?1, 1, 0, 0)",
                [peer],
            )
            .unwrap();
        db.connection().last_insert_rowid()
    }

    fn receive(source: &Db, sender: &str, after: i64) -> Batch {
        let size = SyncChunkSize::Mb20;
        let outgoing = Batch::read(source, after, size).unwrap().unwrap();
        authenticate(sender, &outgoing)
    }

    fn authenticate(sender: &str, outgoing: &Batch) -> Batch {
        let size = SyncChunkSize::Mb20;
        let keys = Keys::expand(&[41; 32]).unwrap();
        Batch::open(
            &keys,
            sender,
            outgoing.after(),
            size,
            &outgoing.seal(&keys, sender, size).unwrap(),
        )
        .unwrap()
    }

    fn text(db: &Db) -> String {
        db.connection()
            .query_row(
                "SELECT text FROM item WHERE uid = 'card' AND deleted_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn independent_text_cards_keep_local_ids_and_share_later_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let b_path = dir.path().join("b.db");
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let a_id = sender(&a);
        let b_id = sender(&b);
        let at_a = add_peer(&a, &b_id);
        let at_b = add_peer(&b, &a_id);
        for (db, uid) in [(&mut a, "a-card"), (&mut b, "b-card")] {
            db.connection()
                .execute(
                    "INSERT INTO item(id, uid, kind, text, ts, updated_at)
                VALUES(42, ?1, 0, 'original', 1, 1)",
                    [uid],
                )
                .unwrap();
            db.start_sync_journal().unwrap();
        }
        let first_a = receive(&a, &a_id, 0);
        let first_b = receive(&b, &b_id, 0);
        // A 先编辑，B 仍可通过已发布首版找到 A 原来对应的那张卡。
        a.connection()
            .execute(
                "UPDATE item SET text='edited by A', rev=rev+1 WHERE id=42",
                [],
            )
            .unwrap();
        assert_eq!(
            a.apply_sync_batch(at_a, &b_id, &first_b).unwrap().conflicts,
            0
        );
        assert_eq!(
            b.apply_sync_batch(at_b, &a_id, &first_a).unwrap().conflicts,
            0
        );
        drop(b);
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let after_a = first_a.changes().last().unwrap().seq;
        let after_b = first_b.changes().last().unwrap().seq;
        let edit_a = receive(&a, &a_id, after_a);
        assert_eq!(
            b.apply_sync_batch(at_b, &a_id, &edit_a).unwrap().conflicts,
            0
        );
        let card = |db: &Db| {
            db.connection()
                .query_row(
                    "SELECT count(*), id, uid, text FROM item WHERE deleted_at IS NULL",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    },
                )
                .unwrap()
        };
        assert_eq!(card(&b), (1, 42, "b-card".into(), "edited by A".into()));
        b.connection()
            .execute(
                "UPDATE item SET text='edited by B', rev=rev+1 WHERE id=42",
                [],
            )
            .unwrap();
        let edit_b = receive(&b, &b_id, after_b);
        assert_eq!(
            a.apply_sync_batch(at_a, &b_id, &edit_b).unwrap().conflicts,
            0
        );
        assert_eq!(card(&a), (1, 42, "a-card".into(), "edited by B".into()));

        a.connection()
            .execute(
                "UPDATE item SET text='A concurrent', rev=rev+1 WHERE id=42",
                [],
            )
            .unwrap();
        b.connection()
            .execute(
                "UPDATE item SET text='B concurrent', rev=rev+1 WHERE id=42",
                [],
            )
            .unwrap();
        let edit_a_second = receive(&a, &a_id, edit_a.changes().last().unwrap().seq);
        let edit_b_second = receive(&b, &b_id, edit_b.changes().last().unwrap().seq);
        assert_eq!(
            a.apply_sync_batch(at_a, &b_id, &edit_b_second)
                .unwrap()
                .conflicts,
            1
        );
        assert_eq!(
            b.apply_sync_batch(at_b, &a_id, &edit_a_second)
                .unwrap()
                .conflicts,
            1
        );
        let conflict = a.next_sync_conflict(0).unwrap().unwrap();
        assert!(conflict.can_resolve);
        a.resolve_sync_conflict(conflict.id, ConflictChoice::Remote)
            .unwrap();
        let resolution = receive(&a, &a_id, edit_a_second.changes().last().unwrap().seq);
        b.apply_sync_batch(at_b, &a_id, &resolution).unwrap();
        assert_eq!(card(&a).3, "B concurrent");
        assert_eq!(card(&b).3, "B concurrent");
        assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
    }

    #[test]
    fn notes_scope_keeps_local_metadata_out_of_text_batches_and_resumes_new_edits() {
        let dir = tempfile::tempdir().unwrap();
        let a_path = dir.path().join("a.db");
        let mut a = crate::storage::open_sync_test_db(&a_path).unwrap();
        let mut b = crate::storage::open_sync_test_db(&dir.path().join("b.db")).unwrap();
        let a_id = sender(&a);
        let b_target = add_peer(&b, &a_id);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'public-cat', 'Public', 1, 1);
            INSERT INTO item(id, uid, kind, text, ts, category_id, updated_at) VALUES(1, 'card', 0, 'first', 1, 1, 1);") .unwrap();
        a.set_note("card", "public note");
        let first = receive(&a, &a_id, 0);
        b.apply_sync_batch(b_target, &a_id, &first).unwrap();

        a.set_notes_scope(false).unwrap();
        b.set_notes_scope(false).unwrap();
        drop(a);
        let mut a = crate::storage::open_sync_test_db(&a_path).unwrap();
        a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(2, 'private-cat', 'Private', 2, 2);
            UPDATE category SET name = 'Private rename' WHERE id = 1;
            UPDATE item SET category_id = 2 WHERE uid = 'card';") .unwrap();
        assert!(
            Batch::read(&a, first.cursor(), SyncChunkSize::Mb20)
                .unwrap()
                .is_none()
        );
        a.set_note("card", "private note");
        a.connection()
            .execute("UPDATE item SET text = 'second' WHERE uid = 'card'", [])
            .unwrap();
        let off = receive(&a, &a_id, first.cursor());
        assert_eq!(off.changes().len(), 1);
        assert_eq!(off.changes()[0].entity, "item");
        assert!(!off.changes()[0].payload.contains("private-cat"));
        b.apply_sync_batch(b_target, &a_id, &off).unwrap();
        assert_eq!(text(&b), "second");
        assert_eq!(
            b.connection()
                .query_row(
                    "SELECT body FROM item_note WHERE item_uid = 'card'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "public note"
        );
        assert_eq!(b.sync_pull_cursor(b_target, &a_id).unwrap(), off.cursor());

        a.set_notes_scope(true).unwrap();
        assert!(
            Batch::read(&a, off.cursor(), SyncChunkSize::Mb20)
                .unwrap()
                .is_none()
        );
        a.connection()
            .execute_batch(
                "UPDATE category SET color = 3 WHERE id = 1;
            UPDATE item SET text = 'third' WHERE uid = 'card';",
            )
            .unwrap();
        a.set_note("card", "new note");
        let on = receive(&a, &a_id, off.cursor());
        b.apply_sync_batch(b_target, &a_id, &on).unwrap();
        let view = |db: &Db| {
            db.connection()
                .query_row(
                    "SELECT c.name, n.body FROM item i JOIN category c ON c.id = i.category_id
                JOIN item_note n ON n.item_uid = i.uid WHERE i.uid = 'card'",
                    [],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .unwrap()
        };
        assert_eq!(view(&b), ("Public".into(), "new note".into()));
        assert_eq!(view(&a), ("Private".into(), "new note".into()));
        a.set_category(&[1], Some(1));
        a.set_category(&[1], None);
        let unassigned = receive(&a, &a_id, on.cursor());
        b.apply_sync_batch(b_target, &a_id, &unassigned).unwrap();
        assert!(
            b.connection()
                .query_row(
                    "SELECT category_id IS NULL FROM item WHERE uid = 'card'",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
        );
    }

    #[test]
    fn notes_scope_does_not_publish_private_metadata_in_first_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        for reopen_before_seed in [false, true] {
            let mut db = crate::storage::open_sync_test_db(
                &dir.path().join(format!("{reopen_before_seed}.db")),
            )
            .unwrap();
            db.set_notes_scope(false).unwrap();
            db.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'private-cat', 'Private', 1, 1);
                INSERT INTO item(uid, kind, text, ts, category_id, updated_at) VALUES('card', 0, 'body', 1, 1, 1);").unwrap();
            db.set_note("card", "private note");
            if reopen_before_seed {
                db.set_notes_scope(true).unwrap();
            }
            db.start_sync_journal().unwrap();
            let first = receive(&db, &sender(&db), 0);
            assert_eq!(first.changes().len(), 1);
            let payload: serde_json::Value =
                serde_json::from_str(&first.changes()[0].payload).unwrap();
            assert_eq!(payload["text"], "body");
            assert!(payload["category_uid"].is_null());
        }
    }

    #[test]
    fn settings_sync_merges_independent_fields_and_resolves_same_field_conflict() {
        use clip_store::settings::Settings;
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let b_path = dir.path().join("b.db");
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let a_target = add_peer(&a, &b_id);
        let b_target = add_peer(&b, &a_id);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let defaults = Settings::default();
        let mut left = defaults.clone();
        left.theme = "linen".into();
        left.hotkey_clip = "Ctrl+F8".into();
        a.journal_settings(&defaults, &left, true).unwrap();
        a.journal_settings(&defaults, &left, true).unwrap();
        let first = receive(&a, &a_id, 0);
        assert_eq!(first.changes().len(), 1);
        b.apply_sync_batch(b_target, &a_id, &first).unwrap();
        let mut right = defaults.clone();
        right.hotkey_clip = "Ctrl+F9".into();
        // 保存本机其他偏好时，不覆盖尚未生效的同步主题。
        let mut unrelated = right.clone();
        unrelated.radius_scale = 120;
        b.journal_settings(&right, &unrelated, false).unwrap();
        b.overlay_sync_settings(&mut right).unwrap();
        assert_eq!((right.theme.as_str(), right.radius_scale), ("linen", 120));
        assert_eq!(right.hotkey_clip, "Ctrl+F9");
        let mut a_edit = left.clone();
        a_edit.theme = "graphite".into();
        let mut b_edit = right.clone();
        b_edit.theme = "silver".into();
        a.journal_settings(&left, &a_edit, false).unwrap();
        b.journal_settings(&right, &b_edit, false).unwrap();
        let b_changes = receive(&b, &b_id, 0);
        assert_eq!(
            a.apply_sync_batch(a_target, &b_id, &b_changes)
                .unwrap()
                .conflicts,
            1
        );
        let entry = a.next_sync_conflict(0).unwrap().unwrap();
        assert!(entry.can_resolve);
        assert_eq!(entry.local.as_deref(), Some("theme: \"graphite\""));
        assert_eq!(entry.remote.as_deref(), Some("theme: \"silver\""));
        a.resolve_sync_conflict(entry.id, ConflictChoice::Remote)
            .unwrap();
        let resolved = receive(&a, &a_id, first.cursor());
        assert_eq!(
            b.apply_sync_batch(b_target, &a_id, &resolved)
                .unwrap()
                .conflicts,
            1
        );
        drop(b);
        let b = crate::storage::open_sync_test_db(&b_path).unwrap();
        for (db, mut local, hotkey) in [(&a, left, "Ctrl+F8"), (&b, right, "Ctrl+F9")] {
            db.overlay_sync_settings(&mut local).unwrap();
            assert_eq!((local.theme.as_str(), local.radius_scale), ("silver", 120));
            assert_eq!(local.hotkey_clip, hotkey);
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        }
    }

    #[test]
    fn disabled_settings_do_not_publish_or_apply_and_restart_from_new_edits() {
        use clip_store::settings::Settings;
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let b_path = dir.path().join("b.db");
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let a_target = add_peer(&a, &b_id);
        let b_target = add_peer(&b, &a_id);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let defaults = Settings::default();
        let mut off = defaults.clone();
        off.sync.sync_allowed_settings = false;
        let mut private = off.clone();
        private.theme = "graphite".into();
        b.mark_settings_scope_boundary().unwrap();
        b.journal_settings(&off, &private, false).unwrap();

        let mut remote = defaults.clone();
        remote.theme = "linen".into();
        a.journal_settings(&defaults, &remote, false).unwrap();
        a.connection()
            .execute(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card',0,'first',1,1)",
                [],
            )
            .unwrap();
        let first = receive(&a, &a_id, 0);
        b.apply_sync_batch(b_target, &a_id, &first).unwrap();
        b.overlay_sync_settings(&mut private).unwrap();
        assert_eq!(private.theme, "graphite");
        assert_eq!(text(&b), "first");
        assert_eq!(b.sync_pull_cursor(b_target, &a_id).unwrap(), first.cursor());
        assert!(
            Batch::read(&b, 0, SyncChunkSize::Mb20)
                .unwrap()
                .unwrap()
                .changes()
                .iter()
                .all(|c| c.origin_device == a_id)
        );

        b.mark_settings_scope_boundary().unwrap();
        private.sync.sync_allowed_settings = true;
        b.journal_settings(&defaults, &private, true).unwrap();
        drop(b);
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        b.overlay_sync_settings(&mut private).unwrap();
        assert_eq!(private.theme, "graphite");
        let mut edit = private.clone();
        edit.theme = "silver".into();
        b.journal_settings(&private, &edit, false).unwrap();
        let resumed = receive(&b, &b_id, 0);
        a.apply_sync_batch(a_target, &b_id, &resumed).unwrap();
        a.overlay_sync_settings(&mut remote).unwrap();
        assert_eq!(remote.theme, "silver");
        assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
    }

    #[test]
    fn concurrent_paste_counts_converge_without_a_card_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&dir.path().join("b.db")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let a_target = add_peer(&a, &b_id);
        let b_target = add_peer(&b, &a_id);
        a.connection().execute("INSERT INTO item(uid, kind, text, preview, text_len, content_hash, ts, updated_at) VALUES('card',0,'text','text',4,42,1,1)", []).unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let initial = receive(&a, &a_id, 0);
        b.apply_sync_batch(b_target, &a_id, &initial).unwrap();
        a.connection()
            .execute(
                "UPDATE item SET paste_count = 3, last_pasted_at = 10 WHERE uid = 'card'",
                [],
            )
            .unwrap();
        let card_id: i64 = b
            .connection()
            .query_row("SELECT id FROM item WHERE uid = 'card'", [], |r| r.get(0))
            .unwrap();
        for _ in 0..7 {
            b.bump_paste(card_id as u64, true, 20).unwrap();
        }
        let a_update = receive(&a, &a_id, initial.changes().last().unwrap().seq);
        let b_update = receive(&b, &b_id, 0);
        assert_eq!(a_update.changes().len(), 1);
        assert_eq!(a_update.changes()[0].entity, "paste");
        assert_eq!(
            b_update
                .changes()
                .iter()
                .filter(|change| change.entity == "item")
                .count(),
            1,
            "only the forwarded original card, not local promotions"
        );
        assert_eq!(
            b.apply_sync_batch(b_target, &a_id, &a_update)
                .unwrap()
                .conflicts,
            0
        );
        assert_eq!(
            a.apply_sync_batch(a_target, &b_id, &b_update)
                .unwrap()
                .conflicts,
            0
        );
        for (db, when) in [(&a, 10), (&b, 20)] {
            let stats = db
                .connection()
                .query_row(
                    "SELECT paste_count, last_pasted_at, text FROM item WHERE uid = 'card'",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(stats, (7, when, "text".into()));
        }
    }

    #[test]
    fn two_databases_apply_snapshot_increment_conflict_and_forwarded_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let b_path = dir.path().join("b.db");
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let a_target = add_peer(&a, &b_id);
        let b_target = add_peer(&b, &a_id);
        a.connection().execute_batch("INSERT INTO category(uid, name, created_at, updated_at) VALUES('cat', 'work', 1, 1);
            INSERT INTO item(uid, kind, text, ts, pinned, category_id, updated_at) VALUES('card', 0, 'first', 1, 1, 1, 1);
            INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'note', 1);
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);").unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let first = receive(&a, &a_id, 0);
        assert!(matches!(
            b.apply_sync_batch(b_target, &b_id, &first),
            Err(Error::Invalid)
        ));
        a.connection()
            .execute(
                "UPDATE item SET text = 'second', paste_count = 4 WHERE uid = 'card'",
                [],
            )
            .unwrap();
        let next = receive(&a, &a_id, first.cursor());
        let interrupted = walk_logs(
            0,
            next.cursor(),
            |cursor| {
                if cursor == 0 {
                    Ok(authenticate(&a_id, &first))
                } else {
                    Err(LogError::Dav(DavError::Transport))
                }
            },
            |batch| {
                assert_eq!(
                    b.apply_sync_batch(b_target, &a_id, batch)
                        .map_err(LogError::Apply)?,
                    Applied {
                        changed: 4,
                        conflicts: 0
                    }
                );
                Ok(())
            },
        );
        assert!(matches!(
            interrupted,
            Err(LogError::Dav(DavError::Transport))
        ));
        assert_eq!(text(&b), "first");
        assert_eq!(b.connection().query_row("SELECT c.uid, n.body, t.topped_at, i.pinned FROM item i JOIN category c ON c.id = i.category_id JOIN item_note n ON i.uid = n.item_uid JOIN item_top t ON i.uid = t.item_uid", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))).unwrap(), ("cat".into(), "note".into(), 1, 1));
        let forwarded = receive(&b, &b_id, 0);
        assert_eq!(
            forwarded
                .changes()
                .iter()
                .map(|c| &c.change_id)
                .collect::<Vec<_>>(),
            first
                .changes()
                .iter()
                .map(|c| &c.change_id)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            a.apply_sync_batch(a_target, &b_id, &forwarded).unwrap(),
            Applied::default()
        );
        drop(b);
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let after = b.sync_pull_cursor(b_target, &a_id).unwrap();
        assert_eq!(after, first.cursor());
        assert!(matches!(
            b.apply_sync_batch(b_target, &a_id, &first),
            Err(Error::Stale)
        ));
        assert_eq!(
            walk_logs(
                after,
                next.cursor(),
                |cursor| {
                    assert_eq!(cursor, first.cursor());
                    Ok(receive(&a, &a_id, cursor))
                },
                |batch| {
                    assert_eq!(
                        b.apply_sync_batch(b_target, &a_id, batch)
                            .map_err(LogError::Apply)?
                            .changed,
                        1
                    );
                    Ok(())
                }
            )
            .unwrap(),
            next.cursor()
        );
        assert_eq!(text(&b), "second");
        // 先应用一个无分叉的删除，确认只留墓碑，不牵动其它卡片。
        a.connection()
            .execute("DELETE FROM item_top WHERE item_uid = 'card'", [])
            .unwrap();
        let untop = receive(&a, &a_id, next.cursor());
        assert_eq!(
            b.apply_sync_batch(b_target, &a_id, &untop).unwrap().changed,
            1
        );
        let tombstone: bool = b
            .connection()
            .query_row(
                "SELECT deleted_at IS NOT NULL FROM item_top WHERE item_uid = 'card'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(tombstone);
        assert_eq!(text(&b), "second");
        b.connection()
            .execute("UPDATE item SET text = 'local' WHERE uid = 'card'", [])
            .unwrap();
        a.connection()
            .execute("DELETE FROM item WHERE uid = 'card'", [])
            .unwrap();
        let deletion = receive(&a, &a_id, untop.cursor());
        assert_eq!(
            b.apply_sync_batch(b_target, &a_id, &deletion).unwrap(),
            Applied {
                changed: 0,
                conflicts: 1
            }
        );
        assert_eq!(text(&b), "local");
        let preview = b.next_sync_conflict(0).unwrap().unwrap();
        assert_eq!(preview.local.as_deref(), Some("local"));
        assert!(!preview.local_deleted);
        assert!(preview.remote_deleted);
        assert!(b.next_sync_conflict(preview.id).unwrap().is_none());
        assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
        assert_eq!(
            b.sync_pull_cursor(b_target, &a_id).unwrap(),
            deletion.cursor()
        );
    }

    #[test]
    fn conflict_review_reads_bounded_remote_text_without_resolving() {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let a_id = sender(&a);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let target = add_peer(&b, &a_id);
        a.connection()
            .execute(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)",
                [],
            )
            .unwrap();
        let batch = receive(&a, &a_id, 0);
        b.apply_sync_batch(target, &a_id, &batch).unwrap();
        b.connection()
            .execute("UPDATE item SET text = 'local' WHERE uid = 'card'", [])
            .unwrap();
        a.connection()
            .execute(
                "UPDATE item SET text = ?1 WHERE uid = 'card'",
                ["对".repeat(600)],
            )
            .unwrap();
        let next = receive(&a, &a_id, batch.cursor());
        b.apply_sync_batch(target, &a_id, &next).unwrap();
        let preview = b.next_sync_conflict(0).unwrap().unwrap();
        assert_eq!(preview.entity, "item");
        assert_eq!(preview.local.as_deref(), Some("local"));
        assert_eq!(preview.remote.unwrap(), "对".repeat(321));
        assert!(!preview.remote_deleted);
        assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
        assert_eq!(b.next_sync_conflict(0).unwrap().unwrap().id, preview.id);
    }

    fn conflicting_text() -> (Db, Db, String, String, i64, i64, Batch) {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection()
            .execute(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)",
                [],
            )
            .unwrap();
        let base = receive(&a, &a_id, 0);
        b.apply_sync_batch(in_b, &a_id, &base).unwrap();
        a.connection()
            .execute("UPDATE item SET text = 'left' WHERE uid = 'card'", [])
            .unwrap();
        b.connection()
            .execute("UPDATE item SET text = 'right' WHERE uid = 'card'", [])
            .unwrap();
        let left = receive(&a, &a_id, base.cursor());
        b.apply_sync_batch(in_b, &a_id, &left).unwrap();
        (a, b, a_id, b_id, in_a, in_b, left)
    }

    #[test]
    fn stale_conflict_review_cannot_overwrite_a_newer_edit() {
        let (_, mut b, _, _, _, _, _) = conflicting_text();
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.can_resolve);
        b.connection()
            .execute("UPDATE item SET text = 'newer' WHERE uid = 'card'", [])
            .unwrap();
        assert!(matches!(
            b.resolve_sync_conflict(pick.id, ConflictChoice::Local),
            Err(Error::Stale)
        ));
        assert_eq!(text(&b), "newer");
        assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
        assert!(!b.next_sync_conflict(0).unwrap().unwrap().can_resolve);
    }

    #[test]
    fn card_deletion_and_edit_can_converge_to_either_version() {
        for choice in [ConflictChoice::Local, ConflictChoice::Remote] {
            let mut a =
                crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
            let mut b =
                crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
            let (a_id, b_id) = (sender(&a), sender(&b));
            let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
            a.start_sync_journal().unwrap();
            b.start_sync_journal().unwrap();
            a.connection().execute("INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)", []).unwrap();
            let base = receive(&a, &a_id, 0);
            b.apply_sync_batch(in_b, &a_id, &base).unwrap();
            a.connection()
                .execute("DELETE FROM item WHERE uid = 'card'", [])
                .unwrap();
            b.connection()
                .execute("UPDATE item SET text = 'kept' WHERE uid = 'card'", [])
                .unwrap();
            let deletion = receive(&a, &a_id, base.cursor());
            b.apply_sync_batch(in_b, &a_id, &deletion).unwrap();
            let pick = b.next_sync_conflict(0).unwrap().unwrap();
            assert!(pick.remote_deleted && pick.can_resolve && !pick.can_keep_both);
            if matches!(choice, ConflictChoice::Remote) {
                b.connection().execute("INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at) VALUES ('note', 'card', 1, 2, '{}', '{}', 1)", []).unwrap();
                assert!(b.next_sync_conflict(0).unwrap().unwrap().child_conflict);
                assert!(matches!(
                    b.resolve_sync_conflict(pick.id, choice),
                    Err(Error::Stale)
                ));
                assert_eq!(text(&b), "kept");
                b.connection()
                    .execute(
                        "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
                        [],
                    )
                    .unwrap();
            }
            b.resolve_sync_conflict(pick.id, choice).unwrap();
            let resolved = receive(&b, &b_id, 0);
            let keep = matches!(choice, ConflictChoice::Local);
            if !keep {
                a.connection().execute("INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at) VALUES ('note', 'card', 1, 2, '{}', '{}', 1)", []).unwrap();
                assert!(matches!(
                    a.apply_sync_batch(in_a, &b_id, &resolved),
                    Err(Error::MissingDependency)
                ));
                assert_eq!(a.sync_pull_cursor(in_a, &b_id).unwrap(), 0);
                a.connection()
                    .execute(
                        "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
                        [],
                    )
                    .unwrap();
            }
            a.apply_sync_batch(in_a, &b_id, &resolved).unwrap();
            for db in [&a, &b] {
                assert_eq!(db.count_items(), usize::from(keep));
                if keep {
                    assert_eq!(text(db), "kept");
                }
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            }
        }
    }

    #[test]
    fn text_resolution_round_trip() {
        for (choice, expected) in [
            (ConflictChoice::Local, "right"),
            (ConflictChoice::Remote, "left"),
        ] {
            let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
            let preview = b.next_sync_conflict(0).unwrap().unwrap();
            assert!(b.load_items()[0].sync_conflict);
            b.resolve_sync_conflict(preview.id, choice).unwrap();
            assert!(!b.load_items()[0].sync_conflict);
            assert_eq!(text(&b), expected);
            assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
            assert!(matches!(
                b.resolve_sync_conflict(preview.id, choice),
                Err(Error::Stale)
            ));
            // B 的日志先带自己的分支，再带裁决；A 无须预先见过 B 的分支。
            let resolution = receive(&b, &b_id, 0).supported_prefix().unwrap();
            a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
            assert!(!a.load_items()[0].sync_conflict);
            assert_eq!(text(&a), expected);
            assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
            // 转发回裁决者不重开冲突，后续普通编辑仍沿着裁决后的版本推进。
            let echo = receive(&a, &a_id, left.cursor());
            assert_eq!(
                b.apply_sync_batch(in_b, &a_id, &echo).unwrap(),
                Applied::default()
            );
            a.connection()
                .execute("UPDATE item SET text = 'after' WHERE uid = 'card'", [])
                .unwrap();
            let next = receive(&a, &a_id, echo.cursor());
            b.apply_sync_batch(in_b, &a_id, &next).unwrap();
            assert_eq!(text(&b), "after");
            assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
        }
    }

    #[test]
    fn concurrent_resolutions_of_the_same_pair_converge() {
        for choice in [ConflictChoice::Remote, ConflictChoice::Local] {
            let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
            let right = receive(&b, &b_id, 0);
            a.apply_sync_batch(in_a, &b_id, &right).unwrap();
            for (db, choice) in [(&mut a, ConflictChoice::Local), (&mut b, choice)] {
                let pick = db.next_sync_conflict(0).unwrap().unwrap();
                db.resolve_sync_conflict(pick.id, choice).unwrap();
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            }
            let from_a = receive(&a, &a_id, left.cursor());
            let from_b = receive(&b, &b_id, right.cursor());
            let local = from_b.changes().last().unwrap();
            let remote = from_a.changes().last().unwrap();
            let expected =
                if remote.change_id > local.change_id || matches!(choice, ConflictChoice::Remote) {
                    "left"
                } else {
                    "right"
                };

            // 模拟旧版已经把两条裁决记成冲突，并推进了拉取游标。
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("legacy.db");
            b.connection()
                .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
                .unwrap();
            let legacy = crate::storage::open_sync_test_db(&path).unwrap();
            legacy.connection().execute(
                "INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
                 VALUES ('item', 'card', ?1, ?2, json_object('change_id', ?3), ?4, 1)",
                params![local.rev, remote.rev, local.change_id, serde_json::to_string(remote).unwrap()],
            ).unwrap();
            legacy.connection().execute("UPDATE sync_cursor SET pull_seq = ?1, remote_change_id = ?2 WHERE device_row = ?3",
                params![from_a.cursor(), remote.change_id, in_b]).unwrap();
            drop(legacy);
            let mut legacy = crate::storage::open_sync_test_db(&path).unwrap();
            assert_eq!(legacy.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(text(&legacy), expected);
            assert_eq!(
                legacy.sync_pull_cursor(in_b, &a_id).unwrap(),
                from_a.cursor()
            );

            a.apply_sync_batch(in_a, &b_id, &from_b).unwrap();
            b.apply_sync_batch(in_b, &a_id, &from_a).unwrap();
            for db in [&a, &b] {
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
                assert_eq!(text(db), expected);
            }
            a.connection()
                .execute(
                    "UPDATE item SET text = 'edited on A' WHERE uid = 'card'",
                    [],
                )
                .unwrap();
            let next = receive(&a, &a_id, from_a.cursor());
            for receiver in [&mut b, &mut legacy] {
                receiver.apply_sync_batch(in_b, &a_id, &next).unwrap();
                assert_eq!(text(receiver), "edited on A");
                assert_eq!(receiver.pending_sync_conflicts().unwrap(), 0);
                assert!(!receiver.load_items()[0].sync_conflict);
            }
            b.connection()
                .execute(
                    "UPDATE item SET text = 'edited on B' WHERE uid = 'card'",
                    [],
                )
                .unwrap();
            let next = receive(&b, &b_id, from_b.cursor());
            a.apply_sync_batch(in_a, &b_id, &next).unwrap();
            assert_eq!(text(&a), "edited on B");
            assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
        }
    }

    #[test]
    fn delayed_card_resolution_keeps_edits_made_after_local_choice() {
        let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
        let right = receive(&b, &b_id, 0);
        a.apply_sync_batch(in_a, &b_id, &right).unwrap();
        for db in [&mut a, &mut b] {
            let pick = db.next_sync_conflict(0).unwrap().unwrap();
            db.resolve_sync_conflict(pick.id, ConflictChoice::Local)
                .unwrap();
        }
        let from_a = receive(&a, &a_id, left.cursor());
        let from_b = receive(&b, &b_id, right.cursor());
        let (edited, receiver, edited_target, target, earlier, delayed) =
            if from_a.changes().last().unwrap().change_id
                < from_b.changes().last().unwrap().change_id
            {
                (&mut a, &mut b, in_a, in_b, &from_a, &from_b)
            } else {
                (&mut b, &mut a, in_b, in_a, &from_b, &from_a)
            };
        let sender = earlier.sender().unwrap();
        edited
            .connection()
            .execute("UPDATE item SET text = 'newer' WHERE uid = 'card'", [])
            .unwrap();
        receiver.apply_sync_batch(target, sender, earlier).unwrap();
        edited
            .apply_sync_batch(edited_target, delayed.sender().unwrap(), delayed)
            .unwrap();
        assert_eq!(text(edited), "newer");
        let next = receive(edited, sender, earlier.cursor());
        receiver.apply_sync_batch(target, sender, &next).unwrap();
        assert_eq!(text(receiver), "newer");
        assert_eq!(edited.pending_sync_conflicts().unwrap(), 0);
        assert_eq!(receiver.pending_sync_conflicts().unwrap(), 0);
    }

    #[test]
    fn card_marker_remains_until_last_related_conflict_closes() {
        let (_, mut db, _, _, _, _, _) = conflicting_text();
        let card = db.next_sync_conflict(0).unwrap().unwrap();
        // 分类与卡片可能碰巧同名，不应点亮卡片的冲突标记。
        for entity in ["note", "category"] {
            db.connection().execute(
                "INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
                 VALUES (?1, 'card', 1, 2, '{}', '{}', 1)",
                [entity],
            ).unwrap();
        }
        db.resolve_sync_conflict(card.id, ConflictChoice::Local)
            .unwrap();
        assert!(db.load_items()[0].sync_conflict);
        db.connection()
            .execute(
                "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
                [],
            )
            .unwrap();
        assert_eq!(db.pending_sync_conflicts().unwrap(), 1);
        assert!(!db.load_items()[0].sync_conflict);
    }

    #[test]
    fn keep_both_creates_one_shared_copy_even_after_retry() {
        let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        b.resolve_sync_conflict(pick.id, ConflictChoice::Both)
            .unwrap();
        let cards = |db: &Db| {
            let mut q = db
                .connection()
                .prepare("SELECT uid, text FROM item WHERE deleted_at IS NULL ORDER BY uid")
                .unwrap();
            q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap()
                .collect::<Result<BTreeMap<_, _>, _>>()
                .unwrap()
        };
        let expected = cards(&b);
        assert_eq!(expected.len(), 2);
        assert_eq!(expected["card"], "right");
        assert!(
            expected
                .iter()
                .any(|(uid, text)| uid != "card" && text == "left")
        );
        let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
        let echo = receive(&a, &a_id, left.cursor());
        b.apply_sync_batch(in_b, &a_id, &echo).unwrap();
        assert_eq!(cards(&a), expected);
        assert_eq!(cards(&b), expected);
        assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
        assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
    }

    #[test]
    fn incoming_resolution_does_not_overwrite_a_third_version() {
        let (mut a, mut b, _, b_id, in_a, _, _) = conflicting_text();
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        b.resolve_sync_conflict(pick.id, ConflictChoice::Local)
            .unwrap();
        a.connection()
            .execute("UPDATE item SET text = 'third' WHERE uid = 'card'", [])
            .unwrap();
        let resolution = receive(&b, &b_id, 0);
        a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
        assert_eq!(text(&a), "third");
        assert_eq!(a.pending_sync_conflicts().unwrap(), 2);
        let first = a.next_sync_conflict(0).unwrap().unwrap();
        let second = a.next_sync_conflict(first.id).unwrap().unwrap();
        assert_eq!(second.local.as_deref(), Some("third"));
        assert_eq!(second.remote.as_deref(), Some("right"));
    }

    #[test]
    fn pins_scope_omits_private_snapshot_and_resumes_only_new_changes() {
        let dir = tempfile::tempdir().unwrap();
        let a_path = dir.path().join("a.db");
        let mut a = crate::storage::open_sync_test_db(&a_path).unwrap();
        let mut b = crate::storage::open_sync_test_db(&dir.path().join("b.db")).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        a.set_pins_scope(false).unwrap();
        a.connection().execute_batch("INSERT INTO item(id, uid, kind, text, ts, updated_at, pinned) VALUES(1, 'card', 0, 'base', 1, 1, 1);
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);").unwrap();
        drop(a);
        a = crate::storage::open_sync_test_db(&a_path).unwrap();
        a.set_pins_scope(true).unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        b.set_pins_scope(false).unwrap();
        let state = |db: &Db| {
            db.connection().query_row("SELECT pinned, EXISTS(SELECT 1 FROM item_top WHERE item_uid = 'card' AND deleted_at IS NULL) FROM item WHERE uid = 'card'", [], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))).unwrap()
        };
        let first = receive(&a, &a_id, 0);
        assert_eq!(first.changes().len(), 1);
        b.apply_sync_batch(target, &a_id, &first).unwrap();
        assert_eq!(state(&a), (true, true));
        assert_eq!(state(&b), (false, false));
        a.set_pins_scope(false).unwrap();
        a.connection()
            .execute_batch(
                "UPDATE item SET pinned = 0; DELETE FROM item_top;
            UPDATE item SET pinned = 1;
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 2, 2);",
            )
            .unwrap();
        assert!(
            Batch::read(&a, first.cursor(), SyncChunkSize::Mb20)
                .unwrap()
                .is_none()
        );
        b.connection()
            .execute("UPDATE item SET pinned = 1", [])
            .unwrap();
        a.connection()
            .execute("UPDATE item SET text = 'off'", [])
            .unwrap();
        let off = receive(&a, &a_id, first.cursor());
        b.apply_sync_batch(target, &a_id, &off).unwrap();
        assert_eq!(state(&b), (true, false));
        assert_eq!(text(&b), "off");
        a.set_pins_scope(true).unwrap();
        a.connection()
            .execute_batch("DELETE FROM item_top; UPDATE item SET text = 'on';")
            .unwrap();
        let on = receive(&a, &a_id, off.cursor());
        assert_eq!(on.changes().len(), 1);
        b.apply_sync_batch(target, &a_id, &on).unwrap();
        assert_eq!(state(&b), (true, false));
        b.connection()
            .execute("UPDATE item SET pinned = 0", [])
            .unwrap();
        a.connection()
            .execute_batch(
                "UPDATE item SET pinned = 0; UPDATE item SET pinned = 1;
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 3, 3);",
            )
            .unwrap();
        let next = receive(&a, &a_id, on.cursor());
        b.apply_sync_batch(target, &a_id, &next).unwrap();
        assert_eq!(state(&b), (true, true));
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), next.cursor());
    }

    #[test]
    fn conflicting_pin_and_unpin_can_converge_to_either_version() {
        for choice in [ConflictChoice::Local, ConflictChoice::Remote] {
            let mut a =
                crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
            let mut b =
                crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
            let (a_id, b_id) = (sender(&a), sender(&b));
            let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
            a.start_sync_journal().unwrap();
            b.start_sync_journal().unwrap();
            a.connection().execute_batch("INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1);
                INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);").unwrap();
            let first = receive(&a, &a_id, 0);
            b.apply_sync_batch(in_b, &a_id, &first).unwrap();
            b.connection()
                .execute("UPDATE item_top SET topped_at = 2", [])
                .unwrap();
            a.connection().execute("DELETE FROM item_top", []).unwrap();
            let change = receive(&a, &a_id, first.cursor());
            b.apply_sync_batch(in_b, &a_id, &change).unwrap();
            let entry = b.next_sync_conflict(0).unwrap().unwrap();
            assert_eq!(entry.entity, "top");
            assert!(entry.can_resolve && entry.remote_deleted);
            b.set_pins_scope(false).unwrap();
            assert!(matches!(
                b.resolve_sync_conflict(entry.id, choice),
                Err(Error::Unsupported)
            ));
            b.set_pins_scope(true).unwrap();
            b.resolve_sync_conflict(entry.id, choice).unwrap();
            let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
            a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
            for db in [&a, &b] {
                let pinned: bool = db
                    .connection()
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM item_top WHERE deleted_at IS NULL)",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(pinned, matches!(choice, ConflictChoice::Local));
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
                assert_eq!(text(db), "base");
            }
        }
    }

    fn conflicting_notes(delete_remote: bool) -> (Db, Db, String, i64) {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection()
            .execute_batch(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1);
            INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'base note', 1);",
            )
            .unwrap();
        let base = receive(&a, &a_id, 0);
        b.apply_sync_batch(in_b, &a_id, &base).unwrap();
        b.connection()
            .execute("UPDATE item_note SET body = 'local'", [])
            .unwrap();
        let edit = if delete_remote {
            "DELETE FROM item_note"
        } else {
            "UPDATE item_note SET body = 'remote'"
        };
        a.connection().execute(edit, []).unwrap();
        let left = receive(&a, &a_id, base.cursor());
        b.apply_sync_batch(in_b, &a_id, &left).unwrap();
        (a, b, b_id, in_a)
    }

    #[test]
    fn note_delete_conflict_can_keep_either_version() {
        for (choice, body) in [
            (ConflictChoice::Local, Some("local")),
            (ConflictChoice::Remote, None),
        ] {
            let (mut a, mut b, b_id, in_a) = conflicting_notes(true);
            let pick = b.next_sync_conflict(0).unwrap().unwrap();
            assert!(pick.remote_deleted && pick.can_resolve);
            b.resolve_sync_conflict(pick.id, choice).unwrap();
            let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
            a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
            for db in [&a, &b] {
                let actual: Option<String> = db
                    .connection()
                    .query_row(
                        "SELECT body FROM item_note WHERE item_uid = 'card' AND deleted_at IS NULL",
                        [],
                        |r| r.get(0),
                    )
                    .optional()
                    .unwrap();
                assert_eq!(actual.as_deref(), body);
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
                assert_eq!(text(db), "base");
            }
        }
    }

    #[test]
    fn note_resolution_merges_current_pair_on_both_devices() {
        let (mut a, mut b, b_id, in_a) = conflicting_notes(false);
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        let note = |db: &Db| {
            db.connection()
                .query_row(
                    "SELECT body FROM item_note WHERE item_uid = 'card'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
        };
        b.resolve_sync_conflict(pick.id, ConflictChoice::MergeNotes)
            .unwrap();
        let resolution = receive(&b, &b_id, 0);
        a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
        assert_eq!(note(&a), "local\n\nremote");
        assert_eq!(note(&a), note(&b));
        assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
        assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
    }

    #[test]
    fn webdav_pull_watermarks_are_scoped_to_the_root_and_sender() {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let a_id = sender(&a);
        a.start_sync_journal().unwrap();
        a.connection().execute("INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'first', 1, 1)", []).unwrap();
        b.start_sync_journal().unwrap();
        let root_a = add_peer(&b, "root-a");
        add_peer(&b, "root-b");
        let stream_a = b.dav_pull_target("root-a", &a_id).unwrap();
        let stream_b = b.dav_pull_target("root-b", &a_id).unwrap();
        assert_ne!(stream_a, stream_b);
        assert_eq!(b.dav_pull_target("root-a", &a_id).unwrap(), stream_a);
        let batch = receive(&a, &a_id, 0);
        assert_eq!(
            b.apply_sync_batch(stream_a, &a_id, &batch).unwrap().changed,
            1
        );
        assert_eq!(b.sync_pull_cursor(stream_a, &a_id).unwrap(), batch.cursor());
        assert_eq!(b.sync_pull_cursor(stream_b, &a_id).unwrap(), 0);
        assert_eq!(
            b.apply_sync_batch(stream_b, &a_id, &batch).unwrap(),
            Applied::default()
        );
        b.connection()
            .execute("UPDATE sync_device SET enabled = 0 WHERE id = ?1", [root_a])
            .unwrap();
        assert!(b.dav_pull_target("root-a", &a_id).is_err());
        assert!(matches!(
            b.sync_pull_cursor(stream_a, &a_id),
            Err(Error::Stale)
        ));
        assert_eq!(b.sync_pull_cursor(stream_b, &a_id).unwrap(), batch.cursor());
    }

    #[test]
    fn image_scope_keeps_whole_cards_local_without_breaking_text_or_image_dependencies() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let a_path = dir.path().join("a.db");
        let b_path = dir.path().join("b.db");
        let mut a = crate::storage::open_sync_test_db(&a_path).unwrap();
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        b.start_sync_journal().unwrap();
        let image =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"image")), 5, "image/png").unwrap();
        a.set_attachment_scope(false).unwrap();
        a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, created_at, updated_at)
            VALUES('picture-bytes', ?1, 1, 'local', 'image/png', 5, 1, 1)", [image.hex()]).unwrap();
        a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('before-seed', 3, 1, 1);
            INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('before-seed', 'picture-bytes', 1);").unwrap();
        a.set_attachment_scope(true).unwrap();
        a.start_sync_journal().unwrap();
        assert!(Batch::read(&a, 0, SyncChunkSize::Mb8).unwrap().is_none());
        a.set_attachment_scope(false).unwrap();
        drop(a);
        let a = crate::storage::open_sync_test_db(&a_path).unwrap();
        a.connection()
            .execute_batch(
                "INSERT INTO item(uid, kind, ts, updated_at) VALUES('file', 4, 1, 1);
            INSERT INTO item_note(item_uid, body, updated_at) VALUES('file', 'private', 1);
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('file', 1, 1);
            UPDATE item SET pinned = 1, paste_count = 2 WHERE uid = 'file';
            INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'public', 2, 2);",
            )
            .unwrap();
        let first = receive(&a, &a_id, 0);
        assert_eq!(first.changes().len(), 1);
        b.apply_sync_batch(target, &a_id, &first).unwrap();
        assert_eq!(text(&b), "public");

        a.set_attachment_scope(true).unwrap();
        a.connection().execute_batch("UPDATE item SET paste_count = 3 WHERE uid = 'file';
            UPDATE item_note SET body = 'still local' WHERE item_uid = 'file';
            UPDATE item SET pinned = 1 WHERE uid = 'before-seed';
            INSERT INTO item(uid, kind, ts, updated_at) VALUES('new-picture', 3, 3, 3);
            INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('new-picture', 'picture-bytes', 3);").unwrap();
        let next = receive(&a, &a_id, first.cursor());
        assert_eq!(
            next.changes()
                .iter()
                .map(|c| c.entity.as_str())
                .collect::<Vec<_>>(),
            ["item", "asset", "image"]
        );
        b.apply_sync_batch_with_images(target, &a_id, &next, &BTreeSet::from([image]))
            .unwrap();
        assert_eq!(b.count_items(), 2);
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), next.cursor());
        assert_eq!(a.count_items(), 4);

        a.set_attachment_scope(false).unwrap();
        a.connection().execute_batch("UPDATE item SET pinned = 1, paste_count = 4 WHERE uid = 'new-picture';
            INSERT INTO item_note(item_uid, body, updated_at) VALUES('new-picture', 'private edit', 4);").unwrap();
        assert!(
            Batch::read(&a, next.cursor(), SyncChunkSize::Mb8)
                .unwrap()
                .is_none()
        );
        a.set_attachment_scope(true).unwrap();
        a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'cat', 'Public', 5, 5);
            UPDATE item SET category_id = 1 WHERE uid = 'new-picture';
            UPDATE item SET paste_count = 5 WHERE uid = 'new-picture';").unwrap();
        let edits = receive(&a, &a_id, next.cursor());
        b.apply_sync_batch(target, &a_id, &edits).unwrap();
        let state = b
            .connection()
            .query_row(
                "SELECT pinned, paste_count, category_id FROM item WHERE uid = 'new-picture'",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!((state.0, state.1), (0, 1));
        assert!(state.2.is_some());
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), edits.cursor());
    }

    #[test]
    fn card_names_and_sources_follow_scope_and_survive_pull() {
        use clip_store::db::asset::AssetKind;
        use clip_store::db::asset::NewAsset;
        use clip_store::settings::SyncSettings;
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a/a.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&dir.path().join("b/b.db")).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        let pixels = image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([5, 7, 9, x as u8 * 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let icon = Db::store_asset_at(
            a.connection(),
            a.root(),
            NewAsset {
                kind: AssetKind::Icon,
                bucket: "data/icons",
                bytes: png.get_ref(),
                width: 0,
                height: 0,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
        let source = a.source_app_upsert("Editor", &icon.uid).unwrap();
        let add = |db: &Db, kind: i64, uid: &str, text: &str| {
            db.connection()
                .execute(
                    "INSERT INTO item(uid, kind, text, ts, updated_at, source_app_id)
                VALUES(?1, ?2, ?3, 1, 1, ?4)",
                    params![uid, kind, text, source],
                )
                .unwrap();
        };
        let mut scope = SyncSettings {
            publish_source_icons: true,
            ..SyncSettings::default()
        };
        a.set_source_scope(&scope).unwrap();
        add(&a, 0, "private", "private text");
        a.start_sync_journal().unwrap();
        scope.publish_source = true;
        scope.publish_source_icons = false;
        a.set_source_scope(&scope).unwrap();
        add(&a, 1, "link", "https://example.test");
        scope.publish_source_icons = true;
        a.set_source_scope(&scope).unwrap();
        add(&a, 2, "color", "#112233");
        add(&a, 3, "picture", r"C:\Users\Local\原图.png");
        let batch = receive(&a, &a_id, 0);
        let payloads: BTreeMap<_, serde_json::Value> = batch
            .changes()
            .iter()
            .map(|ch| (ch.uid.as_str(), serde_json::from_str(&ch.payload).unwrap()))
            .collect();
        assert!(payloads["private"].get("source").is_none());
        assert_eq!(payloads["link"]["source"]["name"], "Editor");
        assert!(payloads["link"]["source"]["icon"].is_null());
        assert!(payloads["color"]["source"]["icon"].is_string());
        assert_eq!(payloads["picture"]["text"], "原图.png");
        b.start_sync_journal().unwrap();
        b.apply_sync_batch(target, &a_id, &batch).unwrap();
        let cards = b.load_items_in(b.root());
        assert!(
            cards
                .iter()
                .find(|card| card.uid == "private")
                .unwrap()
                .source
                .is_none()
        );
        for uid in ["link", "color", "picture"] {
            let card = cards.iter().find(|card| card.uid == uid).unwrap();
            assert_eq!(card.source.as_deref(), Some("Editor"));
            let path = card.source_icon.as_ref().unwrap();
            assert!(path.starts_with(b.root().join("data/icons")));
            assert_eq!(image::open(path).unwrap().to_rgba8(), pixels);
            if uid == "picture" {
                assert_eq!(card.text, "原图.png");
            }
        }
        let refs: i64 = b
            .connection()
            .query_row("SELECT ref_count FROM asset WHERE kind = 0", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(refs, 1);
    }

    #[test]
    fn independent_picture_seeds_share_later_card_and_image_changes() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let b_path = dir.path().join("b.db");
        let mut b = crate::storage::open_sync_test_db(&b_path).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        let original =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"same")), 4, "image/png").unwrap();
        let replacement =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"next")), 4, "image/png").unwrap();
        let add_asset = |db: &Db, uid: &str, object: &ImageObject, refs: i64| {
            db.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
                VALUES(?1, ?2, 1, ?3, 'image/png', 4, ?4, 1, 1)",
                params![uid, object.hex(), object.relative_path(), refs]).unwrap();
        };
        for (db, uid, asset) in [(&mut a, "a-card", "a-pic"), (&mut b, "b-card", "b-pic")] {
            add_asset(db, asset, &original, 1);
            db.connection()
                .execute(
                    "INSERT INTO item(id, uid, kind, ts, updated_at) VALUES(42, ?1, 3, 1, 1)",
                    [uid],
                )
                .unwrap();
            db.connection()
                .execute(
                    "INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES(?1, ?2, 1)",
                    params![uid, asset],
                )
                .unwrap();
            db.start_sync_journal().unwrap();
        }
        let from_a = receive(&a, &a_id, 0);
        let from_b = receive(&b, &b_id, 0);
        let objects = BTreeSet::from([original]);
        a.apply_sync_batch_with_images(in_a, &b_id, &from_b, &objects)
            .unwrap();
        let mut prefix = serde_json::to_value(&from_a).unwrap();
        let changes = prefix["changes"].as_array_mut().unwrap();
        assert_eq!(changes.pop().unwrap()["entity"], "image");
        let prefix: Batch = serde_json::from_value(prefix).unwrap();
        let prefix = authenticate(&a_id, &prefix);
        b.apply_sync_batch_with_images(in_b, &a_id, &prefix, &objects)
            .unwrap();
        let image_only = receive(&a, &a_id, prefix.cursor());
        b.apply_sync_batch_with_images(in_b, &a_id, &image_only, &objects)
            .unwrap();
        b = crate::storage::open_sync_test_db(&b_path).unwrap();
        for (db, uid, asset) in [(&a, "a-card", "a-pic"), (&b, "b-card", "b-pic")] {
            assert_eq!(db.count_items(), 1);
            let card = &db.load_items()[0];
            assert_eq!(
                (card.id, card.uid.as_str(), card.image_uid.as_str()),
                (42, uid, asset)
            );
        }
        a.connection()
            .execute("UPDATE item SET pinned = 1 WHERE uid = 'a-card'", [])
            .unwrap();
        add_asset(&a, "next-pic", &replacement, 0);
        a.connection()
            .execute(
                "UPDATE item_image SET image_uid = 'next-pic' WHERE item_uid = 'a-card'",
                [],
            )
            .unwrap();
        let edited = receive(&a, &a_id, image_only.cursor());
        b.apply_sync_batch_with_images(in_b, &a_id, &edited, &BTreeSet::from([replacement]))
            .unwrap();
        let card = &b.load_items()[0];
        assert!(card.pinned);
        assert_eq!(
            (card.id, card.uid.as_str(), card.image_uid.as_str()),
            (42, "b-card", "next-pic")
        );
        b.delete_ids(&[42]);
        let deleted = receive(&b, &b_id, from_b.cursor());
        a.apply_sync_batch(in_a, &b_id, &deleted).unwrap();
        for db in [&a, &b] {
            assert_eq!(db.count_items(), 0);
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        }
    }

    #[test]
    fn reopening_merges_only_unambiguous_untouched_picture_imports() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("source.db")).unwrap();
        let a_id = sender(&a);
        let object =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"same")), 4, "image/png").unwrap();
        let insert = |db: &Db, uid: &str, asset: &str| {
            db.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
                VALUES(?1, ?2, 1, ?3, 'image/png', 4, 1, 1, 1)",
                params![asset, object.hex(), object.relative_path()]).unwrap();
            db.connection()
                .execute(
                    "INSERT INTO item(uid, kind, ts, updated_at) VALUES(?1, 3, 1, 1)",
                    [uid],
                )
                .unwrap();
            db.connection()
                .execute(
                    "INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES(?1, ?2, 1)",
                    params![uid, asset],
                )
                .unwrap();
        };
        insert(&a, "remote", "remote-original");
        a.start_sync_journal().unwrap();
        let batch = receive(&a, &a_id, 0);
        for (case, local_count, edited) in [
            ("plain", 1, false),
            ("ambiguous", 2, false),
            ("edited", 1, true),
        ] {
            let path = dir.path().join(format!("{case}.db"));
            let mut b = crate::storage::open_sync_test_db(&path).unwrap();
            let in_b = add_peer(&b, &a_id);
            b.start_sync_journal().unwrap();
            b.apply_sync_batch_with_images(in_b, &a_id, &batch, &BTreeSet::from([object.clone()]))
                .unwrap();
            for n in 0..local_count {
                insert(&b, &format!("local-{n}"), &format!("local-original-{n}"));
            }
            if edited {
                b.connection().execute("INSERT INTO item_note(item_uid, body, updated_at) VALUES('remote', 'keep my note', 1)", []).unwrap();
            }
            assert_eq!(b.count_items(), local_count + 1);
            drop(b);
            let b = crate::storage::open_sync_test_db(&path).unwrap();
            let merged = local_count == 1 && !edited;
            assert_eq!(b.count_items(), local_count + usize::from(!merged));
            assert_eq!(b.sync_pull_cursor(in_b, &a_id).unwrap(), batch.cursor());
            if merged {
                assert_eq!(b.load_items()[0].uid, "local-0");
                let refs: i64 = b
                    .connection()
                    .query_row(
                        "SELECT ref_count FROM asset WHERE uid = 'remote-original'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(refs, 0);
            }
            if edited {
                assert!(b.load_items().iter().any(
                    |card| card.uid == "remote" && card.note.as_deref() == Some("keep my note")
                ));
            }
        }
    }

    #[test]
    fn image_snapshot_and_increment_require_verified_bytes_before_committing() {
        use sha2::{Digest, Sha256};
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        let first =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"first")), 5, "image/png").unwrap();
        a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, bytes, ref_count, created_at, updated_at) VALUES('original', ?1, 1, 'local-only', 5, 1, 1, 1)", [first.hex()]).unwrap();
        a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('picture', 3, 1, 1);
            INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('picture', 'original', 1);").unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let batch = receive(&a, &a_id, 0);
        assert!(matches!(
            b.apply_sync_batch(target, &a_id, &batch),
            Err(Error::MissingDependency)
        ));
        assert_eq!(b.count_items(), 0);
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), 0);
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::expand(&[77; 32]).unwrap();
        let store =
            crate::storage::sync_object::ObjectStore::new(dir.path(), &keys, SyncChunkSize::Mb8);
        let path = dir.path().join(first.relative_path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        store.stage(&b"first"[..], first.bytes, &first.sha).unwrap();
        store.restore(&path, first.bytes, &first.sha).unwrap();
        first.verify(std::fs::File::open(path).unwrap()).unwrap();
        b.apply_sync_batch_with_images(target, &a_id, &batch, &BTreeSet::from([first.clone()]))
            .unwrap();
        let image = |db: &Db| {
            db.connection().query_row("SELECT a.rel_path, a.ref_count FROM item_image i JOIN asset a ON i.image_uid = a.uid WHERE i.item_uid = 'picture'", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).unwrap()
        };
        assert_eq!(image(&b), (first.relative_path(), 1));
        let next =
            ImageObject::new(&format!("{:x}", Sha256::digest(b"second")), 6, "image/png").unwrap();
        a.connection()
            .execute(
                "UPDATE asset SET sha256 = ?1, bytes = 6 WHERE uid = 'original'",
                [next.hex()],
            )
            .unwrap();
        let increment = receive(&a, &a_id, batch.cursor());
        assert!(matches!(
            b.apply_sync_batch(target, &a_id, &increment),
            Err(Error::MissingDependency)
        ));
        assert_eq!(image(&b), (first.relative_path(), 1));
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), batch.cursor());
        assert!(matches!(
            next.verify(&b"first"[..]),
            Err(crate::storage::sync_crypto::Error::Authentication)
        ));
        store.stage(&b"second"[..], next.bytes, &next.sha).unwrap();
        let path = dir.path().join(next.relative_path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        store.restore(&path, next.bytes, &next.sha).unwrap();
        b.apply_sync_batch_with_images(target, &a_id, &increment, &BTreeSet::from([next.clone()]))
            .unwrap();
        assert_eq!(image(&b), (next.relative_path(), 1));
        assert_eq!(
            b.sync_pull_cursor(target, &a_id).unwrap(),
            increment.cursor()
        );
    }

    #[test]
    fn shared_asset_resolution_validates_bytes_and_updates_every_reference() {
        use sha2::{Digest, Sha256};
        let a_dir = tempfile::tempdir().unwrap();
        let b_dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&a_dir.path().join("a.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&b_dir.path().join("b.db")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        let png = |width| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(width, 1)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            let bytes = out.into_inner();
            let object = ImageObject::new(
                &format!("{:x}", Sha256::digest(&bytes)),
                bytes.len() as u64,
                "image/png",
            )
            .unwrap();
            (object, bytes)
        };
        let (base, _) = png(1);
        let (left, left_bytes) = png(2);
        let (right, right_bytes) = png(3);
        let install = |root: &std::path::Path, path: &str, bytes: &[u8]| {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, bytes).unwrap();
        };
        a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
            VALUES('shared', ?1, 1, ?2, 'image/png', ?3, 2, 1, 1)", params![base.hex(), base.relative_path(), base.bytes as i64]).unwrap();
        a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('one', 3, 1, 1), ('two', 3, 2, 2);
            INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('one', 'shared', 1), ('two', 'shared', 2);").unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let initial = receive(&a, &a_id, 0);
        b.apply_sync_batch_with_images(in_b, &a_id, &initial, &BTreeSet::from([base]))
            .unwrap();
        let local_path = format!("data/images/{0}/{1}.png", &left.hex()[..2], left.hex());
        install(a_dir.path(), &local_path, &left_bytes);
        install(b_dir.path(), &right.relative_path(), &right_bytes);
        for (db, object, path, width) in [
            (&a, &left, local_path, 2),
            (&b, &right, right.relative_path(), 3),
        ] {
            db.connection().execute("UPDATE asset SET sha256 = ?1, rel_path = ?2, bytes = ?3, width = ?4 WHERE uid = 'shared'",
                params![object.hex(), path, object.bytes as i64, width]).unwrap();
        }
        let divergent = receive(&b, &b_id, 0);
        a.apply_sync_batch_with_images(in_a, &b_id, &divergent, &BTreeSet::from([right.clone()]))
            .unwrap();
        let pick = a.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.can_resolve && !pick.can_keep_both);
        assert_eq!(pick.remote.as_deref(), Some(right.hex().as_str()));
        assert!(a.blob_in_use(&right.hex()));
        // 对端版本没有业务行，也不能把它的同哈希图片误当成孤儿。
        let loose_path = format!("data/images/{0}/{1}.png", &right.hex()[..2], right.hex());
        install(a_dir.path(), &loose_path, &right_bytes);
        a.sweep_orphans(a_dir.path());
        assert!(a_dir.path().join(loose_path).is_file());
        assert!(
            a.load_items_in(a_dir.path())
                .iter()
                .all(|item| item.sync_conflict)
        );
        install(a_dir.path(), &right.relative_path(), b"damaged");
        assert!(matches!(
            a.resolve_sync_conflict(pick.id, ConflictChoice::Remote),
            Err(Error::MissingDependency)
        ));
        assert_eq!(a.pending_sync_conflicts().unwrap(), 1);
        install(a_dir.path(), &right.relative_path(), &right_bytes);
        a.resolve_sync_conflict(pick.id, ConflictChoice::Remote)
            .unwrap();
        let merged = receive(&a, &a_id, initial.cursor())
            .supported_prefix()
            .unwrap();
        let merged_change = merged.changes().last().unwrap();
        assert_eq!(image_object(merged_change).unwrap(), Some(right.clone()));
        // 对端收到裁决时也重验对象；缺件则连前面的冲突留档一起回滚。
        std::fs::remove_file(b_dir.path().join(right.relative_path())).unwrap();
        let objects = BTreeSet::from([left, right.clone()]);
        assert!(matches!(
            b.apply_sync_batch_with_images(in_b, &a_id, &merged, &objects),
            Err(Error::MissingDependency)
        ));
        assert_eq!(b.sync_pull_cursor(in_b, &a_id).unwrap(), initial.cursor());
        install(b_dir.path(), &right.relative_path(), &right_bytes);
        b.apply_sync_batch_with_images(in_b, &a_id, &merged, &objects)
            .unwrap();
        for (db, dir) in [(&a, &a_dir), (&b, &b_dir)] {
            let items = db.load_items_in(dir.path());
            assert_eq!(items.len(), 2);
            for item in items {
                assert!(!item.sync_conflict);
                assert_eq!(
                    std::fs::read(item.image_path.unwrap()).unwrap(),
                    right_bytes
                );
            }
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(
                db.connection()
                    .query_row(
                        "SELECT ref_count FROM asset WHERE uid = 'shared'",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                2
            );
        }
    }

    #[test]
    fn image_reference_resolution_rejects_bad_bytes_and_converges() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&dir.path().join("b.db")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        let mut objects = BTreeSet::new();
        let insert_image = |db: &Db, i: u32, uid: &str| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(1 + i, 1)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let bytes = bytes.into_inner();
            let sha = format!("{:x}", Sha256::digest(&bytes));
            let object = ImageObject::new(&sha, bytes.len() as u64, "image/png").unwrap();
            let path = dir.path().join(object.relative_path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &bytes).unwrap();
            db.connection().execute(
                "INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
                 VALUES(?1, ?2, 1, ?3, 'image/png', ?4, 0, 1, 1)",
                params![uid, sha, object.relative_path(), bytes.len() as i64],
            ).unwrap();
            object
        };
        objects.insert(insert_image(&a, 0, "base"));
        a.connection()
            .execute_batch(
                "INSERT INTO item(uid, kind, ts, updated_at) VALUES('card', 3, 1, 1);
            INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('card', 'base', 1);
            UPDATE asset SET ref_count = 1 WHERE uid = 'base';",
            )
            .unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let base = receive(&a, &a_id, 0);
        b.apply_sync_batch_with_images(in_b, &a_id, &base, &objects)
            .unwrap();
        for (i, db, uid) in [(1, &a, "left"), (2, &b, "right")] {
            objects.insert(insert_image(db, i, uid));
            db.connection()
                .execute(
                    "UPDATE item_image SET image_uid = ?1 WHERE item_uid = 'card'",
                    [uid],
                )
                .unwrap();
            db.connection()
                .execute("UPDATE asset SET ref_count = (uid = ?1)", [uid])
                .unwrap();
        }
        let edit = receive(&a, &a_id, base.cursor());
        b.apply_sync_batch_with_images(in_b, &a_id, &edit, &objects)
            .unwrap();
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.can_resolve && !pick.can_keep_both);
        let asset_path = |db: &Db, uid: &str| -> std::path::PathBuf {
            let path: String = db
                .connection()
                .query_row("SELECT rel_path FROM asset WHERE uid = ?1", [uid], |r| {
                    r.get(0)
                })
                .unwrap();
            dir.path().join(path)
        };
        let left = asset_path(&a, "left");
        let bytes = std::fs::read(&left).unwrap();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        std::fs::write(&left, bad).unwrap();
        assert!(matches!(
            b.resolve_sync_conflict(pick.id, ConflictChoice::Remote),
            Err(Error::MissingDependency)
        ));
        assert_eq!(
            b.load_items_in(dir.path())[0].image_path.as_ref(),
            Some(&asset_path(&b, "right"))
        );
        assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
        std::fs::write(&left, bytes).unwrap();
        b.resolve_sync_conflict(pick.id, ConflictChoice::Remote)
            .unwrap();
        let result = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch_with_images(in_a, &b_id, &result, &objects)
            .unwrap();
        for db in [&a, &b] {
            assert_eq!(
                db.load_items_in(dir.path())[0].image_path.as_ref(),
                Some(&left)
            );
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            let refs = |uid| {
                db.connection()
                    .query_row("SELECT ref_count FROM asset WHERE uid = ?1", [uid], |r| {
                        r.get::<_, i64>(0)
                    })
                    .unwrap()
            };
            assert_eq!((refs("base"), refs("left"), refs("right")), (0, 1, 0));
        }
    }

    #[test]
    fn image_card_deletion_keeps_original_and_thumbnail_until_card_is_resolved() {
        for (choice, replace_thumbnail) in [
            (ConflictChoice::Local, false),
            (ConflictChoice::Remote, false),
            (ConflictChoice::Local, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut a = crate::storage::open_sync_test_db(&dir.path().join("a.db")).unwrap();
            let mut b = crate::storage::open_sync_test_db(&dir.path().join("b.db")).unwrap();
            let (a_id, b_id) = (sender(&a), sender(&b));
            let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
            let mut objects = BTreeSet::new();
            for (kind, uid) in [(1, "original"), (2, "thumb")] {
                use sha2::{Digest, Sha256};
                let mut png = std::io::Cursor::new(Vec::new());
                image::DynamicImage::new_rgb8(kind, 1)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                let png = png.into_inner();
                let sha = format!("{:x}", Sha256::digest(&png));
                let object = ImageObject::new(&sha, png.len() as u64, "image/png").unwrap();
                let path = dir.path().join(object.relative_path());
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, &png).unwrap();
                a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at) VALUES(?1, ?2, ?3, ?4, 'image/png', ?5, 1, 1, 1)", params![uid, sha, kind, object.relative_path(), png.len() as i64]).unwrap();
                objects.insert(object);
            }
            a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('card', 3, 1, 1);
                INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at) VALUES('card', 'original', 'thumb', 1);").unwrap();
            a.start_sync_journal().unwrap();
            b.start_sync_journal().unwrap();
            let base = receive(&a, &a_id, 0);
            b.apply_sync_batch_with_images(in_b, &a_id, &base, &objects)
                .unwrap();
            a.delete_ids(&[a.load_items_in(dir.path())[0].id]);
            b.connection()
                .execute("UPDATE item SET pinned = 1 WHERE uid = 'card'", [])
                .unwrap();
            if replace_thumbnail {
                b.connection()
                    .execute_batch(
                        "UPDATE item_image SET thumb_uid = NULL WHERE item_uid = 'card';
                    UPDATE asset SET ref_count = 0 WHERE uid = 'thumb';",
                    )
                    .unwrap();
            }
            let deletion = receive(&a, &a_id, base.cursor());
            // 即使先到的图片墓碑与删卡同批，也不能让待裁决卡失去图片。
            b.apply_sync_batch(in_b, &a_id, &deletion).unwrap();
            let expected_thumb = if replace_thumbnail { "" } else { "thumb" };
            let card = &b.load_items_in(dir.path())[0];
            assert_eq!(
                (&*card.image_uid, &*card.thumb_uid),
                ("original", expected_thumb)
            );
            if replace_thumbnail {
                let refs = b.next_sync_conflict(0).unwrap().unwrap();
                assert_eq!(refs.entity, "image");
                assert!(refs.can_resolve && refs.remote_deleted);
                let card_conflict = b.next_sync_conflict(refs.id).unwrap().unwrap();
                assert!(!card_conflict.can_resolve);
                assert!(matches!(
                    b.resolve_sync_conflict(refs.id, ConflictChoice::Remote),
                    Err(Error::Unsupported)
                ));
                b.resolve_sync_conflict(refs.id, ConflictChoice::Local)
                    .unwrap();
            }
            let pick = b.next_sync_conflict(0).unwrap().unwrap();
            assert!(pick.picture_card && pick.remote_deleted && pick.can_resolve);
            let keep = matches!(choice, ConflictChoice::Local);
            if keep && !replace_thumbnail {
                let thumb = card.thumb_path.as_ref().unwrap();
                let bytes = std::fs::read(thumb).unwrap();
                std::fs::write(thumb, b"invalid image").unwrap();
                assert!(matches!(
                    b.resolve_sync_conflict(pick.id, choice),
                    Err(Error::MissingDependency)
                ));
                assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
                std::fs::write(thumb, bytes).unwrap();
            }
            b.resolve_sync_conflict(pick.id, choice).unwrap();
            let result = receive(&b, &b_id, 0).supported_prefix().unwrap();
            a.apply_sync_batch(in_a, &b_id, &result).unwrap();
            for db in [&a, &b] {
                let cards = db.load_items_in(dir.path());
                assert_eq!(cards.len(), usize::from(keep));
                if keep {
                    assert!(cards[0].pinned);
                    assert!(cards[0].image_path.as_ref().unwrap().is_file());
                    assert_eq!(
                        cards[0]
                            .thumb_path
                            .as_ref()
                            .is_some_and(|path| path.is_file()),
                        !replace_thumbnail
                    );
                }
                assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
                assert_eq!(
                    db.connection()
                        .query_row("SELECT sum(ref_count) FROM asset", [], |r| r
                            .get::<_, i64>(0))
                        .unwrap(),
                    if keep {
                        2 - i64::from(replace_thumbnail)
                    } else {
                        0
                    }
                );
            }
        }
    }

    #[test]
    fn legacy_file_changes_are_skipped_without_rewriting_either_cursor() {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection().execute_batch("INSERT INTO item(uid, kind, text, ts, updated_at)
              VALUES('files', 4, 'C:/private', 1, 1), ('old-card', 0, 'old', 1, 1);
            UPDATE sync_change SET uid = 'files', payload = json_set(payload, '$.kind', 4, '$.text', '')
              WHERE uid = 'old-card';
            INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'public', 2, 2);").unwrap();
        let legacy = receive(&a, &a_id, 0);
        let outgoing = Batch::read_outgoing(&a, 0, SyncChunkSize::Mb8)
            .unwrap()
            .unwrap();
        assert_eq!(outgoing.changes().len(), 1);
        assert_eq!(outgoing.cursor(), legacy.cursor());
        assert!(a.matches_sync_history(legacy.changes()).unwrap());
        let keys = Keys::expand(&[81; 32]).unwrap();
        let size = SyncChunkSize::Mb8;
        let legacy_wire = legacy.seal(&keys, &a_id, size).unwrap();
        let outgoing_wire = outgoing.seal(&keys, &a_id, size).unwrap();
        let confirmed = crate::storage::sync_dav::publish_log_checked(
            &keys,
            &a_id,
            &outgoing,
            &outgoing_wire,
            |previous| {
                a.matches_sync_history(previous.changes())
                    .map_err(crate::storage::sync_dav::LogError::Database)
            },
            |method, _| match method {
                crate::storage::sync_dav::Method::CreateFile => {
                    Err(crate::storage::sync_dav::Error::Http(412))
                }
                crate::storage::sync_dav::Method::Get => Ok(legacy_wire.clone()),
                _ => unreachable!(),
            },
        )
        .unwrap();
        assert_eq!(confirmed, legacy.cursor());
        assert_eq!(
            b.apply_sync_batch(target, &a_id, &legacy).unwrap().changed,
            1
        );
        assert_eq!(text(&b), "public");
        let next_seq = legacy.cursor() + 1;
        a.connection().execute("INSERT INTO sync_change(change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
            VALUES(?1, ?2, ?3, 'note', 'files', 'put', 1, 3, json_object('body', 'private'))",
            params![format!("{a_id}:{next_seq}"), a_id, next_seq]).unwrap();
        let later = receive(&a, &a_id, legacy.cursor());
        assert!(
            Batch::read_outgoing(&a, legacy.cursor(), SyncChunkSize::Mb8)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            b.apply_sync_batch(target, &a_id, &later).unwrap(),
            Applied::default()
        );
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), later.cursor());
    }

    #[test]
    fn failed_batch_rolls_back_writes_and_cursor_and_keeps_journaling() {
        let mut a = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let a_id = sender(&a);
        let target = add_peer(&b, &a_id);
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection().execute_batch("INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'first', 1, 1);
            INSERT INTO item(uid, kind, ts, updated_at) VALUES('unsupported', 0, 1, 1);
            UPDATE sync_change SET entity = 'unknown' WHERE uid = 'unsupported';").unwrap();
        let batch = receive(&a, &a_id, 0);
        assert!(matches!(
            b.apply_sync_batch(target, &a_id, &batch),
            Err(Error::Unsupported)
        ));
        assert_eq!(b.count_items(), 0);
        assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), 0);
        let size = SyncChunkSize::Mb20;
        let prefix = Batch::read(&a, 0, size)
            .unwrap()
            .unwrap()
            .supported_prefix()
            .unwrap();
        assert_eq!(prefix.changes().len(), 1);
        let blocked = Batch::read(&a, prefix.cursor(), size).unwrap().unwrap();
        assert!(matches!(
            blocked.supported_prefix(),
            Err(Error::Unsupported)
        ));
        assert!(b.next_sync_change(0, 4096).unwrap().is_none());
        b.connection().execute("INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'local', 1, 1)", []).unwrap();
        assert!(b.next_sync_change(0, 4096).unwrap().is_some());
    }
}
