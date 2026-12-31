//! 把已通过范围和依赖筛选的 v2 片段应用到业务表。
use super::receive::Payload;
use crate::sync_object::ImageObject;
use crate::sync_v2::{Change, Core, Entity, Field, Op, source_icon};
use clip_store::db::{Db, sync_records as records};
use rusqlite::{Error, Result, Transaction};
use std::{collections::BTreeSet, path::Path};

pub(crate) fn validate_body(entity: &str, value: &serde_json::Value) -> Result<Option<ImageObject>> {
    match Payload::parse(entity, "put", &value.to_string()).map_err(|_| Error::InvalidQuery)? {
        Payload::Asset(asset) => asset.object().map(Some).map_err(|_| Error::InvalidQuery),
        _ => Ok(None),
    }
}

pub(crate) fn apply(
    tx: &Transaction<'_>,
    root: &Path,
    change: &Change,
    images: &BTreeSet<ImageObject>,
) -> Result<()> {
    let head = &change.head;
    let entity = match head.entity {
        Entity::Item => "item",
        Entity::Asset => "asset",
        Entity::Category => "category",
        Entity::Image => "image",
        Entity::Note => "note",
        Entity::Paste => "paste",
        Entity::Setting => {
            if let Some(value) = change.fields.get(&Field::Setting) {
                crate::sync_settings::parse(&head.uid, &value.to_string())
                    .ok_or(Error::InvalidQuery)?;
                clip_store::db::sync_v2::log::apply_setting(tx, &head.uid, &head.id)?;
            }
            return Ok(());
        }
        Entity::Top => "top",
    };
    if head.op != Op::Del && head.entity == Entity::Item {
        return item(tx, root, change);
    }
    let payload = if head.op == Op::Del {
        Payload::parse(entity, "del", "null")
    } else if let Some(value) = change.fields.values().next() {
        Payload::parse(entity, "put", &value.to_string())
    } else {
        return Ok(());
    };
    payload
        .and_then(|payload| payload.write(tx, root, &head.uid, head.at, images, None))
        .map_err(|_| Error::InvalidQuery)?;
    Ok(())
}

fn item(tx: &Transaction<'_>, root: &Path, change: &Change) -> Result<()> {
    let fields = &change.fields;
    if fields.is_empty() {
        return Ok(());
    }
    let uid = &change.head.uid;
    let at = change.head.at;
    if let Some(value) = fields.get(&Field::CodeMark) {
        let selection = crate::sync_v2::code_mark::choice(&change.head, value)
            .ok_or(Error::InvalidQuery)?;
        return clip_store::db::code_marks::apply_field(
            tx, uid, change.head.code_digest.as_deref().ok_or(Error::InvalidQuery)?, selection,
        );
    }
    if let Some(value) = fields.get(&Field::Core) {
        use serde::Deserialize as _;
        let core = Core::deserialize(value).map_err(|_| Error::InvalidQuery)?;
        if core.kind == 3
            && (core.text.contains(['/', '\\', '\0']) || core.text.chars().count() > 255)
            || records::item_kind(tx, uid)?
                .is_some_and(|kind| kind != core.kind && (kind >= 3 || core.kind >= 3))
        {
            return Err(Error::InvalidQuery);
        }
        records::put_item(
            tx,
            uid,
            records::ReceivedItem {
                kind: core.kind,
                text: &core.text,
                ts: core.ts,
                pinned: 0,
                paste_count: core.paste_count,
                category_id: None,
                category_changed: false,
                favorite_changed: false,
                source_app_id: None,
            },
            at,
        )?;
    }
    let category = fields
        .get(&Field::ItemCategory)
        .map(|value| {
            value["category_uid"]
                .as_str()
                .map(|key| {
                    records::category_id(tx, key)?
                        .flatten()
                        .ok_or(Error::InvalidQuery)
                })
                .transpose()
        })
        .transpose()?;
    let favorite = fields
        .get(&Field::Favorite)
        .and_then(|value| value["pinned"].as_i64());
    let source = fields
        .get(&Field::Source)
        .map(|value| {
            value["name"]
                .as_str()
                .map(|name| {
                    Db::source_app_upsert_at(tx, name, "", false).ok_or(Error::InvalidQuery)
                })
                .transpose()
        })
        .transpose()?;
    if category.is_some() || favorite.is_some() || source.is_some() {
        records::patch_v2_item(tx, uid, category, favorite, source, at)?;
    }
    if let Some(icon) = fields.get(&Field::SourceIcon)
        && source != Some(None)
    {
        source_icon::apply(tx, root, uid, icon["icon"].as_str())?;
    }
    Ok(())
}
