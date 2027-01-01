//! 裁决建立双亲头，按卡继承只在本机删除覆盖。
use super::receive::{enum_name, to_json};
use super::{Change, Entity, Field, Header, Op, VERSION};
use clip_store::db::{
    now_ms, source_icon, sync_records,
    sync_v2::{log, manual},
};
use rusqlite::{Connection, Error, Result, Transaction, TransactionBehavior};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) enum IconChoice {
    Inherit,
    Clear,
}

pub(super) fn resolve(
    conn: &Connection,
    root: &Path,
    local: &str,
    incoming: &str,
    accept: &BTreeSet<Field>,
    icon: Option<IconChoice>,
    images: &BTreeSet<crate::sync_object::ImageObject>,
    expected: Option<&super::review::Review>,
) -> Result<Change> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    log::check_active(&tx)?;
    let (local_head, remote_head) = log::open_conflict(&tx, local, incoming)?;
    if let Some(row)=expected {super::review::verify_snapshot(&tx,row,&remote_head)?;}
    let parse =
        |header: &str| serde_json::from_str::<Header>(header).map_err(|_| Error::InvalidQuery);
    let (base, remote) = (parse(&local_head)?, parse(&remote_head)?);
    if base.id!=local || remote.id!=incoming || base.code_digest != remote.code_digest || base.entity != remote.entity || base.uid != remote.uid || !log::is_current(&tx, local)? {
        return Err(Error::InvalidQuery);
    }
    if let Some(d)=&base.code_digest && log::review_values(&tx,&base.uid,local)?.get("@digest")!=Some(d) {return Err(Error::InvalidQuery)}
    let received = log::fields(&tx, incoming)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let mut fields = BTreeMap::new();
    for &field in accept {
        let key = enum_name(&field)?;
        let value = received.get(&key).ok_or(Error::InvalidQuery)?;
        fields.insert(
            field,
            serde_json::from_str(value).map_err(|_| Error::InvalidQuery)?,
        );
    }
    if base.code_digest.is_some() && !fields.contains_key(&Field::CodeMark) {
        let raw = log::fields(&tx, local)?.into_iter()
            .find_map(|(key, value)| (key == "item.code_mark").then_some(value))
            .ok_or(Error::InvalidQuery)?;
        fields.insert(Field::CodeMark, serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?);
    }
    if icon.is_some()
        && (!received.contains_key("item.source_icon")
            || base.entity != Entity::Item
            || accept.contains(&Field::SourceIcon)
            || accept.contains(&Field::Source))
    {
        return Err(Error::InvalidQuery);
    }
    if let Some(choice) = &icon {
        let effective = match choice {
            IconChoice::Inherit => source_icon::shared_default(&tx, &base.uid)?,
            IconChoice::Clear => None,
        };
        fields.insert(Field::SourceIcon, json!({"icon": effective}));
    }
    let device = sync_records::local_sync_stream(&tx)?;
    let seq = manual::next_seq(&tx, &device)?;
    let change = Change {
        head: Header {
            code_digest: base.code_digest.clone(),
            v: VERSION,
            id: format!("v2:{device}:{seq}"),
            origin_device: device,
            origin_seq: seq,
            parent: Some(base.id),
            other_parent: Some(remote.id),
            image_head: remote.image_head,
            entity: base.entity,
            uid: base.uid,
            op: Op::Resolve,
            rev: base
                .rev
                .max(remote.rev)
                .checked_add(1)
                .ok_or(Error::InvalidQuery)?,
            at: now_ms(),
            fields_present: fields.keys().copied().collect(),
        },
        fields,
    };
    change.validate().map_err(|_| Error::InvalidQuery)?;
    let applying = log::begin_apply(&tx)?;
    append(&tx, &change)?;
    let mut business = change.clone();
    if matches!(icon, Some(IconChoice::Inherit)) {
        source_icon::inherit(&tx, &change.head.uid)?;
        business.fields.remove(&Field::SourceIcon);
    }
    crate::db::sync::incoming::v2::apply(&tx, root, &business, images)?;
    log::close_conflict(&tx, &change.head.id, local, incoming)?;
    log::end_apply(&tx, applying)?;
    tx.commit()?;
    Ok(change)
}

fn append(tx: &Transaction<'_>, change: &Change) -> Result<()> {
    let h = &change.head;
    if !matches!(
        log::head(
            tx,
            &log::Record {
                id: &h.id,
                header: &to_json(h)?,
                entity: &enum_name(&h.entity)?,
                uid: &h.uid,
                parent: h.parent.as_deref(),
                other_parent: h.other_parent.as_deref(),
                image_head: h.image_head.as_deref(),
            },
            true
        )?,
        log::Head::Apply
    ) {
        return Err(Error::InvalidQuery);
    }
    for (field, value) in &change.fields {
        log::add_field(tx, &h.id, &enum_name(field)?, &to_json(value)?)?;
    }
    Ok(())
}
