//! 激活后通过业务触发器写字段，旧版本冲突单独保留。
pub(crate) fn pull_cursor(
    conn: &rusqlite::Connection,
    target: i64,
    sender: &str,
) -> Result<i64, Error> {
    if records::has_legacy(conn)? {
        return receive::pull_cursor(conn, target, sender);
    }
    // 回收后从根下已认证的旧水位与增量断点接续。
    Ok(conn.query_row("SELECT max(coalesce(CAST(m.value AS INTEGER),0),coalesce(h.value,0))
        FROM sync_device d JOIN sync_device root ON root.device_uid=d.path AND root.kind='webdav'
        LEFT JOIN meta m ON m.key='sync_v2_import:'||d.device_uid
        LEFT JOIN meta a ON a.key='sync_v2_dav_archive:'||d.path
        LEFT JOIN json_each(a.value) h ON h.key=?2
        WHERE d.id=?1 AND d.kind='webdav' AND d.device_uid=d.path||':'||?2 AND d.addr=?2
        AND d.enabled=1 AND d.direction='pull' AND root.enabled=1 AND root.direction IN ('both','pull')",
        params![target,sender],|r|r.get(0))?)
}
use super::*;

pub(crate) fn accept(db: &Db, target: i64, sender: &str, batch: &Batch) -> Result<(), Error> {
    let tx = db.connection().unchecked_transaction()?;
    let legacy = records::has_legacy(&tx)?;
    if (!legacy && !log::active(&tx)?)
        || batch.sender() != Some(sender)
        || pull_cursor(&tx, target, sender)? != batch.after()
    {
        return Err(Error::Stale);
    }
    let local = records::local_sync_stream(&tx)?;
    let now = now_ms();
    use clip_store::db::sync_v2::log;
    let active = log::active(&tx)?;
    let marker = if active {
        None
    } else {
        Some(log::begin_apply(&tx)?)
    };
    for change in batch.changes() {
        if legacy {
            if receive::existing_change(&tx, change, &local)? {
                continue;
            }
        } else {
            receive::validate_identity(change)?;
            if change.origin_device == local {
                return Err(Error::Diverged);
            }
        }
        let (payload, resolution) = decode(change)?;
        let raw = serde_json::to_string(change).map_err(|_| Error::Invalid)?;
        let pending = format!("sync_v2_review_pending:{}", change.change_id);
        let saved = format!("sync_v2_review_saved:{}", change.change_id);
        if let Some(previous) = tx
            .query_row(
                "SELECT value FROM meta WHERE key IN (?1,?2)",
                [&pending, &saved],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            let mut old: Change = serde_json::from_str(&previous).map_err(|_| Error::Invalid)?;
            old.seq = change.seq;
            if &old != change {
                return Err(Error::Diverged);
            }
            continue;
        }
        let simple = matches!(&payload,Payload::Item(item) if (0..=2).contains(&item.kind) && item.category_uid.is_none() && item.source.is_none() && item.files.is_none() && item.pinned==0);
        if !simple
            || resolution.is_some()
            || change.parent_change_id.is_some()
            || change.op != "put"
            || records::has_item_history(&tx, &change.uid)?
            || card_uid(&tx, "item", &change.uid)? != change.uid
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_entity_head WHERE entity='item' AND uid=?1)",
                [&change.uid],
                |r| r.get::<_, bool>(0),
            )?
        {
            // 绑定经认证的来源，处理时按当前目录和接收范围重新校验。
            tx.execute("INSERT INTO meta(key,value,updated_at)
                SELECT 'sync_v2_review_source:'||?1,json_array(path,addr),?2 FROM sync_device WHERE id=?3",
                params![change.change_id,now,target])?;
            tx.execute(
                "INSERT INTO meta(key,value,updated_at) VALUES(?1,?2,?3)",
                params![pending, raw, now],
            )?;
            continue;
        }
        if !payload.write(&tx, db.root(), &change.uid, now, &BTreeSet::new(), None)? {
            return Err(Error::Stale);
        }
        if active {
            if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_entity_head WHERE entity='item' AND uid=?1)",
                [&change.uid],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Stale);
            }
            tx.execute(
                "INSERT INTO meta(key,value,updated_at) VALUES(?1,?2,?3)",
                params![saved, raw, now],
            )?;
        } else {
            insert_change(&tx, change)?;
        }
    }
    if let Some(m) = marker {
        log::end_apply(&tx, m)?;
    }
    let last = batch.changes().last().ok_or(Error::Invalid)?;
    if !legacy {
        tx.execute(
            "INSERT OR REPLACE INTO meta(key,value,updated_at)
          SELECT 'sync_v2_import:'||device_uid,?2,?3 FROM sync_device WHERE id=?1",
            params![target, last.seq, now],
        )?;
    } else {
        tx.execute(
            "INSERT INTO sync_cursor(device_row,pull_seq,remote_head,remote_change_id,updated_at)
        VALUES(?1,?2,?3,?4,?5) ON CONFLICT(device_row) DO UPDATE SET
        pull_seq=excluded.pull_seq,remote_head=excluded.remote_head,
        remote_change_id=excluded.remote_change_id,updated_at=excluded.updated_at",
            params![target, last.seq, sender, last.change_id, now],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 仅在当前目录激活后采纳，写入及归档必须同时成功。
pub fn adopt_archive(key: &str) -> bool {
    let Some(root) = crate::sync_worker::dav_root_id(&clip_store::paths::data_dir()) else {
        return false;
    };
    let ok = matches!(
        clip_store::db::with(|db| adopt(db, &root, key)),
        Some(Ok(()))
    );
    if ok {
        clip_store::hooks::reload_from_disk();
    }
    ok
}

pub(super) fn adopt(db: &Db, root: &str, key: &str) -> Result<(), Error> {
    use clip_store::db::{
        device_scope::{Groups, cloud_receive},
        sync_v2::log,
    };
    let tx = db.connection().unchecked_transaction()?;
    if !log::active(&tx)?
        || records::dav_sync_state(&tx, root)?.3 == "push"
        || records::read_dav_bundle_state(&tx, &format!("sync_dav_field_level:{root}"))?.as_deref()
            != Some("field")
    {
        return Err(Error::Stale);
    }
    let (raw,peer):(String,String)=tx.query_row("SELECT p.value,s.value->>1 FROM meta p JOIN meta s
        ON s.key='sync_v2_review_source:'||(p.value->>'$.change_id')
        WHERE p.key=?1 AND s.value->>0=?2 AND p.key='sync_v2_review_pending:'||(p.value->>'$.change_id')",
        params![key,root],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let change: Change = serde_json::from_str(&raw)?;
    receive::validate_identity(&change)?;
    let (payload, _) = decode(&change)?;
    let groups = cloud_receive(&tx, &peer, Groups::ALL)?.intersection(cloud_receive(
        &tx,
        &change.origin_device,
        Groups::ALL,
    )?);
    let uid = &change.uid;
    if card_uid(&tx, &change.entity, uid)? != *uid {
        return Err(Error::Invalid);
    }
    let now = now_ms();
    match &payload {
        Payload::Asset(asset) if groups.attachments => {
            let obj = asset.object()?;
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM asset WHERE uid=?1 AND sha256<>?2)",
                params![uid, asset.sha256],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Diverged);
            }
            asset.write(&tx, uid, &obj.relative_path(), now)?;
            crate::sync_dav::field::missing::remember(&tx, root, [&obj])?;
        }
        Payload::Item(i)
            if (0..=3).contains(&i.kind)
                && (i.kind != 3 || groups.attachments)
                && i.files.is_none()
                && (i.category_uid.is_none() || groups.notes_categories)
                && (i.pinned == 0 || groups.pins_favorites)
                && i.source.as_ref().is_none_or(|src| {
                    groups.source && (src.icon.is_none() || groups.source_icons)
                }) =>
        {
            // 旧整行中的空值也可能清空当前范围外的收藏或分类。
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM item WHERE uid=?1 AND
                ((NOT ?2 AND pinned<>0) OR (NOT ?3 AND category_id IS NOT NULL)))",
                params![uid, groups.pins_favorites, groups.notes_categories],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Unsupported);
            }
            if !payload.write(&tx, db.root(), uid, now, &BTreeSet::new(), None)? {
                return Err(Error::MissingDependency);
            }
        }
        Payload::Image(_) if groups.attachments => {
            if !payload.write(&tx, db.root(), uid, now, &BTreeSet::new(), None)? {
                return Err(Error::MissingDependency);
            }
        }
        Payload::Note(_) | Payload::Category(_) if groups.notes_categories => {
            if !payload.write(&tx, db.root(), uid, now, &BTreeSet::new(), None)? {
                return Err(Error::MissingDependency);
            }
        }
        _ => return Err(Error::Unsupported),
    }
    if !records::preserve_archive(&tx, key)? {
        return Err(Error::Stale);
    }
    tx.commit()?;
    Ok(())
}
