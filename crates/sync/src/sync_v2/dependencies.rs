//! 在请求对象前沿本批记录和持久账本判定业务依赖。
use super::receive::enum_name;
use super::{ChangeBatchV2, Dependency, Entity, Error, Field, Groups, Header, Op, ReceivePlan};
use clip_store::db::{sync_records, sync_v2::log};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn plan(
    conn: &Connection,
    batch: &ChangeBatchV2,
    receive: Groups,
) -> Result<Vec<ReceivePlan>, Error> {
    plan_records(conn, batch.changes(), receive)
}

pub(super) fn plan_records(
    conn: &Connection,
    records: &[super::Change],
    receive: Groups,
) -> Result<Vec<ReceivePlan>, Error> {
    let mut seen = BTreeMap::<&str, Header>::new();
    let mut provision = BTreeMap::<(Entity, String, Field), Dependency>::new();
    let mut picture = BTreeMap::new();
    let mut plans = Vec::with_capacity(records.len());
    for change in records {
        let h = &change.head;
        for (id, entity) in [
            (h.parent.as_ref(), h.entity),
            (h.other_parent.as_ref(), h.entity),
            (h.image_head.as_ref(), Entity::Image),
        ] {
            let Some(id) = id else { continue };
            let matches = |parent: &Header| parent.entity == entity && parent.uid == h.uid
                && parent.code_digest == h.code_digest;
            let valid = match seen.get(id.as_str()) {
                Some(parent) => matches(parent),
                None => log::header(conn, id)
                    .map_err(Error::Database)?
                    .map(|raw| serde_json::from_str::<Header>(&raw))
                    .transpose()
                    .map_err(Error::Json)?
                    .as_ref()
                    .is_some_and(matches),
            };
            if !valid {
                return Err(Error::MissingDependency);
            }
        }
        let known_picture = match picture.get(h.uid.as_str()) {
            Some(&value) => value,
            None => sync_records::item_kind(conn, &h.uid).map_err(Error::Database)? == Some(3),
        };
        let skipped = log::skipped(conn, &h.id)
            .map_err(Error::Database)?
            .into_iter()
            .map(|key| serde_json::from_value(serde_json::Value::String(key)))
            .collect::<Result<BTreeSet<Field>, _>>()
            .map_err(Error::Json)?;
        let requirement = |entity, uid: &str, field| {
            if let Some(&state) = provision.get(&(entity, uid.to_owned(), field)) {
                return Ok(state);
            }
            let live = match entity {
                Entity::Item => sync_records::has_live_item(conn, uid)?,
                Entity::Category => sync_records::category_id(conn, uid)?.flatten().is_some(),
                Entity::Asset => sync_records::live_picture_asset(conn, uid)?,
                _ => false,
            };
            // 已清理的卡片仍有删除头，迟到的附属变更无需等待正文。
            Ok(if live {
                Dependency::Ready
            } else if (entity == Entity::Item && log::item_head_is_deleted(conn, uid)?)
                || log::last_field_skipped(conn, &enum_name(&entity)?, uid, &enum_name(&field)?)?
            {
                Dependency::Filtered
            } else {
                Dependency::Missing
            })
        };
        let mut db_error = None;
        let plan = change.plan_receive(
            receive,
            known_picture,
            &skipped,
            |field, value, accepted| {
                let check = || -> rusqlite::Result<Dependency> {
                    if field == Field::ItemCategory
                        && let Some(uid) = value["category_uid"].as_str()
                    {
                        let state = requirement(Entity::Category, uid, Field::Category)?;
                        if state != Dependency::Ready {
                            return Ok(state);
                        }
                    }
                    if field == Field::Image {
                        let Some(image) = value["image_uid"].as_str() else {
                            return Ok(Dependency::Missing);
                        };
                        for uid in std::iter::once(image).chain(value["thumb_uid"].as_str()) {
                            let state = requirement(Entity::Asset, uid, Field::Asset)?;
                            if state != Dependency::Ready {
                                return Ok(state);
                            }
                        }
                    }
                    if (matches!(
                        field,
                        Field::Image | Field::Note | Field::Top | Field::Paste
                    ) || (field.entity() == Entity::Item
                        && !matches!(field, Field::Core | Field::CodeMark)
                        && !accepted.contains_key(&Field::Core)))
                    {
                        return requirement(Entity::Item, &h.uid, Field::Core);
                    }
                    Ok(Dependency::Ready)
                };
                match check() {
                    Ok(state) => state,
                    Err(error) => {
                        db_error = Some(error);
                        Dependency::Missing
                    }
                }
            },
        );
        if let Some(error) = db_error {
            return Err(Error::Database(error));
        }
        let plan = plan?;
        if h.entity == Entity::Item {
            picture.insert(h.uid.as_str(), change.picture(known_picture));
        }
        if let Some(field) = match h.entity {
            Entity::Item => Some(Field::Core),
            Entity::Category => Some(Field::Category),
            Entity::Asset => Some(Field::Asset),
            _ => None,
        } {
            let key = (h.entity, h.uid.clone(), field);
            if h.op == Op::Del {
                provision.insert(key, Dependency::Missing);
            } else if plan.accepted.fields.contains_key(&field) {
                provision.insert(key, Dependency::Ready);
            } else if plan.skipped.contains_key(&field)
                && requirement(h.entity, &h.uid, field).map_err(Error::Database)?
                    != Dependency::Ready
            {
                provision.insert(key, Dependency::Filtered);
            }
        }
        seen.insert(&h.id, h.clone());
        plans.push(plan);
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_v2::{Change, Skip, VERSION};
    use serde_json::json;

    #[test]
    fn late_item_fields_continue_past_a_purged_card() {
        let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let conn = db.connection();
        let deletion = Header {
            code_digest: None,
            v: VERSION,
            id: "v2:a:1".into(),
            origin_device: "a".into(),
            origin_seq: 1,
            parent: None,
            other_parent: None,
            image_head: None,
            entity: Entity::Item,
            uid: "purged".into(),
            op: Op::Del,
            rev: 1,
            at: 1,
            fields_present: vec![],
        };
        let late_paste = Change {
            head: Header {
                id: "v2:b:1".into(),
                origin_device: "b".into(),
                entity: Entity::Paste,
                op: Op::Put,
                fields_present: vec![Field::Paste],
                ..deletion.clone()
            },
            fields: BTreeMap::from([(Field::Paste, json!({"count":1}))]),
        };
        let batch = ChangeBatchV2::new(0, vec![late_paste]).unwrap();
        assert!(matches!(plan(conn, &batch, Groups::ALL), Err(Error::MissingDependency)));
        let tx = conn.unchecked_transaction().unwrap();
        log::head(
            &tx,
            &log::Record {
                id: &deletion.id,
                header: &serde_json::to_string(&deletion).unwrap(),
                entity: "item",
                uid: &deletion.uid,
                parent: None,
                other_parent: None,
                image_head: None,
            },
            true,
        )
        .unwrap();
        tx.commit().unwrap();
        let plans = plan(conn, &batch, Groups::ALL).unwrap();
        assert_eq!(plans[0].skipped.get(&Field::Paste), Some(&Skip::DependencyFiltered));
        assert!(plans[0].accepted.fields.is_empty());
    }

    #[test]
    fn an_omitted_classification_dependency_is_explained_but_an_unknown_parent_is_not() {
        let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let first = Header {
            code_digest: None,
            v: VERSION,
            id: "v2:a:1".into(),
            origin_device: "a".into(),
            origin_seq: 1,
            parent: None,
            other_parent: None,
            image_head: None,
            entity: Entity::Category,
            uid: "folder".into(),
            op: Op::Put,
            rev: 1,
            at: 1,
            fields_present: vec![Field::Category],
        };
        let category = Change {
            head: first.clone(),
            fields: BTreeMap::new(),
        };
        let mut card = Change {
            head: Header {
                id: "v2:a:2".into(),
                origin_seq: 2,
                entity: Entity::Item,
                uid: "card".into(),
                fields_present: vec![Field::ItemCategory, Field::Core],
                ..first
            },
            fields: BTreeMap::from([
                (
                    Field::Core,
                    json!({"kind":0,"text":"body","ts":1,"paste_count":0}),
                ),
                (Field::ItemCategory, json!({"category_uid":"folder"})),
            ]),
        };
        let out = plan(
            db.connection(),
            &ChangeBatchV2::new(0, vec![category, card.clone()]).unwrap(),
            Groups::ALL,
        )
        .unwrap();
        assert_eq!(
            out[0].skipped.get(&Field::Category),
            Some(&Skip::PathFiltered)
        );
        assert_eq!(
            out[1].skipped.get(&Field::ItemCategory),
            Some(&Skip::DependencyFiltered)
        );
        assert!(out[1].accepted.fields.contains_key(&Field::Core));
        let missing = |card| {
            let batch = ChangeBatchV2::new(0, vec![card]).unwrap();
            matches!(
                plan(db.connection(), &batch, Groups::ALL),
                Err(Error::MissingDependency)
            )
        };
        assert!(missing(card.clone()));
        card.fields.remove(&Field::ItemCategory);
        card.head.fields_present.remove(0);
        card.head.parent = Some("v2:a:1".into());
        assert!(missing(card));
    }
}
