//! 暂存筛选结果、业务落地和确认水位的事务边界。
use super::{Change, ChangeBatchV2, Op, ReceivePlan, Skip};
use clip_store::db::sync_v2::log::{self, Head, Record};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::Serialize;

pub(super) fn to_json(value: &impl Serialize) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|_| rusqlite::Error::InvalidQuery)
}

pub(crate) fn enum_name(value: &impl Serialize) -> rusqlite::Result<String> {
    match serde_json::to_value(value).map_err(|_| rusqlite::Error::InvalidQuery)? {
        serde_json::Value::String(value) => Ok(value),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

pub(crate) fn commit_business(
    conn: &Connection,
    root: &std::path::Path,
    lane: &str,
    batch: &ChangeBatchV2,
    plans: Vec<ReceivePlan>,
    images: &std::collections::BTreeSet<crate::sync_object::ImageObject>,
) -> rusqlite::Result<i64> {
    commit_business_with(conn, root, lane, batch, plans, images, |_| Ok(()), |_| Ok(()))
}

pub(crate) fn commit_business_with(
    conn: &Connection,
    root: &std::path::Path,
    lane: &str,
    batch: &ChangeBatchV2,
    plans: Vec<ReceivePlan>,
    images: &std::collections::BTreeSet<crate::sync_object::ImageObject>,
    acknowledge: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    mut applied: impl FnMut(&Change) -> rusqlite::Result<()>,
) -> rusqlite::Result<i64> {
    commit_with(conn, lane, batch, plans, |tx, change| {
        crate::db::sync::incoming::v2::apply(tx, root, change, images)?;
        applied(change)
    }, acknowledge)
}

pub(crate) fn prepare_business(
    conn: &Connection,
    lane: &str,
    batch: &ChangeBatchV2,
    groups: super::Groups,
) -> Result<
    (
        Vec<ReceivePlan>,
        std::collections::BTreeSet<crate::sync_object::ImageObject>,
    ),
    super::Error,
> {
    use super::{Error, Field};
    log::check_active(conn).map_err(Error::Database)?;
    if log::cursor(conn, lane).map_err(Error::Database)? != batch.after {
        return Err(Error::Invalid);
    }
    let plans = super::dependencies::plan(conn, batch, groups)?;
    let images = plans
        .iter()
        .filter_map(|plan| plan.accepted.fields.get(&Field::Asset))
        .map(|value| {
            crate::db::sync::incoming::v2::validate_body("asset", value)
                .map_err(Error::Database)?
                .ok_or(Error::Invalid)
        })
        .collect::<Result<_, _>>()?;
    Ok((plans, images))
}

/// 调用方已认证并过滤片段，也已验证所需对象。失败时业务、日志和
/// 水位一并回滚。同 ID 的对照或再次转发不能改写头与已接收片段。
#[cfg(test)]
pub(super) fn commit(
    conn: &Connection,
    lane: &str,
    batch: &ChangeBatchV2,
    plans: Vec<ReceivePlan>,
    apply: impl FnMut(&Transaction<'_>, &Change) -> rusqlite::Result<()>,
) -> rusqlite::Result<i64> {
    commit_with(conn, lane, batch, plans, apply, |_| Ok(()))
}

fn commit_with(
    conn: &Connection,
    lane: &str,
    batch: &ChangeBatchV2,
    plans: Vec<ReceivePlan>,
    apply: impl FnMut(&Transaction<'_>, &Change) -> rusqlite::Result<()>,
    acknowledge: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
) -> rusqlite::Result<i64> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let end = commit_in(&tx, lane, batch, plans, apply)?;
    acknowledge(&tx)?;
    tx.commit()?;
    Ok(end)
}

pub(crate) fn commit_in(
    tx: &Transaction<'_>,
    lane: &str,
    batch: &ChangeBatchV2,
    plans: Vec<ReceivePlan>,
    mut apply: impl FnMut(&Transaction<'_>, &Change) -> rusqlite::Result<()>,
) -> rusqlite::Result<i64> {
    log::check_active(&tx)?;
    if log::cursor(&tx, lane)? != batch.after || plans.len() != batch.changes.len() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let applying = clip_store::db::sync_v2::log::begin_apply(&tx)?;
    for (original, plan) in batch.changes.iter().zip(plans) {
        let ReceivePlan {
            mut accepted,
            skipped,
        } = plan;
        if original.head != accepted.head
            || accepted
                .fields
                .iter()
                .any(|(field, value)| original.fields.get(field) != Some(value))
            || accepted.head.fields_present.len() != accepted.fields.len() + skipped.len()
            || skipped.keys().any(|field| {
                accepted.fields.contains_key(field)
                    || accepted.head.fields_present.binary_search(field).is_err()
            })
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let head = &accepted.head;
        let complete = (head.op != Op::Resolve || skipped.is_empty())
            && (head.code_digest.is_none() || accepted.fields.contains_key(&super::Field::CodeMark));
        let result = log::head(
            &tx,
            &Record {
                id: &head.id,
                header: &to_json(head)?,
                entity: &enum_name(&head.entity)?,
                uid: &head.uid,
                parent: head.parent.as_deref(),
                other_parent: head.other_parent.as_deref(),
                image_head: head.image_head.as_deref(),
            },
            complete,
        )?;
        for (field, reason) in skipped {
            let reason = match reason {
                Skip::ReceiveScope => "receive_scope",
                Skip::PathFiltered => "path_filtered",
                Skip::DependencyFiltered => "dependency_filtered",
                Skip::Previous => continue,
            };
            log::add_skip(&tx, &head.id, &enum_name(&field)?, reason)?;
        }
        let mut added = std::collections::BTreeMap::new();
        for (field, value) in accepted.fields {
            if log::add_field(&tx, &head.id, &enum_name(&field)?, &to_json(&value)?)? {
                added.insert(field, value);
            }
        }
        accepted.fields = added;
        match result {
            Head::Apply => {
                apply(&tx, &accepted)?;
                if head.op == Op::Resolve {
                    log::close_conflict(
                        &tx,
                        &head.id,
                        head.parent
                            .as_deref()
                            .ok_or(rusqlite::Error::InvalidQuery)?,
                        head.other_parent
                            .as_deref()
                            .ok_or(rusqlite::Error::InvalidQuery)?,
                    )?;
                }
            }
            Head::Existing if !accepted.fields.is_empty() && log::is_current(&tx, &head.id)? => {
                apply(&tx, &accepted)?
            }
            _ => {}
        }
    }
    let end = batch.end();
    log::advance(&tx, lane, end)?;
    clip_store::db::sync_v2::log::end_apply(&tx, applying)?;
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_v2::{Dependency, Entity, Field, Header};
    use clip_store::db::device_scope::Groups;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    fn card(id: &str, origin: &str, parent: Option<&str>, text: &str) -> Change {
        Change {
            head: Header {
                code_digest: None,
                v: 2,
                id: id.into(),
                origin_device: origin.into(),
                origin_seq: 1,
                parent: parent.map(str::to_owned),
                other_parent: None,
                image_head: None,
                entity: Entity::Item,
                uid: "card".into(),
                op: Op::Put,
                rev: 1,
                at: 1,
                fields_present: vec![Field::Core, Field::Source],
            },
            fields: BTreeMap::from([
                (
                    Field::Core,
                    json!({"kind":0,"text":text,"ts":1,"paste_count":0}),
                ),
                (Field::Source, json!({"name":"Local app"})),
            ]),
        }
    }

    fn plan(change: &Change, source: bool) -> ReceivePlan {
        change
            .plan_receive(
                Groups {
                    source,
                    source_icons: source,
                    ..Groups::ALL
                },
                false,
                &BTreeSet::new(),
                |_, _, _| Dependency::Ready,
            )
            .unwrap()
    }

    #[test]
    fn code_mark_fields_have_independent_heads_and_do_not_create_cards() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&dir.path().join("code.sqlite")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));",
        ).unwrap();
        let digest = |text: &str| -> String {
            conn.query_row("SELECT code_digest(?1)", [text], |row| row.get(0)).unwrap()
        };
        let make_mark = |id, origin, parent, body, mode, language: Option<&str>| {
            let mut change = card(id, origin, parent, body);
            let digest = digest(body);
            change.head.code_digest = Some(digest.clone());
            change.head.fields_present = vec![Field::CodeMark];
            change.fields = BTreeMap::from([(
                Field::CodeMark, json!({"digest": digest, "mode": mode, "language": language}),
            )]);
            change
        };
        let accept = |after, change: Change| {
            let batch = ChangeBatchV2::new(after, vec![change]).unwrap();
            let (plans, images) = prepare_business(conn, "peer", &batch, Groups::ALL).unwrap();
            commit_business(conn, dir.path(), "peer", &batch, plans, &images).unwrap();
        };

        let mark = make_mark("v2:mark:1", "mark", None, "a", "code", Some("rust"));
        let mut malformed = mark.clone();
        malformed.fields.get_mut(&Field::CodeMark).unwrap()["digest"] = json!(digest("b"));
        assert!(malformed.validate().is_err());
        let mut missing = mark.clone();
        missing.fields.clear();
        let keys = crate::sync_crypto::Keys::expand(&[5; 32]).unwrap();
        assert!(ChangeBatchV2::new(0, vec![missing]).unwrap().seal_field(&keys, "test", false).is_err());

        accept(0, mark.clone());
        assert_eq!(conn.query_row("SELECT count(*) FROM item", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        accept(1, card("v2:body:1", "body", None, "a"));
        assert_eq!(db.code_language(1).unwrap().as_deref(), Some("rust"));

        accept(2, make_mark("v2:other:1", "other", None, "b", "text", None));
        accept(3, make_mark("v2:conflict:1", "conflict", None, "a", "text", None));
        assert_eq!(db.code_language(1).unwrap().as_deref(), Some("rust"));
        assert!(log::open_conflict(conn, "v2:mark:1", "v2:conflict:1").is_ok());

        let mut body = card("v2:body:2", "body", Some("v2:body:1"), "b");
        body.head.origin_seq = 2;
        accept(4, body);
        assert_eq!(db.code_choice(1).unwrap(), Some(clip_store::db::code_marks::CodeChoice::Text));
        let mut body = card("v2:body:3", "body", Some("v2:body:2"), "a");
        body.head.origin_seq = 3;
        accept(5, body);
        assert_eq!(db.code_language(1).unwrap().as_deref(), Some("rust"));

        accept(6, make_mark("v2:clear:1", "clear", Some("v2:mark:1"), "a", "auto", None));
        accept(7, mark);
        assert_eq!(db.code_choice(1).unwrap(), None);
        drop(db);
        let reopened = crate::open_sync_test_db(&dir.path().join("code.sqlite")).unwrap();
        assert_eq!(log::cursor(reopened.connection(), "peer").unwrap(), 8);
        assert_eq!(reopened.code_choice(1).unwrap(), None);
    }

    #[test]
    fn settings_overlay_uses_only_applied_fields_and_respects_scope_boundary() {
        use crate::db::sync::SyncDbExt as _;
        let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));",
        )
        .unwrap();
        let mut current = clip_store::settings::Settings::default();
        current.sync.sync_allowed_settings = true;
        let mut change = card("v2:a:1", "a", None, "");
        change.head.entity = Entity::Setting;
        change.head.uid = "theme".into();
        change.head.fields_present = vec![Field::Setting];
        for (seq, theme, allowed, expected) in [
            (1, "graphite", true, "graphite"),
            (2, "silver", false, "graphite"),
            (3, "linen", true, "linen"),
        ] {
            if seq > 1 {
                change.head.parent = Some(change.head.id.clone());
            }
            change.head.id = format!("v2:a:{seq}");
            change.head.origin_seq = seq;
            change.fields =
                BTreeMap::from([(Field::Setting, json!({"field":"theme","value":theme}))]);
            let batch = ChangeBatchV2::new(seq - 1, vec![change.clone()]).unwrap();
            let receive = change
                .plan_receive(
                    Groups {
                        settings: allowed,
                        ..Groups::ALL
                    },
                    false,
                    &BTreeSet::new(),
                    |_, _, _| Dependency::Ready,
                )
                .unwrap();
            commit_business(
                conn,
                std::path::Path::new("."),
                "peer",
                &batch,
                vec![receive],
                &BTreeSet::new(),
            )
            .unwrap();
            db.overlay_sync_settings(&mut current).unwrap();
            assert_eq!(current.theme, expected);
            if seq == 2 {
                db.mark_settings_scope_boundary().unwrap();
                current.theme = "pink".into();
                db.overlay_sync_settings(&mut current).unwrap();
                assert_eq!(current.theme, "pink");
            }
        }
        change.head.uid = "not-whitelisted".into();
        assert!(ChangeBatchV2::new(3, vec![change]).is_err());
    }

    #[test]
    fn source_icon_receive_and_clear_are_isolated_to_one_card() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&dir.path().join("icons.sqlite")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO source_app(id,uid,name,first_seen,updated_at) VALUES(1,'app','Local app',1,1);
             INSERT INTO item(uid,kind,text,source_app_id,ts,updated_at) VALUES
               ('card',0,'a',1,1,1),('other',0,'b',1,1,1);
             INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
               VALUES(1,'trial','active','seed',zeroblob(32));",
        ).unwrap();
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 42, 17, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
        let mut change = card("v2:a:1", "a", None, "a");
        change.head.fields_present = vec![Field::SourceIcon];
        change.fields = BTreeMap::from([(Field::SourceIcon, json!({"icon": png}))]);
        let batch = ChangeBatchV2::new(0, vec![change.clone()]).unwrap();
        commit_business(
            conn,
            dir.path(),
            "peer",
            &batch,
            vec![plan(&change, true)],
            &BTreeSet::new(),
        )
        .unwrap();
        let icon: String = conn
            .query_row(
                "SELECT icon_uid FROM item_source_icon WHERE item_uid='card'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let (other, shared): (bool, Option<String>) = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM item_source_icon WHERE item_uid='other'), icon_uid
             FROM source_app WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(!other);
        assert_eq!(shared, None);
        let mut clear = change.clone();
        clear.head.id = "v2:a:2".into();
        clear.head.origin_seq = 2;
        clear.head.parent = Some(change.head.id.clone());
        clear.fields = BTreeMap::from([(Field::SourceIcon, json!({"icon": null}))]);
        let batch = ChangeBatchV2::new(1, vec![clear.clone()]).unwrap();
        commit_business(
            conn,
            dir.path(),
            "peer",
            &batch,
            vec![plan(&clear, false)],
            &BTreeSet::new(),
        )
        .unwrap();
        let retained: String = conn
            .query_row(
                "SELECT icon_uid FROM item_source_icon WHERE item_uid='card'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained, icon);
        let mut next = clear;
        next.head.parent = Some(next.head.id);
        next.head.id = "v2:a:3".into();
        next.head.origin_seq = 3;
        let batch = ChangeBatchV2::new(2, vec![next.clone()]).unwrap();
        commit_business(
            conn,
            dir.path(),
            "peer",
            &batch,
            vec![plan(&next, true)],
            &BTreeSet::new(),
        )
        .unwrap();
        let cleared: Option<String> = conn
            .query_row(
                "SELECT icon_uid FROM item_source_icon WHERE item_uid='card'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cleared, None);
        let ref_count: i64 = conn
            .query_row("SELECT ref_count FROM asset WHERE uid=?1", [icon], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(ref_count, 0);
        next.fields = BTreeMap::from([(Field::SourceIcon, json!({"icon": "AAAA"}))]);
        assert!(ChangeBatchV2::new(3, vec![next]).is_err());
        assert_eq!(log::cursor(conn, "peer").unwrap(), 3);

        // 更换来源时清除显式清空，恢复继承；其他卡的来源保持原样。
        let mut moved = card("v2:a:4", "a", Some("v2:a:3"), "a");
        moved.head.origin_seq = 4;
        moved.head.fields_present = vec![Field::Source];
        moved.fields = BTreeMap::from([(Field::Source, json!({"name": "Second app"}))]);
        let batch = ChangeBatchV2::new(3, vec![moved.clone()]).unwrap();
        commit_business(
            conn,
            dir.path(),
            "peer",
            &batch,
            vec![plan(&moved, true)],
            &BTreeSet::new(),
        )
        .unwrap();
        let (has_override, untouched): (bool, i64) = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM item_source_icon WHERE item_uid='card'),
                    (SELECT source_app_id FROM item WHERE uid='other')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(!has_override);
        assert_eq!(untouched, 1);
    }

    #[test]
    fn inherited_icon_resolution_sends_only_the_effective_value() {
        use super::super::resolve::{IconChoice, resolve};
        use base64::Engine as _;
        let base = tempfile::tempdir().unwrap();
        let mut png_bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([17, 42, 255, 255]))
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(png_bytes.into_inner());
        for has_default in [true, false] {
            let sender = tempfile::tempdir_in(base.path()).unwrap();
            let receiver = tempfile::tempdir_in(base.path()).unwrap();
            let open = |dir: &std::path::Path| {
                let db = crate::open_sync_test_db(&dir.join("icons.sqlite")).unwrap();
                db.connection()
                    .execute_batch(
                        "INSERT INTO source_app(id,uid,name,first_seen,updated_at)
                       VALUES(1,'app','Local app',1,1);
                     INSERT INTO item(uid,kind,text,source_app_id,ts,updated_at) VALUES
                       ('card',0,'first',1,1,1),('other',0,'second',1,1,1);
                     INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
                       VALUES(1,'trial','active','seed',zeroblob(32));",
                    )
                    .unwrap();
                db
            };
            let a = open(sender.path());
            let b = open(receiver.path());
            let wire_icon = if has_default {
                json!(png)
            } else {
                serde_json::Value::Null
            };
            let mut local = card("v2:a:1", "a", None, "");
            local.head.fields_present = vec![Field::SourceIcon];
            local.fields = BTreeMap::from([(Field::SourceIcon, json!({"icon": png}))]);
            let mut remote = local.clone();
            remote.head.id = "v2:b:1".into();
            remote.head.origin_device = "b".into();
            remote
                .fields
                .insert(Field::SourceIcon, json!({"icon": null}));
            let receive = |conn: &Connection, dir: &std::path::Path, after, ch: &Change| {
                commit_business(
                    conn,
                    dir,
                    "stream",
                    &ChangeBatchV2::new(after, vec![ch.clone()]).unwrap(),
                    vec![plan(ch, true)],
                    &BTreeSet::new(),
                )
                .unwrap();
            };
            receive(a.connection(), sender.path(), 0, &local);
            if has_default {
                a.connection()
                    .execute(
                        "UPDATE source_app SET icon_uid=(SELECT icon_uid FROM item_source_icon
                     WHERE item_uid='card') WHERE id=1",
                        [],
                    )
                    .unwrap();
            }
            receive(a.connection(), sender.path(), 1, &remote);
            receive(b.connection(), receiver.path(), 0, &remote);
            receive(b.connection(), receiver.path(), 1, &local);
            let change = resolve(
                a.connection(),
                sender.path(),
                &local.head.id,
                &remote.head.id,
                &BTreeSet::new(),
                Some(IconChoice::Inherit),
                &BTreeSet::new(), None,
            )
            .unwrap();
            assert_eq!(
                change.fields,
                BTreeMap::from([(Field::SourceIcon, json!({"icon": wire_icon}))])
            );
            assert_eq!(change.head.parent.as_deref(), Some(local.head.id.as_str()));
            assert_eq!(
                change.head.other_parent.as_deref(),
                Some(remote.head.id.as_str())
            );
            receive(b.connection(), receiver.path(), 2, &change);
            let count = |conn: &Connection, sql: &str| {
                conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap()
            };
            assert_eq!(
                count(a.connection(), "SELECT count(*) FROM item_source_icon"),
                0
            );
            assert_eq!(
                count(
                    b.connection(),
                    "SELECT count(*) FROM item_source_icon WHERE item_uid='card'"
                ),
                1
            );
            assert_eq!(
                count(
                    b.connection(),
                    "SELECT count(*) FROM item_source_icon WHERE icon_uid IS NOT NULL"
                ),
                i64::from(has_default)
            );
            assert_eq!(
                count(
                    b.connection(),
                    "SELECT count(*) FROM item_source_icon WHERE item_uid='other'"
                ),
                0
            );
            assert_eq!(
                count(
                    b.connection(),
                    "SELECT count(*) FROM source_app WHERE icon_uid IS NOT NULL"
                ),
                0
            );
            for db in [&a, &b] {
                assert_eq!(
                    count(
                        db.connection(),
                        "SELECT count(*) FROM sync_field_conflict WHERE resolved_by IS NULL"
                    ),
                    0
                );
            }
            if has_default {
                let conn = a.connection();
                let after = log::latest_seq(conn).unwrap();
                conn.execute_batch(
                    "INSERT INTO meta(key,value,updated_at) VALUES
                      ('sync_publish_source','1',0),('sync_publish_source_icons','1',0)
                      ON CONFLICT(key) DO UPDATE SET value='1';
                     UPDATE source_app SET icon_uid=NULL WHERE id=1;",
                )
                .unwrap();
                let (_, header) = log::next(conn, after).unwrap().unwrap();
                let head: Header = serde_json::from_str(&header).unwrap();
                assert_eq!(head.uid, "card");
                assert_eq!(head.parent.as_deref(), Some(change.head.id.as_str()));
                assert_eq!(
                    log::fields(conn, &head.id).unwrap(),
                    vec![("item.source_icon".into(), "{\"icon\":null}".into())]
                );
            }
        }
    }

    #[test]
    fn paste_updates_from_distinct_origins_do_not_open_a_version_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&dir.path().join("paste.sqlite")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));",
        )
        .unwrap();
        let mut applied = 0;
        for (index, origin) in ["a", "b"].into_iter().enumerate() {
            let mut change = card(&format!("v2:{origin}:1"), origin, None, "");
            change.head.entity = Entity::Paste;
            change.head.fields_present = vec![Field::Paste];
            change.fields = BTreeMap::from([(Field::Paste, json!({"count": index + 1}))]);
            let batch = ChangeBatchV2::new(index as i64, vec![change.clone()]).unwrap();
            commit(conn, "stream", &batch, vec![plan(&change, true)], |_, _| {
                applied += 1;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(applied, 2);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM sync_field_conflict", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn three_node_loop_never_recovers_a_field_refused_on_an_earlier_path() {
        let dir = tempfile::tempdir().unwrap();
        let nodes = ["a", "b", "c"].map(|node| {
            let db = crate::open_sync_test_db(&dir.path().join(format!("{node}.sqlite"))).unwrap();
            db.connection().execute_batch(
                "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
                 VALUES(1,'trial','active','seed',zeroblob(32));",
            ).unwrap();
            db
        });
        let a = card("v2:a:1", "a", None, "body");
        let source = ChangeBatchV2::new(0, vec![a.clone()]).unwrap();
        commit(
            nodes[0].connection(),
            "local",
            &source,
            vec![plan(&a, true)],
            |_, _| Ok(()),
        )
        .unwrap();
        let accepted = plan(&a, false);
        let forwarded = accepted.accepted.clone();
        commit(
            nodes[1].connection(),
            "from-a",
            &source,
            vec![accepted],
            |_, _| Ok(()),
        )
        .unwrap();

        let narrowed = ChangeBatchV2::new(0, vec![forwarded.clone()]).unwrap();
        assert_eq!(
            plan(&forwarded, true).skipped[&Field::Source],
            Skip::PathFiltered
        );
        commit(
            nodes[2].connection(),
            "from-b",
            &narrowed,
            vec![plan(&forwarded, true)],
            |_, _| Ok(()),
        )
        .unwrap();
        commit(
            nodes[0].connection(),
            "from-c",
            &narrowed,
            vec![plan(&forwarded, true)],
            |_, _| panic!(),
        )
        .unwrap();
        commit(
            nodes[2].connection(),
            "from-a",
            &source,
            vec![plan(&a, true)],
            |_, _| panic!(),
        )
        .unwrap();

        for (index, node) in nodes.iter().enumerate() {
            let (heads, fields, skips): (i64, i64, i64) = node
                .connection()
                .query_row(
                    "SELECT (SELECT count(*) FROM sync_field_change),
                        (SELECT count(*) FROM sync_field),
                        (SELECT count(*) FROM sync_scope_skip)",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                (heads, fields, skips),
                if index == 0 { (1, 2, 0) } else { (1, 1, 1) }
            );
        }
    }

    #[test]
    fn duplicate_paths_never_restore_refused_fields_and_conflict_keeps_allowed_values_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2.sqlite");
        let db = crate::open_sync_test_db(&path).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));",
        )
        .unwrap();
        let first = card("v2:a:1", "a", None, "first");
        let batch = ChangeBatchV2::new(0, vec![first.clone()]).unwrap();
        // 来源头落盘失败时，已应用内容、入站日志和游标都必须回滚。
        let failed = commit_with(conn, "a", &batch, vec![plan(&first, false)], |tx, _| {
            tx.execute("INSERT INTO meta(key,value,updated_at) VALUES('test_apply','first',0)", [])?;
            Ok(())
        }, |_| Err(rusqlite::Error::InvalidQuery));
        assert!(failed.is_err());
        assert!(log::header(conn, &first.head.id).unwrap().is_none());
        assert!(!conn.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='test_apply')",
            [], |row| row.get::<_, bool>(0)).unwrap());
        assert!(
            commit(conn, "a", &batch, vec![plan(&first, false)], |_, _| {
                Err(rusqlite::Error::InvalidQuery)
            })
            .is_err()
        );
        assert_eq!(log::cursor(conn, "a").unwrap(), 0);
        assert_eq!(
            commit(conn, "a", &batch, vec![plan(&first, false)], |_, change| {
                assert_eq!(
                    change.fields.keys().copied().collect::<Vec<_>>(),
                    [Field::Core]
                );
                Ok(())
            })
            .unwrap(),
            1
        );
        assert_eq!(
            commit(
                conn,
                "alternate",
                &batch,
                vec![plan(&first, true)],
                |_, _| panic!()
            )
            .unwrap(),
            1
        );
        let conflict = card("v2:b:1", "b", None, "conflict");
        let batch = ChangeBatchV2::new(0, vec![conflict.clone()]).unwrap();
        assert_eq!(
            commit(
                conn,
                "b",
                &batch,
                vec![plan(&conflict, false)],
                |_, _| panic!()
            )
            .unwrap(),
            1
        );
        for (table, count) in [
            ("sync_field_change", 2),
            ("sync_field", 2),
            ("sync_scope_skip", 2),
            ("sync_field_conflict", 1),
            ("sync_change", 0),
        ] {
            assert_eq!(
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))
                    .unwrap(),
                count
            );
        }
    }
}
