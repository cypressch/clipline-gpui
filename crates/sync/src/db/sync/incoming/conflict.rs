use super::*;

/// 应用界面用同一写连接提交冲突裁决。
pub trait ConflictDbExt {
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
                && records::is_attachment_card(&tx, &remote.uid)?);
        let publish_pins: bool = records::pins_scope_enabled(&tx)?;
        if (attachment_conflict && !publish_attachments)
            || (remote.entity == "top" && !publish_pins)
            || (remote.entity == "note" && !records::notes_scope_enabled(&tx)?)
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
        let seq: i64 = tx.query_row(
            "SELECT MAX(COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0),
                        COALESCE((SELECT MAX(seq) FROM sync_change), 0)) + 1",
            [],
            |r| r.get(0),
        )?;
        let device = records::local_sync_stream(&tx)?;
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

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Resolution {
    pub(super) other_parent: String,
    pub(super) value: String,
    // 图片卡裁决同时固定图片引用分支，不能覆盖独立更新过的引用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) image_head: Option<String>,
}

// 沿用日志表与原协议载荷；不识别裁决的旧预览端会拒收该载荷，不会静默覆盖。
pub(super) fn decode(change: &Change) -> Result<(Payload, Option<Resolution>), Error> {
    let parse = |raw: &str| {
        if change.entity == "setting" {
            if change.op != "put" || crate::sync_settings::parse(&change.uid, raw).is_none() {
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

pub(super) fn close_pair(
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
pub enum ConflictChoice {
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

pub(super) fn matching_card_resolution(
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

pub(super) fn reconcile_card_resolution(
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
pub(in crate::db::sync) fn recover_card_resolutions(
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

const DIRECT_ORIGIN: &str = "direct-card";

pub(super) fn direct_conflict(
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

pub(super) fn has_child_conflict(conn: &rusqlite::Connection, uid: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_conflict WHERE uid = ?1 AND resolved_at IS NULL
         AND entity IN ('note', 'top', 'image', 'files'))",
        [uid],
        |r| r.get(0),
    )
}

pub(super) fn write_resolved_payload(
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
        let local_path: Option<String> =
            records::asset_path_for_hash(tx, &change.uid, &asset.sha256)?;
        let canonical = object.relative_path();
        let path = [local_path.as_deref(), Some(&canonical)]
            .into_iter()
            .flatten()
            .find(|path| verify_image_file(&object, &root.join(path)).is_ok())
            .ok_or(Error::MissingDependency)?;
        return asset.write(tx, &change.uid, path, now);
    }
    let uid = card_uid(tx, &change.entity, &change.uid)?;
    if matches!(&payload, Payload::Image(_)) && !records::has_live_item(tx, &uid)? {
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
