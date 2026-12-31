//! 显式 WebDAV 选卡使用新事件，重试复用同一任务水位。
use super::receive::{enum_name, to_json};
use super::{Change, Core, Entity, Field, Groups, Header, ItemState, Op, VERSION};
use clip_store::db::{
    now_ms, sync_records,
    sync_v2::{log, manual},
};
use rusqlite::{Connection, Error, Result, Transaction, TransactionBehavior};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn prepare(
    conn: &Connection,
    task_id: &str,
    ids: &[i64],
    groups: Groups,
) -> Result<i64> {
    if task_id.is_empty() || task_id.len() > 256 || ids.is_empty() {
        return Err(Error::InvalidQuery);
    }
    let ids: BTreeSet<_> = ids.iter().copied().collect();
    let selection = to_json(&ids)?;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    log::check_active(&tx)?;
    if let Some(through) = manual::task(&tx, task_id, &selection)? {
        return Ok(through);
    }
    let device = sync_records::local_sync_stream(&tx)?;
    let at = now_ms();
    let after = log::latest_seq(&tx)?;
    let mut assets = BTreeSet::new();
    for id in ids {
        for row in manual::snapshots(&tx, id)? {
            if row.entity != "asset" || assets.insert(row.uid.clone()) {
                append(&tx, row, &device, at, groups)?;
            }
        }
    }
    let through = manual::save_task(&tx, task_id, &selection, after)?;
    tx.commit()?;
    Ok(through)
}

fn append(
    tx: &Transaction<'_>,
    row: manual::Snapshot,
    device: &str,
    at: i64,
    groups: Groups,
) -> Result<()> {
    let payload: Value = serde_json::from_str(&row.payload).map_err(|_| Error::InvalidQuery)?;
    let (entity, fields) = match row.entity.as_str() {
        "item" => (Entity::Item, item_fields(&payload, groups)?),
        "image" => (Entity::Image, BTreeMap::from([(Field::Image, payload)])),
        "asset" => (Entity::Asset, BTreeMap::from([(Field::Asset, payload)])),
        _ => return Err(Error::InvalidQuery),
    };
    let seq = manual::next_seq(tx, device)?;
    let change = Change {
        head: Header {
            code_digest: None,
            v: VERSION,
            id: format!("v2:{device}:{seq}"),
            origin_device: device.into(),
            origin_seq: seq,
            parent: manual::current(tx, &row.entity, &row.uid)?,
            other_parent: None,
            image_head: None,
            entity,
            uid: row.uid,
            op: Op::Put,
            rev: row.rev,
            at,
            fields_present: fields.keys().copied().collect(),
        },
        fields,
    };
    change.validate().map_err(|_| Error::InvalidQuery)?;
    let h = &change.head;
    if !matches!(
        log::head(
            tx,
            &log::Record {
                id: &h.id,
                header: &to_json(h)?,
                entity: &row.entity,
                uid: &h.uid,
                parent: h.parent.as_deref(),
                other_parent: None,
                image_head: None,
            },
            true
        )?,
        log::Head::Apply
    ) {
        return Err(Error::InvalidQuery);
    }
    for (field, value) in change.fields {
        log::add_field(tx, &h.id, &enum_name(&field)?, &to_json(&value)?)?;
    }
    Ok(())
}

pub(super) fn item_fields(payload: &Value, groups: Groups) -> Result<BTreeMap<Field, Value>> {
    let core: Core = serde_json::from_value(serde_json::json!({
        "kind": payload["kind"], "text": payload["text"],
        "ts": payload["ts"], "paste_count": payload["paste_count"],
    }))
    .map_err(|_| Error::InvalidQuery)?;
    let source = payload["source"]["name"].as_str().map(str::to_owned);
    let source_icon = payload["source"]["icon"].as_str().map(str::to_owned);
    let item = ItemState {
        core,
        category_uid: payload["category_uid"].as_str().map(str::to_owned),
        pinned: payload["pinned"] == 1,
        source,
        source_icon,
    };
    let mut fields = item.changed_fields(None);
    // 显式例外只放行所选卡片的附件，其他字段继续受全局限制。
    fields.retain(|field, _| {
        field.allowed(
            Groups {
                attachments: true,
                ..groups
            },
            false,
        )
    });
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_v2::{Dependency, Skip};
    use std::path::Path;

    fn read(conn: &Connection, after: i64) -> Vec<Change> {
        let mut changes = Vec::new();
        let mut cursor = after;
        while let Some((seq, header)) = log::next(conn, cursor).unwrap() {
            let head: Header = serde_json::from_str(&header).unwrap();
            let fields = log::fields(conn, &head.id)
                .unwrap()
                .into_iter()
                .map(|(family, value)| {
                    let field = serde_json::from_value(serde_json::Value::String(family)).unwrap();
                    (field, serde_json::from_str(&value).unwrap())
                })
                .collect();
            changes.push(Change { head, fields });
            cursor = seq;
        }
        changes
    }

    #[test]
    fn webdav_v2_manual_selection_is_atomic_and_reuses_the_task_on_retry() {
        let db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
                VALUES('original',printf('%064x',1),1,'images/a.png','image/png',5,1,1),
                      ('thumb',printf('%064x',2),2,'images/b.png','image/png',4,1,1);
             INSERT INTO item(id,uid,kind,text,pinned,ts,updated_at) VALUES
                (1,'photo',3,'a.png',1,1,1),(2,'text',0,'hello',1,1,1),
                (3,'other',3,'b.png',1,1,1);
             INSERT INTO item_image(item_uid,image_uid,thumb_uid,updated_at) VALUES
                ('photo','original','thumb',1),('other','original',NULL,1);",
        )
        .unwrap();
        let groups = Groups {
            attachments: false,
            pins_favorites: false,
            ..Groups::ALL
        };
        assert!(prepare(conn, "task", &[1, 2], groups).is_err());
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));",
        )
        .unwrap();
        assert!(prepare(conn, "invalid", &[1, 4], groups).is_err());
        assert!(read(conn, 0).is_empty());
        let through = prepare(conn, "task", &[1, 2], groups).unwrap();
        let changes = read(conn, 0);
        assert_eq!(
            changes
                .iter()
                .map(|ch| ch.head.uid.as_str())
                .collect::<Vec<_>>(),
            ["original", "thumb", "photo", "photo", "text"]
        );
        assert_eq!(changes[2].head.fields_present, [Field::Core]);
        assert_eq!(changes[2].fields[&Field::Core]["kind"], 3);
        assert_eq!(changes[3].fields[&Field::Image]["image_uid"], "original");
        assert_eq!(changes[4].fields[&Field::Core]["text"], "hello");
        for (change, field) in
            changes
                .iter()
                .zip([Field::Asset, Field::Asset, Field::Core, Field::Image])
        {
            let plan = change
                .plan_receive(groups, false, &BTreeSet::new(), |_, _, _| {
                    panic!("接收范围拒绝的片段不能查询依赖")
                })
                .unwrap();
            assert!(plan.accepted.fields.is_empty());
            assert_eq!(plan.skipped[&field], Skip::ReceiveScope);
        }
        let text = changes[4]
            .plan_receive(groups, false, &BTreeSet::new(), |_, _, _| Dependency::Ready)
            .unwrap();
        assert!(text.accepted.fields.contains_key(&Field::Core));
        assert_eq!(prepare(conn, "task", &[2, 1, 1], groups).unwrap(), through);
        assert_eq!(read(conn, 0), changes);
        assert!(prepare(conn, "task", &[2], groups).is_err());
        prepare(conn, "new-task", &[2], groups).unwrap();
        let newer = read(conn, through);
        assert_eq!(newer.len(), 1);
        assert_eq!(
            newer[0].head.parent.as_deref(),
            Some(changes[4].head.id.as_str())
        );
        assert_ne!(newer[0].head.id, changes[4].head.id);
        let count: i64 = conn
            .query_row("SELECT count(*) FROM sync_change", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
