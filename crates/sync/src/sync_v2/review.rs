//! 裁决界面从实收表读取片段，声明清单只用于传输校验。
use std::collections::{BTreeMap, BTreeSet};

use clip_store::db::{Db, sync_v2::log};
use rusqlite::{Error, Result};

use super::{Change, Entity, Field, Header, resolve::{self, IconChoice}};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    pub local: String,
    pub incoming: String,
    pub uid: String,
    pub entity: String,
    pub fields: Vec<(String, String)>,
    pub can_resolve: bool,
    pub can_apply_remote: bool,
    pub has_icon: bool,
}

#[derive(Clone, Copy)]
pub enum Choice {
    Local,
    Received,
    InheritIcon,
    ClearIcon,
}

pub fn pending(db: &Db) -> Result<u64> {
    db.connection().query_row(
        "SELECT COUNT(*) FROM sync_field_conflict WHERE resolved_by IS NULL",
        [],
        |row| row.get::<_, i64>(0),
    )
    .and_then(|count| u64::try_from(count).map_err(|_| Error::InvalidQuery))
}

pub fn list(db: &Db, card: Option<&str>) -> Result<Vec<Review>> {
    let conn = db.connection();
    let mut statement = conn.prepare(
        "SELECT c.local_id,c.incoming_id,r.header FROM sync_field_conflict c
         JOIN sync_field_change r ON r.change_id=c.incoming_id
         WHERE c.resolved_by IS NULL AND (?1 IS NULL OR json_extract(r.header,'$.uid')=?1)
         ORDER BY r.seq DESC",
    )?;
    let rows = statement.query_map([card], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
    })?;
    rows.map(|row| {
        let (local, incoming, raw) = row?;
        let remote: Header = serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?;
        let fields = log::fields(conn, &incoming)?;
        let has_icon = remote.entity == Entity::Item && fields.iter().any(|(key, _)| key == "item.source_icon");
        let can_apply_remote = !fields.is_empty();
        Ok(Review {
            can_resolve: log::is_current(conn, &local)?,
            local, incoming, uid: remote.uid.clone(), entity: super::receive::enum_name(&remote.entity)?,
            fields, can_apply_remote, has_icon,
        })
    }).collect()
}

pub fn submit(db: &Db, review: &Review, choice: Choice) -> Result<()> {
    let conn = db.connection();
    let (_, raw) = log::open_conflict(conn, &review.local, &review.incoming)?;
    let head: Header = serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?;
    let fields = log::fields(conn, &review.incoming)?;
    if fields != review.fields || head.uid != review.uid {
        return Err(Error::InvalidQuery);
    }
    let mut accepted = BTreeMap::new();
    let icon = match choice {
        Choice::Local => None,
        Choice::Received if review.can_apply_remote => {
            for (key, raw) in fields {
                let field = serde_json::from_value(serde_json::Value::String(key)).map_err(|_| Error::InvalidQuery)?;
                accepted.insert(field, serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?);
            }
            None
        }
        Choice::InheritIcon if review.has_icon => Some(IconChoice::Inherit),
        Choice::ClearIcon if review.has_icon => Some(IconChoice::Clear),
        _ => return Err(Error::InvalidQuery),
    };
    let accept = accepted.keys().copied().collect::<BTreeSet<Field>>();
    let images = verify_objects(db.root(), &[Change { head, fields: accepted }])?;
    resolve::resolve(conn, db.root(), &review.local, &review.incoming, &accept, icon, &images)?;
    Ok(())
}

fn verify_objects(
    root: &std::path::Path,
    records: &[Change],
) -> Result<BTreeSet<crate::sync_object::ImageObject>> {
    use std::io::Seek as _;
    let objects = super::baseline::objects(records)?;
    for object in &objects {
        let mut file = object.open_source(root).map_err(|_| Error::InvalidQuery)?;
        object.verify_format(&mut file).map_err(|_| Error::InvalidQuery)?;
        file.rewind().map_err(|_| Error::InvalidQuery)?;
        object.verify(file).map_err(|_| Error::InvalidQuery)?;
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_v2::{Op, VERSION};
    use rusqlite::params;

    #[test]
    fn review_only_submits_received_fields_on_the_selected_item() {
        let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('a',0,'local body',1,1),('b',0,'other',1,1);
             INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane)
             VALUES(1,'fixture','active',zeroblob(32),'test');",
        ).unwrap();
        let head = |origin: &str| Header {
            code_digest: None,
            v: VERSION, id: format!("v2:{origin}:1"), origin_device: origin.into(), origin_seq: 1,
            parent: None, other_parent: None, image_head: None, entity: Entity::Item,
            uid: "a".into(), op: Op::Put, rev: 1, at: 1, fields_present: vec![Field::Core, Field::Favorite],
        };
        for entry in [head("local"), head("remote")] {
            conn.execute("INSERT INTO sync_field_change(change_id,header) VALUES(?1,?2)",
                params![entry.id, serde_json::to_string(&entry).unwrap()]).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO sync_entity_head VALUES('item','a','v2:local:1');
             INSERT INTO sync_field VALUES('v2:remote:1','item.favorite',json_object('pinned',1));
             INSERT INTO sync_scope_skip VALUES('v2:remote:1','item.core','receive_scope');
             INSERT INTO sync_field_conflict(local_id,incoming_id) VALUES('v2:local:1','v2:remote:1');",
        ).unwrap();
        assert!(list(&db, Some("b")).unwrap().is_empty());
        let row = &list(&db, Some("a")).unwrap()[0];
        assert_eq!(row.fields.iter().map(|field| field.0.as_str()).collect::<Vec<_>>(), ["item.favorite"]);
        submit(&db, row, Choice::Received).unwrap();
        let (text, pinned): (String, bool) = conn.query_row(
            "SELECT text,pinned FROM item WHERE uid='a'", [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!((text.as_str(), pinned), ("local body", true));
        assert!(!conn.query_row("SELECT pinned FROM item WHERE uid='b'", [], |row| row.get::<_, bool>(0)).unwrap());
        assert_eq!(pending(&db).unwrap(), 0);
    }
}
