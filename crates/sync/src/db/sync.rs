//! 同步 v6：在写入事务内固定对应版本的载荷，不记录本机路径或凭据。

use rusqlite::{OptionalExtension, Result};
use serde::{Deserialize, Serialize};

pub mod incoming;

/// 纸签只取最近十条 WebDAV 日志，不触发网络请求。
pub fn recent_dav_log() -> Vec<(i64, String, String)> {
    clip_store::db::with(|db| -> Result<_> {
        db.connection().prepare(
            "SELECT at, level, text FROM sync_log ORDER BY id DESC LIMIT 10"
        )?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect()
    }).and_then(Result::ok).unwrap_or_default()
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub seq: i64,
    pub change_id: String,
    pub origin_device: String,
    pub origin_seq: i64,
    pub parent_change_id: Option<String>,
    pub entity: String,
    pub uid: String,
    pub op: String,
    pub rev: i64,
    pub at: i64,
    pub payload: String,
}

pub enum JournalRow {
    Change(Change),
    OverLimit,
}

use clip_store::db::journal::{MAX_ICON_BYTES, head_filter};
use clip_store::db::now_ms;
use clip_store::db::{Db, sync_records as records};

pub struct ConflictPreview {
    pub id: i64,
    pub entity: String,
    pub local_rev: i64,
    pub remote_rev: i64,
    pub local: Option<String>,
    pub remote: Option<String>,
    pub local_deleted: bool,
    pub remote_deleted: bool,
    pub can_resolve: bool,
    pub can_keep_both: bool,
    pub child_conflict: bool,
    pub local_files: Option<u32>,
    pub remote_files: Option<u32>,
    pub picture_card: bool,
    pub local_favorite: Option<bool>,
    pub remote_favorite: Option<bool>,
}

/// 应用端同步操作，复用存储库的写连接。
pub trait SyncDbExt {
    fn set_attachment_scope(&self, enabled: bool) -> Result<()>;
    fn set_notes_scope(&self, enabled: bool) -> Result<()>;
    fn set_pins_scope(&self, enabled: bool) -> Result<()>;
    fn set_source_scope(&self, scope: &clip_store::settings::SyncSettings) -> Result<()>;
    fn save_publish_scope(
        &self,
        scope: &clip_store::settings::SyncSettings,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String>;
    fn can_publish_attachments(&self) -> Result<bool>;
    fn mark_settings_scope_boundary(&self) -> Result<()>;
    fn journal_settings(
        &mut self,
        before: &clip_store::settings::Settings,
        after: &clip_store::settings::Settings,
        seed: bool,
    ) -> Result<()>;
    fn overlay_sync_settings(&self, settings: &mut clip_store::settings::Settings) -> Result<()>;
    fn next_sync_conflict(&self, after: i64) -> Result<Option<ConflictPreview>>;
    fn conflict_rows(&self, card: Option<&str>) -> Result<Vec<(i64, String)>>;
    fn conflict_review(&self, id: i64) -> Result<Option<ConflictPreview>>;
    fn pending_sync_conflicts(&self) -> Result<u64>;
    fn next_sync_change(&self, after: i64, max_payload: usize) -> Result<Option<JournalRow>>;
    fn read_sync_change(
        &self,
        after: i64,
        max_payload: usize,
        exclude_files: bool,
    ) -> Result<Option<JournalRow>>;
    fn matches_sync_history(&self, changes: &[Change]) -> Result<bool>;
    fn lan_peers(&self) -> Result<Vec<crate::sync_lan_service::Peer>>;
    fn register_lan_peer(
        &mut self,
        uid: &str,
        name: &str,
        addr: &str,
        key: &str,
        stream: &str,
    ) -> Result<()>;
    fn lan_trust(&self, uid: &str) -> Result<(i64, String, String, String, i64)>;
    fn valid_lan_cursor(&self, seq: i64) -> Result<bool>;
    fn finish_lan_round(&self, id: i64) -> Result<()>;
    fn local_sync_stream(&self) -> Result<String>;
    fn set_lan_peer_enabled(&self, uid: &str, enabled: bool) -> Result<bool>;
    fn mark_lan_presence(
        &self,
        uid: &str,
        probing_since: i64,
        status: &str,
        ping: Option<i64>,
    ) -> Result<()>;
    fn lan_ping_key(&self, uid: &str) -> Result<String>;
    fn remove_lan_peer(&mut self, uid: &str) -> Result<bool>;
    fn dav_sync_state(&self, root: &str) -> Result<(i64, i64, String, String)>;
    fn select_dav_root(
        &mut self,
        root: &str,
        save_credentials: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<()>;
    fn last_dav_round(&self, target: i64) -> Result<Option<String>>;
    fn dav_badge(&self, target: i64) -> Result<Option<crate::sync_activity::DavBadge>>;
    fn dav_cache_sources(&self, wire_bytes: usize, id: &str) -> Result<Vec<(String, i64)>>;
    fn plan_dav_object(
        &mut self,
        target: i64,
        id: &str,
        hash: &str,
        bytes: u64,
        size: clip_store::settings::SyncChunkSize,
    ) -> Result<()>;
    fn dav_object_state(
        &self,
        target: i64,
        hash: &str,
        size: usize,
        state: &str,
        error: Option<&str>,
    ) -> Result<()>;
    fn verified_dav_chunk(
        &self,
        target: i64,
        hash: &str,
        id: &str,
        size: usize,
        index: u32,
        limit: usize,
    ) -> Result<bool>;
    fn dav_chunk_state(
        &self,
        target: i64,
        hash: &str,
        size: usize,
        index: u32,
        state: &str,
        error: Option<&str>,
    ) -> Result<()>;
    fn dav_log(&self, level: &str, text: &str) -> Result<()>;
    fn begin_dav_round(&mut self, target: i64, direction: &str) -> Result<i64>;
    fn finish_dav_round(&self, id: i64, retry: bool) -> Result<()>;
    fn dav_pull_target(&self, root: &str, sender: &str) -> Result<i64>;
    fn confirm_sync_push(&self, target: i64, seq: i64) -> Result<bool>;
    fn start_sync_journal(&mut self) -> Result<()>;
}

mod conflicts;
mod journal;
pub(crate) use journal::prepare_manual_cards;
mod peers;
mod scope;
#[cfg(test)]
mod tests;
mod webdav;

impl SyncDbExt for Db {
    fn set_attachment_scope(&self, enabled: bool) -> Result<()> {
        scope::set_attachment_scope(self, enabled)
    }

    fn set_notes_scope(&self, enabled: bool) -> Result<()> {
        scope::set_notes_scope(self, enabled)
    }

    fn set_pins_scope(&self, enabled: bool) -> Result<()> {
        scope::set_pins_scope(self, enabled)
    }

    fn set_source_scope(&self, scope: &clip_store::settings::SyncSettings) -> Result<()> {
        scope::set_source_scope(self, scope)
    }

    fn save_publish_scope(
        &self,
        scope: &clip_store::settings::SyncSettings,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        scope::save_publish_scope(self, scope, save)
    }

    fn can_publish_attachments(&self) -> Result<bool> {
        scope::can_publish_attachments(self)
    }

    fn mark_settings_scope_boundary(&self) -> Result<()> {
        scope::mark_settings_scope_boundary(self)
    }

    fn journal_settings(
        &mut self,
        before: &clip_store::settings::Settings,
        after: &clip_store::settings::Settings,
        seed: bool,
    ) -> Result<()> {
        scope::journal_settings(self, before, after, seed)
    }

    fn overlay_sync_settings(&self, settings: &mut clip_store::settings::Settings) -> Result<()> {
        scope::overlay_sync_settings(self, settings)
    }

    fn next_sync_conflict(&self, after: i64) -> Result<Option<ConflictPreview>> {
        conflicts::next_sync_conflict(self, after)
    }

    fn conflict_rows(&self, card: Option<&str>) -> Result<Vec<(i64, String)>> {
        conflicts::conflict_rows(self, card)
    }

    fn conflict_review(&self, id: i64) -> Result<Option<ConflictPreview>> {
        conflicts::conflict_review(self, id)
    }

    fn pending_sync_conflicts(&self) -> Result<u64> {
        conflicts::pending_sync_conflicts(self)
    }

    fn next_sync_change(&self, after: i64, max_payload: usize) -> Result<Option<JournalRow>> {
        journal::next_sync_change(self, after, max_payload)
    }

    fn read_sync_change(
        &self,
        after: i64,
        max_payload: usize,
        exclude_files: bool,
    ) -> Result<Option<JournalRow>> {
        journal::read_sync_change(self, after, max_payload, exclude_files)
    }

    fn matches_sync_history(&self, changes: &[Change]) -> Result<bool> {
        journal::matches_sync_history(self, changes)
    }

    fn start_sync_journal(&mut self) -> Result<()> {
        journal::start_sync_journal(self)
    }

    fn lan_peers(&self) -> Result<Vec<crate::sync_lan_service::Peer>> {
        peers::lan_peers(self)
    }

    fn register_lan_peer(
        &mut self,
        uid: &str,
        name: &str,
        addr: &str,
        key: &str,
        stream: &str,
    ) -> Result<()> {
        peers::register_lan_peer(self, uid, name, addr, key, stream)
    }

    fn lan_trust(&self, uid: &str) -> Result<(i64, String, String, String, i64)> {
        peers::lan_trust(self, uid)
    }

    fn valid_lan_cursor(&self, seq: i64) -> Result<bool> {
        peers::valid_lan_cursor(self, seq)
    }

    fn finish_lan_round(&self, id: i64) -> Result<()> {
        peers::finish_lan_round(self, id)
    }

    fn local_sync_stream(&self) -> Result<String> {
        peers::local_sync_stream(self)
    }

    fn set_lan_peer_enabled(&self, uid: &str, enabled: bool) -> Result<bool> {
        peers::set_lan_peer_enabled(self, uid, enabled)
    }

    fn mark_lan_presence(
        &self,
        uid: &str,
        probing_since: i64,
        status: &str,
        ping: Option<i64>,
    ) -> Result<()> {
        peers::mark_lan_presence(self, uid, probing_since, status, ping)
    }

    fn lan_ping_key(&self, uid: &str) -> Result<String> {
        peers::lan_ping_key(self, uid)
    }

    fn remove_lan_peer(&mut self, uid: &str) -> Result<bool> {
        peers::remove_lan_peer(self, uid)
    }

    fn dav_sync_state(&self, root: &str) -> Result<(i64, i64, String, String)> {
        webdav::dav_sync_state(self, root)
    }

    fn select_dav_root(
        &mut self,
        root: &str,
        save_credentials: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<()> {
        webdav::select_dav_root(self, root, save_credentials)
    }

    fn last_dav_round(&self, target: i64) -> Result<Option<String>> {
        webdav::last_dav_round(self, target)
    }

    fn dav_badge(&self, target: i64) -> Result<Option<crate::sync_activity::DavBadge>> {
        webdav::dav_badge(self, target)
    }

    fn dav_cache_sources(&self, wire_bytes: usize, id: &str) -> Result<Vec<(String, i64)>> {
        webdav::dav_cache_sources(self, wire_bytes, id)
    }

    fn plan_dav_object(
        &mut self,
        target: i64,
        id: &str,
        hash: &str,
        bytes: u64,
        size: clip_store::settings::SyncChunkSize,
    ) -> Result<()> {
        webdav::plan_dav_object(self, target, id, hash, bytes, size)
    }

    fn dav_object_state(
        &self,
        target: i64,
        hash: &str,
        size: usize,
        state: &str,
        error: Option<&str>,
    ) -> Result<()> {
        webdav::dav_object_state(self, target, hash, size, state, error)
    }

    fn verified_dav_chunk(
        &self,
        target: i64,
        hash: &str,
        id: &str,
        size: usize,
        index: u32,
        limit: usize,
    ) -> Result<bool> {
        webdav::verified_dav_chunk(self, target, hash, id, size, index, limit)
    }

    fn dav_chunk_state(
        &self,
        target: i64,
        hash: &str,
        size: usize,
        index: u32,
        state: &str,
        error: Option<&str>,
    ) -> Result<()> {
        webdav::dav_chunk_state(self, target, hash, size, index, state, error)
    }

    fn dav_log(&self, level: &str, text: &str) -> Result<()> {
        webdav::dav_log(self, level, text)
    }

    fn begin_dav_round(&mut self, target: i64, direction: &str) -> Result<i64> {
        webdav::begin_dav_round(self, target, direction)
    }

    fn finish_dav_round(&self, id: i64, retry: bool) -> Result<()> {
        webdav::finish_dav_round(self, id, retry)
    }

    fn dav_pull_target(&self, root: &str, sender: &str) -> Result<i64> {
        webdav::dav_pull_target(self, root, sender)
    }

    fn confirm_sync_push(&self, target: i64, seq: i64) -> Result<bool> {
        webdav::confirm_sync_push(self, target, seq)
    }
}

/// 在写连接的安装事务内恢复未走完的同步操作。
pub fn recover(tx: &rusqlite::Transaction<'_>, root: &std::path::Path) -> rusqlite::Result<()> {
    incoming::recover_card_resolutions(tx, root)?;
    incoming::recover_imported_pictures(tx)
}

pub fn stage_settings(
    db: &Db,
    before: &clip_store::settings::Settings,
    after: &clip_store::settings::Settings,
) -> Result<bool> {
    scope::stage_settings(db, before, after)
}

pub fn flush_settings(db: &Db, force: bool) -> Result<Option<std::time::Duration>> {
    scope::flush_settings(db, force)
}

/// 按本机设置启用同步日志并写入初始快照。
pub(crate) fn prepare_sync_journal(db: &mut Db) -> rusqlite::Result<()> {
    let (settings, warning) = clip_store::settings::read_settings_file();
    if warning.is_some() {
        // 无法确认范围时不启用或重建同步日志。
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.set_source_scope(&settings.sync)?;
    db.start_sync_journal()?;
    scope::flush_settings(db, false)?;
    db.journal_settings(&clip_store::settings::Settings::default(), &settings, true)
}
