use std::collections::BTreeMap;

use clip_store::{db, db::device_scope::Groups, settings::SyncChunkSize};

use super::{Change, ChangeBatchV2, Header};
use crate::sync_dav::LogError;

/// 从本机 v2 日志读取一批带字段掩码的出站变更。
pub(crate) fn outgoing(
    conn: &rusqlite::Connection,
    after: i64,
    groups: Groups,
    size: SyncChunkSize,
    through: Option<i64>,
    dav: bool,
    code_marks: bool,
) -> Result<Option<ChangeBatchV2>, LogError> {
    let sql = LogError::Database;
    let mut last = after;
    let mut changes = Vec::new();
    let mut bytes = 96;
    for _ in 0..256 {
        let Some((seq, raw)) = db::sync_v2::log::next(conn, last).map_err(sql)? else {
            break;
        };
        if through.is_some_and(|end| seq > end) {
            break;
        }
        if seq != last + 1 {
            return Err(LogError::Diverged);
        }
        let head: Header = serde_json::from_str(&raw).map_err(|_| LogError::Diverged)?;
        let mut fields = BTreeMap::new();
        for (family, raw) in db::sync_v2::log::fields(conn, &head.id).map_err(sql)? {
            fields.insert(
                serde_json::from_value(serde_json::Value::String(family))
                    .map_err(|_| LogError::Diverged)?,
                serde_json::from_str(&raw).map_err(|_| LogError::Diverged)?,
            );
        }
        let picture = db::sync_records::item_kind(conn, &head.uid).map_err(sql)? == Some(3);
        let mut scope = groups;
        if dav && db::sync_v2::manual::is_selected_change(conn, &head.id).map_err(sql)? {
            scope.attachments = true;
        }
        let change = Change { head, fields }
            .for_send(scope, picture, |_, _| true)
            .map_err(|_| LogError::Diverged)?;
        let change = if !dav && !code_marks && change.head.code_digest.is_some() {
            super::code_mark::legacy_placeholder(change)
        } else { change };
        bytes += serde_json::to_vec(&change)
            .map_err(|_| LogError::Diverged)?
            .len()
            + 1;
        if bytes > crate::sync_batch::wire_limit(size) - crate::sync_crypto::OVERHEAD {
            if changes.is_empty() {
                return Err(LogError::Dav(crate::sync_dav::Error::Limit));
            }
            break;
        }
        changes.push(change);
        last = seq;
    }
    if changes.is_empty() {
        return Ok(None);
    }
    ChangeBatchV2::new(after, changes)
        .map(Some)
        .map_err(|_| LogError::Diverged)
}
