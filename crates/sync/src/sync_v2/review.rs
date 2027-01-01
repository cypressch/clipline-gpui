//! 裁决界面从实收表读取片段，声明清单只用于传输校验。
use std::collections::{BTreeMap, BTreeSet};

use clip_store::db::{Db, sync_v2::log};
use rusqlite::{Error, Result};

use super::{Change, Entity, Field, Header, resolve::{self, IconChoice}};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    pub values: BTreeMap<String,String>,
    pub device:String,
    pub at:i64,
    header:String,local_header:String,
    pub unavailable:BTreeSet<String>,pub category_name:Option<String>,
    pub local: String,
    pub incoming: String,
    pub uid: String,
    pub entity: String,
    pub fields: Vec<(String, String)>,
    pub can_resolve: bool,
    pub can_apply_remote: bool,
    pub has_icon: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        let local_header=log::header(conn,&local)?.ok_or(Error::InvalidQuery)?;
        let mut unavailable=BTreeSet::new();
        let mut category_name=None;
        for (key,raw) in &fields {
            let value:serde_json::Value=serde_json::from_str(raw).map_err(|_|Error::InvalidQuery)?;
            let missing=match key.as_str(){
                "item.category"=>if let Some(uid)=value["category_uid"].as_str(){category_name=log::review_category(conn,uid)?;category_name.is_none()}else{false},
                "item.source_icon"=>value["icon"].as_str().is_some_and(|v|super::source_icon::decode(v).is_err()),
                "asset.body"=>verify_objects(db.root(),&[Change{head:remote.clone(),fields:BTreeMap::from([(Field::Asset,value)])}]).is_err(),
                _=>false,
            };
            if missing{unavailable.insert(key.clone());}
        }
        let can_apply_remote = !fields.is_empty()&&unavailable.is_empty();
        let values=log::review_values(conn,&remote.uid,&local)?;
        Ok(Review {
            can_resolve: log::is_current(conn,&local)? && remote.code_digest.as_ref().is_none_or(|d| values.get("@digest")==Some(d)),
            values,local_header,unavailable,category_name,device:remote.origin_device.clone(),at:remote.at,header:raw,
            local, incoming, uid: remote.uid.clone(), entity: super::receive::enum_name(&remote.entity)?,
            fields, can_apply_remote, has_icon,
        })
    }).collect()
}

pub fn submit(db:&Db,review:&Review,choice:Choice)->Result<()> {
    let picks=review.fields.iter().map(|(k,_)|(k.clone(),match choice {
        Choice::InheritIcon|Choice::ClearIcon if k!="item.source_icon"=>Choice::Local,_=>choice
    })).collect();
    if matches!(choice,Choice::InheritIcon|Choice::ClearIcon)&&!review.has_icon || choice==Choice::Received && review.fields.is_empty(){return Err(Error::InvalidQuery)}
    submit_fields(db,review,&picks)
}

pub fn submit_fields(db:&Db,review:&Review,picks:&BTreeMap<String,Choice>)->Result<()> {
    if picks.len()!=review.fields.len() || !review.can_resolve {return Err(Error::InvalidQuery)}
    let head:Header=serde_json::from_str(&review.header).map_err(|_|Error::InvalidQuery)?;
    if head.uid!=review.uid || head.id!=review.incoming || super::receive::enum_name(&head.entity)?!=review.entity {return Err(Error::InvalidQuery)}
    let mut accepted=BTreeMap::new();
    let mut icon=None;
    for (key,raw) in &review.fields {
        match picks.get(key).ok_or(Error::InvalidQuery)? {
            Choice::Local=>{},
            Choice::Received=>{
                if review.unavailable.contains(key){return Err(Error::InvalidQuery)}
                let field=serde_json::from_value(serde_json::Value::String(key.clone())).map_err(|_|Error::InvalidQuery)?;
                accepted.insert(field,serde_json::from_str(raw).map_err(|_|Error::InvalidQuery)?);
            }
            choice if key=="item.source_icon"=>icon=Some(if *choice==Choice::ClearIcon{IconChoice::Clear}else{IconChoice::Inherit}),
            _=>return Err(Error::InvalidQuery),
        }
    }
    let accept=accepted.keys().copied().collect::<BTreeSet<Field>>();
    let images=verify_objects(db.root(),&[Change{head,fields:accepted}])?;
    resolve::resolve(db.connection(),db.root(),&review.local,&review.incoming,&accept,icon,&images,Some(review))?;
    Ok(())
}

pub(super) fn verify_snapshot(conn:&rusqlite::Connection,row:&Review,raw:&str)->Result<()> {
    if let Some((_,data))=row.fields.iter().find(|(k,_)|k=="item.category")
        && let Some(uid)=serde_json::from_str::<serde_json::Value>(data).map_err(|_|Error::InvalidQuery)?["category_uid"].as_str()
        && log::review_category(conn,uid)?!=row.category_name{return Err(Error::InvalidQuery)}
    if log::header(conn,&row.local)?.as_ref()!=Some(&row.local_header)||row.header!=raw || log::fields(conn,&row.incoming)?!=row.fields || log::review_values(conn,&row.uid,&row.local)?!=row.values {return Err(Error::InvalidQuery)}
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
        assert!(submit_fields(&db,row,&BTreeMap::new()).is_err());
        conn.execute_batch("SAVEPOINT missing;
            INSERT INTO sync_field VALUES('v2:remote:1','item.category',json_object('category_uid','absent'));
            INSERT INTO sync_field VALUES('v2:remote:1','item.source_icon',json_object('icon','invalid'));" ).unwrap();
        let missing=&list(&db,Some("a")).unwrap()[0];
        assert!(missing.unavailable.contains("item.category"));
        assert!(missing.unavailable.contains("item.source_icon"));
        assert!(submit(&db,missing,Choice::Received).is_err());
        conn.execute_batch("ROLLBACK TO missing; RELEASE missing;").unwrap();
        conn.execute("INSERT INTO sync_field VALUES('v2:remote:1','item.core',json_object('kind',0,'text','remote','ts',2,'paste_count',0))",[]).unwrap();
        assert!(submit(&db,row,Choice::Received).is_err());
        let row=&list(&db,Some("a")).unwrap()[0];
        let picks=BTreeMap::from([("item.core".to_owned(),Choice::Local),("item.favorite".to_owned(),Choice::Received)]);
        let mut invalid=picks.clone();
        invalid.insert("item.favorite".into(),Choice::ClearIcon);
        assert!(submit_fields(&db,row,&invalid).is_err());
        let mut stale=row.clone();
        stale.local_header.clear();
        assert!(submit_fields(&db,&stale,&picks).is_err());
        assert_eq!(pending(&db).unwrap(),1);
        submit_fields(&db,row,&picks).unwrap();
        assert!(submit_fields(&db,row,&picks).is_err());
        let (text, pinned): (String, bool) = conn.query_row(
            "SELECT text,pinned FROM item WHERE uid='a'", [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!((text.as_str(), pinned), ("local body", true));
        assert!(!conn.query_row("SELECT pinned FROM item WHERE uid='b'", [], |row| row.get::<_, bool>(0)).unwrap());
        assert_eq!(pending(&db).unwrap(), 0);
    }
}
