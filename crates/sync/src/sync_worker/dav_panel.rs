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
}

impl DavRow {
    pub(crate) fn new(entity: String, uid: String, op: &str) -> Self {
        Self { entity, uid, deleted: op == "del", preview: None }
    }
}

/// 纸签只读本机登记目录的水位和已提交回执。
pub fn dav_panel_rows() -> (DavRows, DavRows) {
    let Ok(config) = load_config(&clip_store::paths::data_dir()) else {
        return Default::default();
    };
    db::with(|db| -> rusqlite::Result<_> {
        let (target, after, _, direction) = db.dav_sync_state(&config.namespace)?;
        let mut outgoing = DavRows::default();
        if direction != "pull" {
            let (count, rows) = db::sync_records::dav_pending_rows(db.connection(), after, DAV_PANEL_LIMIT)?;
            outgoing = DavRows {
                count,
                rows: rows.into_iter().map(|(entity, uid, op)| DavRow::new(entity, uid, &op)).collect(),
            };
        }
        let mut incoming = crate::sync_activity::dav_pull_rows(target);
        let privacy = clip_store::privacy::policy();
        let mut lookup = db.connection().prepare_cached(
            "SELECT preview, text FROM item WHERE uid = COALESCE(
                (SELECT local_uid FROM sync_card_alias WHERE remote_uid = ?1), ?1)",
        )?;
        for row in outgoing.rows.iter_mut().chain(&mut incoming.rows) {
            if !matches!(row.entity.as_str(), "item" | "note" | "image" | "top" | "paste" | "code_mark") {
                continue;
            }
            if let Ok(preview) = lookup.query_row([&row.uid], |result| {
                let summary: String = result.get(0)?;
                let text = result.get_ref(1)?.as_str().unwrap_or_default();
                Ok(if privacy.hides(true) && privacy.matches(text) {
                    clip_store::privacy::mask(&summary)
                } else { summary })
            }) {
                row.preview = (!preview.is_empty()).then_some(preview);
            }
        }
        Ok((outgoing, incoming))
    }).and_then(Result::ok).unwrap_or_default()
}
