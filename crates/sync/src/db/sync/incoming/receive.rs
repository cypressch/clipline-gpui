use super::*;

impl IncomingDbExt for Db {
    /// 每个对端日志流有独立的设备行；WebDAV 根目录配置行不充当远端日志流。
    #[cfg(test)]
    fn sync_pull_cursor(&self, target: i64, sender: &str) -> Result<i64, Error> {
        pull_cursor(self.connection(), target, sender)
    }

    #[cfg(test)]
    fn apply_sync_batch(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
    ) -> Result<Applied, Error> {
        self.apply_sync_batch_with_images(target, sender, batch, &BTreeSet::new())
    }

    #[cfg(test)]
    fn apply_sync_batch_with_images(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
        images: &BTreeSet<ImageObject>,
    ) -> Result<Applied, Error> {
        apply_lan_batch(self, target, sender, batch, images, &Default::default())
    }

    /// 确认时重检本机版本；裁决、日志和冲突状态一次提交。
    fn cards_to_send(&self, ids: &[u64]) -> Result<Vec<SentCard>, Error> {
        if ids.is_empty() || ids.len() > CARD_SEND_LIMIT {
            return Err(Error::Invalid);
        }
        let conn = self.connection();
        let mut remaining = CARD_SEND_BYTES;
        ids.iter()
            .map(|id| {
                let card = records::text_card_for_send(conn, *id as i64, remaining as i64)?;
                remaining -= card.text.len();
                Ok(SentCard {
                    uid: card.uid,
                    kind: card.kind,
                    text: card.text,
                    content_hash: card.content_hash,
                    rev: card.rev,
                    source: card.source,
                    paste_count: card.paste_count,
                })
            })
            .collect()
    }

    fn receive_sent_cards(
        &mut self,
        peer: &str,
        cards: Vec<SentCard>,
    ) -> Result<ReceivedCards, Error> {
        dedup::receive_sent_cards(self, peer, cards)
    }
}

#[cfg(test)]
pub(crate) fn apply_lan_batch(
    db: &Db,
    target: i64,
    sender: &str,
    batch: &Batch,
    images: &BTreeSet<ImageObject>,
    skipped: &super::super::device_scope::Skips,
) -> Result<Applied, Error> {
    if !valid_device(sender) || batch.sender() != Some(sender) {
        return Err(Error::Invalid);
    }
    let tx = db.connection().unchecked_transaction()?;
    if pull_cursor(&tx, target, sender)? != batch.after() {
        return Err(Error::Stale);
    }
    // 必须先固定本机存量，不能把未入日志的本机版误当作不存在。
    let active: bool = records::journal_active(&tx)?;
    if !active {
        return Err(Error::Stale);
    }
    let last = batch.changes().last().ok_or(Error::Invalid)?;
    let local_device: String = records::local_sync_stream(&tx)?;
    let now = now_ms();
    tx.execute("INSERT INTO temp.sync_applying VALUES (1)", [])?;
    let mut applied = Applied::default();
    for (index, change) in batch.changes().iter().enumerate() {
        if skip_file_change(&tx, change)? {
            continue;
        }
        if let Some(reason) = skipped.get(&index) {
            if !existing_change(&tx, change, &local_device)? {
                super::super::device_scope::save_skip(
                    &tx, target, "receive", last.seq, change, reason,
                )?;
            }
            continue;
        }
        apply(
            &tx,
            db.root(),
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

pub(crate) fn pull_cursor(conn: &rusqlite::Connection, target: i64, sender: &str) -> Result<i64, Error> {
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

pub(super) fn valid_change_id(value: &str) -> bool {
    value.split_once(':').is_some_and(|(device, seq)| {
        valid_device(device)
            && seq
                .parse::<i64>()
                .is_ok_and(|n| n > 0 && n.to_string() == seq)
    })
}

pub(super) fn insert_change(tx: &Transaction<'_>, change: &Change) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO sync_change(change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![change.change_id, change.origin_device, change.origin_seq, change.parent_change_id,
            change.entity, change.uid, change.op, change.rev, change.at, change.payload],
    )?;
    Ok(())
}

pub(super) fn validate_identity(change: &Change) -> Result<(), Error> {
    let Change {
        change_id,
        origin_device,
        origin_seq,
        parent_change_id,
        uid,
        rev,
        at,
        ..
    } = change;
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
    Ok(())
}

pub(crate) fn existing_change(
    conn: &rusqlite::Connection,
    change: &Change,
    local_device: &str,
) -> Result<bool, Error> {
    validate_identity(change)?;
    known_change(conn, change, local_device)
}

fn known_change(
    conn: &rusqlite::Connection,
    change: &Change,
    local_device: &str,
) -> Result<bool, Error> {
    let Change {
        change_id,
        origin_device,
        parent_change_id,
        entity,
        uid,
        op,
        rev,
        at,
        payload,
        ..
    } = change;
    let same = conn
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
        return if same { Ok(true) } else { Err(Error::Diverged) };
    }
    // 只能回收已经见过的本机事件，不能由对端认领本机下一条序号。
    if origin_device == local_device {
        return Err(Error::Diverged);
    }
    // 冲突版本没成为活跃版本，也不转发；重复收到时不再生成冲突纸签。
    if let Some(saved) = conn
        .query_row(
            "SELECT remote_json FROM sync_conflict WHERE
             CASE WHEN json_valid(remote_json) THEN json_extract(remote_json, '$.change_id') END = ?1 LIMIT 1",
            [change_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        let mut saved: Change = serde_json::from_str(&saved)?;
        saved.seq = change.seq; // 发送方本地的水位可以不同。
        return if &saved == change {
            Ok(true)
        } else {
            Err(Error::Diverged)
        };
    }
    Ok(false)
}

pub(super) fn apply(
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
        parent_change_id,
        entity,
        uid,
        op,
        rev,
        payload,
        ..
    } = remote;
    validate_identity(remote)?;
    let (incoming, resolution) = decode(remote)?;
    if known_change(tx, remote, local_device)? {
        return Ok(());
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
        let filled = records::fill_source(tx, &local_uid, source)?;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub(super) kind: i64,
    pub(super) text: String,
    pub(super) ts: i64,
    pub(super) pinned: i64,
    pub(super) category_uid: Option<String>,
    pub(super) paste_count: i64,
    #[serde(default)]
    pub(super) files: Option<Vec<FileObject>>,
    #[serde(default)]
    pub(super) source: Option<Source>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    pub(super) name: String,
    pub(super) icon: Option<String>,
}

impl Item {
    pub(super) fn source_id(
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
pub(super) struct Category {
    name: String,
    color: i64,
    sort_order: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Note {
    pub(super) body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Top {
    topped_at: i64,
}

pub(crate) fn validate_payload(change: &Change) -> Result<(), Error> {
    decode(change).map(drop)
}

pub(crate) fn file_objects(change: &Change) -> Result<Vec<FileObject>, Error> {
    if change.entity != "item" || change.op != "put" {
        return Ok(Vec::new());
    }
    match decode(change)?.0 {
        Payload::Item(item) => Ok(item.files.unwrap_or_default()),
        _ => unreachable!(),
    }
}

pub(super) enum Payload {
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
    pub(super) fn can_resolve(&self) -> bool {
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

    pub(super) fn parse(entity: &str, op: &str, raw: &str) -> Result<Self, Error> {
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
                                    > crate::sync_crypto::object_limit(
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

    pub(super) fn write(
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
            Self::Paste(count) => records::raise_paste_count(tx, uid, count)?,
            Self::Delete("asset", _) => {
                // 正在引用的本机资源不能被远端删除事件弄丢。
                records::tombstone_unused_picture_asset(tx, uid, now)?
            }
            Self::Delete("item_image", _) => {
                // 实际删图由删卡事件完成，防止两条日志分批或删卡留档时产生空卡。
                if records::has_live_picture_card(tx, uid)? || records::is_local_trash(tx, uid)? {
                    return Ok(false);
                }
                update_image_refs(tx, uid, None, now)?;
                records::remove_picture_link(tx, uid)?
            }
            Self::Asset(asset) => {
                let object = asset.object()?;
                if !images.contains(&object) {
                    return Err(Error::MissingDependency);
                }
                return asset.write(tx, uid, &object.relative_path(), now);
            }
            Self::Image(image) => {
                let kind: Option<i64> = records::live_item_kind(tx, uid)?;
                if kind != Some(3) {
                    return Err(Error::MissingDependency);
                }
                update_image_refs(tx, uid, Some(&image), now)?;
                records::put_picture_link(
                    tx,
                    uid,
                    &image.image_uid,
                    image.thumb_uid.as_deref(),
                    now,
                )?
            }
            Self::Delete("item", _) => records::tombstone_item(tx, uid, now)?,
            Self::Delete("category", _) => {
                records::tombstone_related(tx, records::RelatedRecord::Category, uid, now)?
            }
            Self::Delete("item_note", _) => {
                records::tombstone_related(tx, records::RelatedRecord::Note, uid, now)?
            }
            Self::Delete("item_top", _) => {
                records::tombstone_related(tx, records::RelatedRecord::Top, uid, now)?
            }
            Self::Delete(..) => unreachable!(),
            Self::Item(item) => {
                let previous: Option<i64> = records::item_kind(tx, uid)?;
                if previous.is_some_and(|kind| kind != item.kind && (kind >= 3 || item.kind >= 3)) {
                    return Err(Error::Invalid);
                }
                // 正文版本未修改侧字段时，保留本机的归类和收藏。
                let (category_changed, favorite_changed): (bool, bool) = if parent.is_none() {
                    (true, true)
                } else { tx.query_row(
                    "SELECT value IS NULL OR json_type(value) <> 'object' OR (value ->> '$.category_uid') IS NOT ?1,
                            (value ->> '$.pinned') IS NOT ?2
                     FROM (SELECT (SELECT COALESCE(payload ->> '$.value', payload)
                                  FROM sync_change WHERE change_id = ?3) AS value)",
                    params![item.category_uid, item.pinned, parent], |r| Ok((r.get(0)?, r.get(1)?)))? };
                let category_id = if category_changed && let Some(category) = &item.category_uid {
                    records::category_id(tx, category)?.ok_or(Error::MissingDependency)?
                } else {
                    None
                };
                if item.kind == 4 {
                    return Err(Error::Unsupported);
                }
                let source = item.source_id(tx, root)?;
                records::put_item(
                    tx,
                    uid,
                    records::ReceivedItem {
                        kind: item.kind,
                        text: &item.text,
                        ts: item.ts,
                        pinned: item.pinned,
                        paste_count: item.paste_count,
                        category_id,
                        category_changed,
                        favorite_changed,
                        source_app_id: source,
                    },
                    now,
                )?
            }
            Self::Category(category) => records::put_category(
                tx,
                uid,
                &category.name,
                category.color,
                category.sort_order,
                now,
            )?,
            Self::Note(note) => {
                require_item(tx, uid)?;
                records::put_note(tx, uid, &note.body, now)?
            }
            Self::Top(top) => {
                require_item(tx, uid)?;
                records::put_top(tx, uid, top.topped_at, now)?
            }
        };
        Ok(changed != 0)
    }
}

pub(super) fn require_item(tx: &Transaction<'_>, uid: &str) -> Result<(), Error> {
    let exists: bool = records::has_live_item(tx, uid)?;
    if !exists {
        return Err(Error::MissingDependency);
    }
    Ok(())
}
