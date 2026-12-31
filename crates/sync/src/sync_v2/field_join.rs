use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use clip_store::{db::sync_v2::log, settings::Settings};
use rusqlite::{Connection, Error, Result, Transaction};

use crate::sync_object::ImageObject;

use super::{
    Change, ChangeBatchV2, Entity, Groups, Op, ReceivePlan, baseline, dependencies, receive,
};

/// 首次可信握手完成后才创建本机字段日志，失败保留原库状态。
pub(crate) fn ensure_lan(conn: &Connection) -> Result<()> {
    if log::active(conn)? { return Ok(()); }
    let settings = clip_store::settings::read_settings_file().0;
    let tx = Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    if log::field_blockers(&tx)? != (0, false) {
        return Err(Error::InvalidQuery);
    }
    let local = baseline::snapshot_metadata(&tx, &settings)?;
    log::activate_field(&tx, "lan")?;
    for change in baseline::narrow(&local, Groups::from_publish(&settings.sync))? {
        append(&tx, &change)?;
    }
    if !clip_store::db::code_marks::legacy(&tx)? {
        clip_store::db::code_marks::bootstrap(&tx)?;
    }
    tx.commit()
}

pub(crate) fn prepare(
    conn: &Connection,
    remote: &[Change],
    groups: Groups,
) -> Result<(Vec<ReceivePlan>, BTreeSet<ImageObject>)> {
    let plans =
        dependencies::plan_records(conn, remote, groups).map_err(|_| Error::InvalidQuery)?;
    let accepted = plans
        .iter()
        .map(|plan| plan.accepted.clone())
        .collect::<Vec<_>>();
    Ok((plans, baseline::objects(&accepted)?))
}

/// 首发与加入共用一次事务。加入端先登记本机冲突分支，再回放远端允许的片段。
pub(crate) fn activate(
    conn: &Connection,
    root: &Path,
    settings: &Settings,
    epoch: &str,
    remote: Vec<Change>,
    groups: Groups,
    is_seed: bool,
    verified: &(Vec<ReceivePlan>, BTreeSet<ImageObject>),
    bind: impl FnOnce(&Transaction<'_>, i64) -> Result<()>,
) -> Result<()> {
    let tx = Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let previous_seq = log::seq_floor(&tx)?;
    let fresh = prepare(&tx, &remote, groups)
        .inspect_err(|_| eprintln!("WebDAV 字段级初始提交：事务内重新校验失败"))?;
    if &fresh != verified {
        eprintln!("WebDAV 字段级初始提交：接收计划在下载期间变化");
        return Err(Error::InvalidQuery);
    }
    let attached = log::active(&tx)?;
    if attached && is_seed && !remote.is_empty() {
        // 旧的首发快照与后来建立的局域网日志可能复用编号。
        return Err(Error::InvalidQuery);
    }
    let local = if attached { Vec::new() } else { baseline::snapshot_metadata(&tx, settings)
        .inspect_err(|_| eprintln!("WebDAV 字段级初始提交：本机快照校验失败"))? };
    let publishable = baseline::narrow(&local, Groups::from_publish(&settings.sync))?;
    let mut incoming = BTreeMap::new();
    for plan in &verified.0 {
        let key = (plan.accepted.head.entity, plan.accepted.head.uid.as_str());
        if incoming.insert(key, &plan.accepted).is_some() {
            return Err(Error::InvalidQuery);
        }
    }
    if !attached { log::activate_field(&tx, epoch)?; }
    let mut deferred = Vec::new();
    for (own, mut outbound) in local.into_iter().zip(publishable) {
        let head = &own.head;
        match incoming.get(&(head.entity, head.uid.as_str())) {
            None => deferred.push(outbound),
            Some(theirs) if !is_seed && conflicts(&own, theirs) => append(&tx, &own)?,
            Some(theirs) => {
                outbound
                    .fields
                    .retain(|field, value| theirs.fields.get(field) != Some(value));
                if !outbound.fields.is_empty()
                    || (outbound.head.op == Op::Del && theirs.head.op != Op::Del)
                {
                    deferred.push(outbound);
                }
            }
        }
    }

    let lane = format!("dav:field:base:{epoch}");
    let mut plans = fresh.0.into_iter();
    for batch in ChangeBatchV2::pack_field(0, remote).map_err(|_| Error::InvalidQuery)? {
        let selected = plans.by_ref().take(batch.changes().len()).collect();
        receive::commit_in(&tx, &lane, &batch, selected, |tx, change| {
            if is_seed {
                return Ok(());
            }
            if super::initial_image::defer_if_blocked(tx, change)? {
                return Ok(());
            }
            crate::db::sync::incoming::v2::apply(tx, root, change, &verified.1).inspect_err(|_| {
                eprintln!("WebDAV 字段级初始提交：应用 {:?} 记录失败", change.head.entity);
            })
        })
        .inspect_err(|_| eprintln!("WebDAV 字段级初始提交：回放初始批次失败"))?;
    }
    let baseline_end = log::latest_seq(&tx)?.max(previous_seq);
    for own in deferred {
        append(&tx, &own)?;
    }
    bind(&tx, if attached { 0 } else if is_seed { baseline_end } else { previous_seq })?;
    if !attached && !clip_store::db::code_marks::legacy(&tx)? {
        clip_store::db::code_marks::bootstrap(&tx)?;
    }
    tx.commit()
}

fn conflicts(own: &Change, theirs: &Change) -> bool {
    if own.head.entity == Entity::Paste {
        return false;
    }
    if own.head.op != theirs.head.op {
        return theirs.head.op == Op::Del || !theirs.fields.is_empty();
    }
    own.fields
        .iter()
        .any(|(field, value)| theirs.fields.get(field).is_some_and(|other| other != value))
}

fn append(tx: &Transaction<'_>, change: &Change) -> Result<()> {
    let head = &change.head;
    log::append_field_snapshot(
        tx,
        &receive::enum_name(&head.entity)?,
        &head.uid,
        &receive::enum_name(&head.op)?,
        head.rev,
        &receive::to_json(&change.fields)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attaching_more_roots_keeps_the_active_log() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&root.path().join("roots.sqlite")).unwrap();
        let conn = db.connection();
        ensure_lan(conn)?;
        conn.execute_batch("INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('one',0,'text',1,1)")?;
        let before = log::latest_seq(conn)?;
        assert!(before > 0);
        for epoch in ["a", "b"] {
            let plan = prepare(conn, &[], Groups::ALL)?;
            activate(conn, root.path(), &Settings::default(), epoch, vec![], Groups::ALL,
                true, &plan, |_, start| { assert_eq!(start, 0); Ok(()) })?;
            assert_eq!(log::latest_seq(conn)?, before);
        }
        Ok(())
    }

    #[test]
    fn join_defers_image_link_while_local_card_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let seed = crate::open_sync_test_db(&root.path().join("seed.sqlite")).unwrap();
        let join = crate::open_sync_test_db(&root.path().join("join.sqlite")).unwrap();
        seed.connection().execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at)
             VALUES('photo',3,'picture.png',1,1),('text',0,'arrives',1,1);
             INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
             VALUES ('original',printf('%064d',1),1,'images/a.png','image/png',100,1,1),
                    ('thumb',printf('%064d',2),2,'images/b.png','image/png',50,1,1);
             INSERT INTO item_image(item_uid,image_uid,thumb_uid,updated_at)
             VALUES('photo','original','thumb',1);",
        ).unwrap();
        let conn = join.connection();
        conn.execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at,deleted_at)
             VALUES('photo',3,'picture.png',1,2,2);",
        ).unwrap();
        let settings = Settings::default();
        let remote = baseline::snapshot_metadata(seed.connection(), &settings).unwrap();
        let groups = Groups { settings: false, ..Groups::ALL };
        let verified = prepare(conn, &remote, groups).unwrap();
        activate(
            conn, root.path(), &settings, "image-dependency", remote, groups, false,
            &verified, |_, _| Ok(()),
        ).unwrap();
        let query = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert!(log::active(conn).unwrap());
        assert_eq!(query("SELECT count(*) FROM item WHERE uid='text'"), 1);
        assert_eq!(query("SELECT count(*) FROM sync_field_conflict WHERE resolved_by IS NULL"), 1);
        assert_eq!(query("SELECT count(*) FROM item_image"), 0);
        assert_eq!(query("SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_initial_image:*'"), 1);

        super::super::initial_image::retry(conn, root.path()).unwrap();
        assert_eq!(query("SELECT count(*) FROM item_image"), 0);
        conn.execute("UPDATE item SET deleted_at=NULL WHERE uid='photo'", []).unwrap();
        super::super::initial_image::retry(conn, root.path()).unwrap();
        super::super::initial_image::retry(conn, root.path()).unwrap();
        assert_eq!(query("SELECT count(*) FROM item_image WHERE
            item_uid='photo' AND image_uid='original' AND thumb_uid='thumb'"), 1);
        assert_eq!(query("SELECT sum(ref_count) FROM asset"), 2);
        assert_eq!(query("SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_initial_image:*'"), 0);
    }

    #[test]
    fn join_adopts_equal_cards_preserves_conflicts_and_queues_local_only_cards() {
        let root = tempfile::tempdir().unwrap();
        let first = crate::open_sync_test_db(&root.path().join("seed.sqlite")).unwrap();
        let second = crate::open_sync_test_db(&root.path().join("join.sqlite")).unwrap();
        first
            .connection()
            .execute_batch(
                "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES
             ('equal',0,'same',1,1),('unequal',0,'cloud',1,1),('only-cloud',0,'remote',1,1);",
            )
            .unwrap();
        second
            .connection()
            .execute_batch(
                "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES
             ('equal',0,'same',1,1),('unequal',0,'local',1,1),('only-local',0,'keep',1,1),
                 ('local-photo',3,'missing.png',1,1);
                 INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
                 VALUES('local-asset',printf('%064d',1),1,'images/missing.png','image/png',100,1,1);
                 INSERT INTO item_image(item_uid,image_uid,updated_at)
                 VALUES('local-photo','local-asset',1);
                 INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
                 VALUES('missing-icon',printf('%064d',2),0,'data/icons/missing.png','image/png',100,1,1);
                 INSERT INTO source_app(id,uid,name,first_seen,updated_at)
                 VALUES(1,'fixture-app','Fixture',1,1);
                 UPDATE item SET source_app_id=1 WHERE uid='only-local';
                 INSERT INTO item_source_icon(item_uid,icon_uid,updated_at)
                 VALUES('only-local','missing-icon',1);",
            )
            .unwrap();
        let settings = Settings::default();
        let source =
            baseline::FrozenBaseline::capture(first.connection(), root.path(), &settings).unwrap();
        let local = second.connection();
        let groups = Groups {
            settings: false,
            ..Groups::ALL
        };
        let verified = prepare(local, source.shared(), groups).unwrap();
        activate(
            local,
            root.path(),
            &settings,
            "compact-test",
            source.shared().to_vec(),
            groups,
            false,
            &verified,
            |_, _| Ok(()),
        )
        .unwrap();
        let mut items = local
            .prepare("SELECT uid,text FROM item ORDER BY uid")
            .unwrap();
        let rows = items
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<BTreeMap<_, _>>>()
            .unwrap();
        assert_eq!(rows["equal"], "same");
        assert_eq!(rows["unequal"], "local");
        assert_eq!(rows["only-cloud"], "remote");
        assert_eq!(rows["only-local"], "keep");
        assert_eq!(rows["local-photo"], "missing.png");
        assert!(!root.path().join("images/missing.png").exists());
        let conflicts: i64 = local
            .query_row("SELECT count(*) FROM sync_field_conflict", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(conflicts, 1);
        let origin = clip_store::db::sync_records::local_sync_stream(local).unwrap();
        let icon: String = local
            .query_row(
                "SELECT icon_uid FROM item_source_icon WHERE item_uid='only-local'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(icon, "missing-icon");
        let emitted_icons: i64 = local
            .query_row(
                "SELECT count(*) FROM sync_field JOIN sync_field_change USING(change_id)
                 WHERE uid='only-local' AND family='item.source_icon'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(emitted_icons, 0);
        let queued: i64 = local.query_row(
            "SELECT count(*) FROM sync_field_change WHERE json_extract(header,'$.uid')='only-local'
             AND json_extract(header,'$.origin_device')=?1", [&origin], |row| row.get(0),
        ).unwrap();
        assert_eq!(queued, 1);
    }
}
