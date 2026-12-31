use super::{db, load_config};
use crate::db::sync::SyncDbExt as _;

pub(crate) const DAV_PANEL_LIMIT: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DavRows {
    pub count: usize,
    pub rows: Vec<DavRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DavRow {
    pub entity: String,
    pub uid: String,
    pub deleted: bool,
    pub preview: Option<String>,
    pub changes: Vec<DavChange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DavChange {
    pub field: String,
    pub action: String,
    pub device: Option<String>,
}

impl DavRow {
    pub(crate) fn new(entity: String, uid: String, op: &str) -> Self {
        Self { entity, uid, deleted: op == "del", preview: None, changes: Vec::new() }
    }

    pub(crate) fn applied(change: &crate::sync_v2::Change) -> rusqlite::Result<Option<Self>> {
        use crate::sync_v2::{Field, Op, receive::enum_name};
        let head = &change.head;
        let entity = enum_name(&head.entity)?;
        let mut row = Self::new(entity.clone(), head.uid.clone(), if head.op == Op::Del { "del" } else { "put" });
        let device = Some(head.origin_device.clone());
        if row.deleted {
            let field = if entity == "item" { "item.core".into() } else { format!("{entity}.body") };
            row.changes.push(DavChange { field, action: "delete".into(), device });
        } else {
            for (&field, value) in &change.fields {
                let cleared = match field {
                    Field::CodeMark => value["mode"] == "auto",
                    Field::ItemCategory => value["category_uid"].is_null(),
                    Field::Source => value["name"].is_null(),
                    Field::SourceIcon => value["icon"].is_null(),
                    Field::Favorite => value["pinned"] == 0,
                    _ => false,
                };
                let action = if cleared { "delete" } else if head.parent.is_none() { "add" } else { "edit" };
                row.changes.push(DavChange { field: enum_name(&field)?, action: action.into(), device: device.clone() });
            }
        }
        Ok((!row.changes.is_empty()).then_some(row))
    }
}

pub(crate) fn card_entity(entity: &str) -> bool {
    matches!(entity, "item" | "note" | "image" | "top" | "paste")
}

/// 纸签只读本机登记目录的水位和已提交回执。
pub fn dav_panel_rows() -> (DavRows, DavRows, Option<u64>) {
    let Ok(config) = load_config(&clip_store::paths::data_dir()) else {
        return Default::default();
    };
    db::with(|db| -> rusqlite::Result<_> {
        let (target, _, device, direction) = db.dav_sync_state(&config.namespace)?;
        let mut outgoing = DavRows::default();
        if direction != "pull" {
            let (count, cards) = db::sync_v2::log::pending_dav_details(db.connection(), &config.namespace, &device, DAV_PANEL_LIMIT as i64)?;
            outgoing.count=count;
            outgoing.rows = cards.into_iter().map(|card| {
                let mut row = DavRow::new("item".into(), card.uid, "put");
                row.changes = card.changes.into_iter().map(|(field, action)| DavChange {
                    field, action, device: None,
                }).collect();
                row
            }).collect();
        }
        let (revision, mut incoming) = crate::sync_activity::dav_pull_snapshot(target);
        let privacy = clip_store::privacy::policy();
        let mut cards: Vec<_> = outgoing.rows.iter_mut().chain(&mut incoming.rows)
            .filter(|row| card_entity(&row.entity))
            .collect();
        let ids = serde_json::to_string(&cards.iter().map(|r| &r.uid).collect::<Vec<_>>())
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut lookup = db.connection().prepare_cached(
            "SELECT j.key,CASE WHEN i.kind=3 AND i.preview='' THEN i.text ELSE i.preview END,i.text
             FROM json_each(?1) j JOIN item i ON i.uid=j.value")?;
        let mut rows = lookup.query([ids])?;
        while let Some(row) = rows.next()? {
            let summary: String = row.get(1)?;
            let text = row.get_ref(2)?.as_str().unwrap_or_default();
            if !summary.is_empty() {
                cards[row.get::<_, i64>(0)? as usize].preview = Some(if privacy.hides(true) && privacy.matches(text) {
                    clip_store::privacy::mask(&summary)
                } else { summary });
            }
        }
        Ok((outgoing, incoming, revision))
    }).and_then(Result::ok).unwrap_or_default()
}

pub fn dismiss_dav_pull(revision: u64) {
    crate::sync_activity::dismiss_dav_pull(revision);
}
