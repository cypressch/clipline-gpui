//! 同步 v6：在写入事务内固定对应版本的载荷，不记录本机路径或凭据。

use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};

pub(crate) mod incoming;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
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

pub(crate) enum JournalRow {
    Change(Change),
    OverLimit,
}

use clip_store::db::Db;
use clip_store::db::journal::ATTACHMENTS_ON;
use clip_store::db::journal::JOURNAL_ACTIVE;
use clip_store::db::journal::MAX_ICON_BYTES;
use clip_store::db::journal::NOTES_ON;
use clip_store::db::journal::PINS_ON;
use clip_store::db::journal::SEED_NOTES;
use clip_store::db::journal::SEED_PINS;
use clip_store::db::journal::SOURCE_ON;
use clip_store::db::journal::item_snapshot;
use clip_store::db::journal::snapshot;
use clip_store::db::journal::{ENTITIES, head_filter};
use clip_store::db::now_ms;

pub(crate) struct ConflictPreview {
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

fn notes_scope_enabled(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT {NOTES_ON}"), [], |row| row.get(0))
}

/// 应用端同步操作，复用存储库的写连接。
pub(crate) trait SyncDbExt {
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
    fn pending_sync_conflicts(&self) -> Result<u64>;
    fn next_sync_change(&self, after: i64, max_payload: usize) -> Result<Option<JournalRow>>;
    fn read_sync_change(
        &self,
        after: i64,
        max_payload: usize,
        exclude_files: bool,
    ) -> Result<Option<JournalRow>>;
    fn matches_sync_history(&self, changes: &[Change]) -> Result<bool>;
    fn lan_peers(&self) -> Result<Vec<crate::storage::sync_lan_service::Peer>>;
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
    fn dav_card_seq(&self, id: u64) -> Result<i64>;
    fn dav_sync_state(&self, root: &str) -> Result<(i64, i64, String, String)>;
    fn select_dav_root(
        &mut self,
        root: &str,
        save_credentials: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<()>;
    fn last_dav_round(&self, target: i64) -> Result<Option<String>>;
    fn dav_badge(&self, target: i64) -> Result<Option<crate::storage::sync_activity::DavBadge>>;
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

impl SyncDbExt for Db {
    fn set_attachment_scope(&self, enabled: bool) -> Result<()> {
        if enabled {
            self.connection()
                .execute("DELETE FROM meta WHERE key = 'sync_attachments_off'", [])?;
        } else {
            self.connection()
                .execute_batch(&format!(
                    "SAVEPOINT attachment_scope;
                 INSERT OR IGNORE INTO meta VALUES('sync_attachments_off', '1', 0);
                 INSERT OR IGNORE INTO meta(key, value, updated_at)
                 SELECT 'sync_private_attachment:' || uid, '1', 0 FROM item
                 WHERE kind = 3 AND NOT ({JOURNAL_ACTIVE});
                 RELEASE attachment_scope;"
                ))
                .inspect_err(|_| {
                    let _ = self
                        .connection()
                        .execute_batch("ROLLBACK TO attachment_scope; RELEASE attachment_scope;");
                })?;
        }
        Ok(())
    }

    fn set_notes_scope(&self, enabled: bool) -> Result<()> {
        if enabled {
            self.connection().execute(
                "DELETE FROM meta WHERE key = 'sync_notes_categories_off'",
                [],
            )?;
        } else {
            self.connection().execute_batch("INSERT OR IGNORE INTO meta VALUES
                ('sync_notes_categories_off', '1', 0), ('sync_notes_categories_skip_seed', '1', 0);")?;
        }
        Ok(())
    }

    fn set_pins_scope(&self, enabled: bool) -> Result<()> {
        if enabled {
            self.connection()
                .execute("DELETE FROM meta WHERE key = 'sync_pins_favorites_off'", [])?;
        } else {
            self.connection().execute_batch(
                "INSERT OR IGNORE INTO meta VALUES
                ('sync_pins_favorites_off', '1', 0), ('sync_pins_favorites_skip_seed', '1', 0);",
            )?;
        }
        Ok(())
    }

    fn set_source_scope(&self, scope: &clip_store::settings::SyncSettings) -> Result<()> {
        self.connection().execute(
            "INSERT INTO meta(key, value, updated_at)
            VALUES ('sync_publish_source', ?1, 0), ('sync_publish_source_icons', ?2, 0)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (
                i64::from(scope.publish_source),
                i64::from(scope.publish_source_icons),
            ),
        )?;
        Ok(())
    }

    fn save_publish_scope(
        &self,
        scope: &clip_store::settings::SyncSettings,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let scope_error = |err| format!("保存同步范围失败：{err}");
        let tx = self
            .connection()
            .unchecked_transaction()
            .map_err(scope_error)?;
        self.set_attachment_scope(scope.publish_attachments)
            .map_err(scope_error)?;
        self.set_notes_scope(scope.publish_notes_categories)
            .map_err(scope_error)?;
        self.set_pins_scope(scope.publish_pins_favorites)
            .map_err(scope_error)?;
        self.set_source_scope(scope).map_err(scope_error)?;
        save()?;
        tx.commit().map_err(scope_error)
    }

    fn can_publish_attachments(&self) -> Result<bool> {
        self.connection()
            .query_row(&format!("SELECT {ATTACHMENTS_ON}"), [], |row| row.get(0))
    }

    /// 保留同步日志的父版本，但不在重新开启时应用已经收到的旧设置。
    fn mark_settings_scope_boundary(&self) -> Result<()> {
        self.connection().execute(
            "INSERT INTO meta(key, value, updated_at)
             VALUES('sync_settings_scope_boundary', (SELECT COALESCE(MAX(seq), 0) FROM sync_change), 0)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )?;
        Ok(())
    }

    /// 默认值不发布首版，避免一台新设备仅凭默认配置就制造分叉。
    fn journal_settings(
        &mut self,
        before: &clip_store::settings::Settings,
        after: &clip_store::settings::Settings,
        seed: bool,
    ) -> Result<()> {
        use crate::storage::sync_settings::Setting;
        if !before.sync.sync_allowed_settings || !after.sync.sync_allowed_settings {
            return Ok(());
        }
        let tx = self.connection().unchecked_transaction()?;
        if seed
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_settings_scope_boundary')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(());
        }
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_journal_active' AND value = '1')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        for (old, value) in Setting::snapshot(before)
            .into_iter()
            .zip(Setting::snapshot(after))
        {
            if old == value || !value.valid() {
                continue;
            }
            let key = value.key();
            let payload = serde_json::to_string(&value)
                .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
            tx.execute(
                "WITH head AS (SELECT change_id, rev, COALESCE(CASE WHEN payload ->> '$.other_parent' IS NOT NULL
                       THEN payload ->> '$.value' END, payload) AS value
                     FROM sync_change WHERE entity = 'setting' AND uid = ?1 ORDER BY seq DESC LIMIT 1),
                 next AS (SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0) + 1 AS seq,
                                 (SELECT value FROM meta WHERE key = 'device_id') AS device)
                 INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
                 SELECT seq, device || ':' || seq, device, seq, (SELECT change_id FROM head), 'setting', ?1, 'put',
                        COALESCE((SELECT rev FROM head), 0) + 1, ?3, ?2 FROM next
                 WHERE NOT EXISTS(SELECT 1 FROM head WHERE ?4 OR value = ?2)",
                rusqlite::params![key, payload, now_ms(), seed],
            )?;
        }
        tx.commit()
    }

    fn overlay_sync_settings(&self, settings: &mut clip_store::settings::Settings) -> Result<()> {
        use crate::storage::sync_settings::{Setting, parse};
        let mut head = self.connection().prepare_cached(
            "SELECT COALESCE(CASE WHEN payload ->> '$.other_parent' IS NOT NULL THEN payload ->> '$.value' END, payload)
             FROM sync_change WHERE entity = 'setting' AND uid = ?1
                AND seq > COALESCE((SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'sync_settings_scope_boundary'), 0)
             ORDER BY seq DESC LIMIT 1",
        )?;
        if !settings.sync.sync_allowed_settings {
            return Ok(());
        }
        for current in Setting::snapshot(settings) {
            let raw: Option<String> = head
                .query_row([current.key()], |row| row.get(0))
                .optional()?;
            if let Some(value) = raw.and_then(|raw| parse(current.key(), &raw)) {
                value.apply(settings);
            }
        }
        Ok(())
    }

    /// 每次只读一张冲突票，限制正文长度，不加载文件或凭据。
    fn next_sync_conflict(&self, after: i64) -> Result<Option<ConflictPreview>> {
        let head = head_filter("item", "entry.uid");
        let image_head = head_filter("image", "entry.uid");
        self.connection().query_row(
            &format!("WITH entry AS (
                SELECT *, local_json -> '$.payload' AS lhs,
                    CASE WHEN (remote_json ->> '$.payload') ->> '$.other_parent' IS NOT NULL
                         THEN (remote_json ->> '$.payload') ->> '$.value'
                         ELSE remote_json ->> '$.payload' END AS rhs
                FROM sync_conflict WHERE resolved_at IS NULL AND id > ?1 ORDER BY id LIMIT 1
             ) SELECT id, entity, local_rev, remote_rev,
               substr(COALESCE(CASE WHEN entity = 'setting' THEN lhs ->> '$.field' || ': ' || (lhs -> '$.value') END, lhs ->> '$.image_uid', lhs ->> '$.sha256', lhs ->> '$.body', lhs ->> '$.name', lhs ->> '$.text'), 1, 321),
               substr(COALESCE(CASE WHEN entity = 'setting' THEN rhs ->> '$.field' || ': ' || (rhs -> '$.value') END, rhs ->> '$.image_uid', rhs ->> '$.sha256', rhs ->> '$.body', rhs ->> '$.name', rhs ->> '$.text'), 1, 321),
               lhs IS 'null', remote_json ->> '$.op' IS 'del',
               COALESCE((entity = 'setting') OR (entity IN ('note', 'top') AND (
                   (json_type(lhs) = 'object' AND (json_type(rhs) = 'object' OR rhs IS 'null')) OR
                   (lhs IS 'null' AND json_type(rhs) = 'object'))) OR
                 (entity = 'item' AND (
                    (lhs ->> '$.kind' IN (0, 1, 2, 4) AND rhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                    (lhs IS 'null' AND rhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                    (rhs IS 'null' AND lhs ->> '$.kind' IN (0, 1, 2, 4)) OR
                    ((lhs ->> '$.kind' IS 3 OR rhs ->> '$.kind' IS 3)
                     AND (lhs IS 'null' OR lhs ->> '$.kind' IS 3)
                     AND (rhs IS 'null' OR rhs ->> '$.kind' IS 3)
                     AND EXISTS(SELECT 1 FROM sync_change AS ch WHERE entity = 'image' AND {image_head})
                     AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'image' AND uid = entry.uid AND resolved_at IS NULL)))) OR
                 (entity = 'asset' AND (
                    (lhs ->> '$.kind' IN (1, 2) AND (lhs ->> '$.kind' IS rhs ->> '$.kind' OR rhs IS 'null')) OR
                    (lhs IS 'null' AND rhs ->> '$.kind' IN (1, 2)))) OR
                 (entity = 'image' AND (
                    (lhs ->> '$.image_uid' IS NOT NULL AND (rhs ->> '$.image_uid' IS NOT NULL OR rhs IS 'null')) OR
                    (lhs IS 'null' AND rhs ->> '$.image_uid' IS NOT NULL))), 0)
               AND (local_json ->> '$.change_id') IS (
                   SELECT change_id FROM sync_change AS ch WHERE entity = entry.entity
                     AND CASE WHEN entry.entity IN ('item', 'image', 'note', 'top', 'paste') THEN {head} ELSE ch.uid = entry.uid END
                     ORDER BY seq DESC LIMIT 1),
               COALESCE(entity = 'item' AND lhs ->> '$.kind' BETWEEN 0 AND 2 AND rhs ->> '$.kind' BETWEEN 0 AND 2, 0),
               entity = 'item' AND EXISTS(SELECT 1 FROM sync_conflict child WHERE child.uid = entry.uid
                   AND child.resolved_at IS NULL AND child.entity IN ('note', 'top', 'image', 'files')),
               CASE WHEN json_type(lhs, '$.files') = 'array' THEN json_array_length(lhs, '$.files') END,
               CASE WHEN json_type(rhs, '$.files') = 'array' THEN json_array_length(rhs, '$.files') END,
               entity = 'item' AND (lhs ->> '$.kind' IS 3 OR rhs ->> '$.kind' IS 3),
               CASE WHEN entity = 'item' THEN lhs ->> '$.pinned' END,
               CASE WHEN entity = 'item' THEN rhs ->> '$.pinned' END
             FROM entry"),
            [after],
            |row| Ok(ConflictPreview {
                id: row.get(0)?, entity: row.get(1)?, local_rev: row.get(2)?, remote_rev: row.get(3)?,
                local: row.get(4)?, remote: row.get(5)?, local_deleted: row.get(6)?, remote_deleted: row.get(7)?,
                can_resolve: row.get(8)?, can_keep_both: row.get(9)?, child_conflict: row.get(10)?,
                local_files: row.get(11)?, remote_files: row.get(12)?, picture_card: row.get(13)?,
                local_favorite: row.get(14)?, remote_favorite: row.get(15)?,
            }),
        ).optional()
    }

    fn pending_sync_conflicts(&self) -> Result<u64> {
        self.connection().query_row(
            "SELECT count(*) FROM sync_conflict WHERE resolved_at IS NULL",
            [],
            |row| Ok(row.get::<_, i64>(0)? as u64),
        )
    }
    /// 读取下一条已固定的载荷。超限时不把载荷载入内存；旧预览无载荷的行仍报错。
    fn next_sync_change(&self, after: i64, max_payload: usize) -> Result<Option<JournalRow>> {
        self.read_sync_change(after, max_payload, false)
    }

    fn read_sync_change(
        &self,
        after: i64,
        max_payload: usize,
        exclude_files: bool,
    ) -> Result<Option<JournalRow>> {
        self.connection().query_row(
            "SELECT seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at,
                CASE WHEN octet_length(payload) <= ?2 THEN payload ELSE NULL END,
                COALESCE(octet_length(payload) > ?2, 0)
             FROM sync_change AS change WHERE seq > ?1
                AND (NOT ?3 OR change.entity NOT IN ('item', 'note', 'top', 'paste') OR (
                    NOT EXISTS (SELECT 1 FROM item WHERE uid = change.uid AND kind = 4)
                    AND NOT EXISTS (SELECT 1 FROM sync_change AS card
                        WHERE card.entity = 'item' AND card.uid = change.uid AND card.op = 'put'
                        AND CASE WHEN json_valid(card.payload) THEN
                            COALESCE(card.payload ->> '$.value', card.payload) ->> '$.kind' = 4 END)
                )) ORDER BY seq LIMIT 1",
            rusqlite::params![after, i64::try_from(max_payload).unwrap_or(i64::MAX), exclude_files],
            |r| {
                if r.get::<_, bool>(11)? { return Ok(JournalRow::OverLimit); }
                Ok(JournalRow::Change(Change {
                    seq: r.get(0)?, change_id: r.get(1)?, origin_device: r.get(2)?, origin_seq: r.get(3)?,
                    parent_change_id: r.get(4)?, entity: r.get(5)?, uid: r.get(6)?, op: r.get(7)?,
                    rev: r.get(8)?, at: r.get(9)?, payload: r.get(10)?,
                }))
            },
        ).optional()
    }

    fn matches_sync_history(&self, changes: &[Change]) -> Result<bool> {
        for expected in changes {
            let actual = self.next_sync_change(expected.seq - 1, expected.payload.len())?;
            if !matches!(actual, Some(JournalRow::Change(actual)) if actual == *expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn lan_peers(&self) -> Result<Vec<crate::storage::sync_lan_service::Peer>> {
        let mut q = self.connection().prepare("SELECT device_uid, name, COALESCE(addr, ''), enabled, last_ping, last_seen, last_sync, status, updated_at FROM sync_device WHERE kind = 'lan' ORDER BY name, id")?;
        q.query_map([], |r| {
            Ok(crate::storage::sync_lan_service::Peer {
                uid: r.get(0)?,
                name: r.get(1)?,
                addr: r.get(2)?,
                enabled: r.get(3)?,
                last_ping: r.get(4)?,
                last_seen: r.get(5)?,
                last_sync: r.get(6)?,
                status: r.get(7)?,
                probing_since: r.get(8)?,
            })
        })?
        .collect()
    }

    fn register_lan_peer(
        &mut self,
        uid: &str,
        name: &str,
        addr: &str,
        key: &str,
        stream: &str,
    ) -> Result<()> {
        let n = self.connection().execute("INSERT INTO sync_device(kind, device_uid, name, addr, pubkey, path, enabled, created_at, updated_at)
            VALUES ('lan', ?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)
            ON CONFLICT(kind, device_uid) DO UPDATE SET name = excluded.name, addr = excluded.addr, enabled = 1, updated_at = excluded.updated_at
            WHERE sync_device.pubkey = excluded.pubkey AND sync_device.path = excluded.path",
            rusqlite::params![uid, name, addr, key, stream, now_ms()])?;
        if n != 1 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(())
    }

    fn lan_trust(&self, uid: &str) -> Result<(i64, String, String, String, i64)> {
        self.connection().query_row("SELECT d.id,d.pubkey,d.path,d.addr,COALESCE(c.push_seq,0) FROM sync_device d LEFT JOIN sync_cursor c ON c.device_row=d.id WHERE d.kind='lan' AND d.device_uid=?1 AND d.enabled=1 AND d.direction='both'", [uid], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))
    }

    fn valid_lan_cursor(&self, seq: i64) -> Result<bool> {
        self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_change WHERE seq = ?1)",
            [seq],
            |r| r.get(0),
        )
    }

    fn finish_lan_round(&self, id: i64) -> Result<()> {
        self.connection().execute(
            "UPDATE sync_device SET last_sync = ?2 WHERE id = ?1 AND kind = 'lan' AND enabled = 1",
            rusqlite::params![id, now_ms()],
        )?;
        Ok(())
    }

    fn local_sync_stream(&self) -> Result<String> {
        self.connection()
            .query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| {
                r.get(0)
            })
    }

    fn set_lan_peer_enabled(&self, uid: &str, enabled: bool) -> Result<bool> {
        Ok(self.connection().execute(
            "UPDATE sync_device SET enabled = ?2,
               updated_at = CASE WHEN ?2 THEN ?3 ELSE updated_at END,
               last_ping = CASE WHEN ?2 THEN NULL ELSE last_ping END,
               status = CASE WHEN ?2 THEN 'idle' ELSE status END
             WHERE kind = 'lan' AND device_uid = ?1 AND (enabled <> ?2 OR (?2 AND status = 'offline'))",
            rusqlite::params![uid, enabled, now_ms()],
        )? == 1)
    }

    fn mark_lan_presence(
        &self,
        uid: &str,
        probing_since: i64,
        status: &str,
        ping: Option<i64>,
    ) -> Result<()> {
        self.connection().execute(
            "UPDATE sync_device SET status = ?2, last_ping = COALESCE(?3, last_ping),
               last_seen = COALESCE(?3, last_seen)
             WHERE kind = 'lan' AND device_uid = ?1 AND enabled = 1 AND updated_at = ?4",
            rusqlite::params![uid, status, ping, probing_since],
        )?;
        Ok(())
    }

    fn lan_ping_key(&self, uid: &str) -> Result<String> {
        self.connection().query_row(
            "SELECT pubkey FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND enabled = 1",
            [uid],
            |r| r.get(0),
        )
    }

    fn remove_lan_peer(&mut self, uid: &str) -> Result<bool> {
        let tx = self.connection().unchecked_transaction()?;
        tx.execute("DELETE FROM sync_cursor WHERE device_row IN (
            SELECT id FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND (enabled = 0 OR status = 'offline'))", [uid])?;
        let removed = tx.execute("DELETE FROM sync_device WHERE kind = 'lan' AND device_uid = ?1 AND (enabled = 0 OR status = 'offline')", [uid])? == 1;
        tx.commit()?;
        Ok(removed)
    }

    /// 每个云端目录和内容密钥各自保存进度，不沿用另一个目录的水位。
    fn dav_card_seq(&self, id: u64) -> Result<i64> {
        self.connection().query_row(
            &format!(
                "SELECT ch.seq FROM item i JOIN sync_change ch ON ch.entity = 'item'
               AND {} WHERE i.id = ?1 AND i.deleted_at IS NULL ORDER BY ch.seq DESC LIMIT 1",
                head_filter("item", "i.uid")
            ),
            [id as i64],
            |row| row.get(0),
        )
    }

    fn dav_sync_state(&self, root: &str) -> Result<(i64, i64, String, String)> {
        self.connection().query_row(
            "SELECT d.id, COALESCE(c.push_seq, 0), m.value, d.direction
             FROM sync_device d JOIN meta m ON m.key = 'device_id'
             LEFT JOIN sync_cursor c ON c.device_row = d.id
             WHERE d.kind = 'webdav' AND d.device_uid = ?1 AND d.enabled = 1 AND d.direction IN ('both', 'push', 'pull')",
            [root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    }

    /// 仅显式配置成功后登记目录；旧目录保留水位但不再运行。
    fn select_dav_root(
        &mut self,
        root: &str,
        save_credentials: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<()> {
        let tx = self.connection().unchecked_transaction()?;
        tx.execute("UPDATE sync_device SET enabled = 0 WHERE kind = 'webdav' AND path IS NULL AND device_uid <> ?1 AND enabled = 1", [root])?;
        tx.execute("INSERT INTO sync_device(kind, device_uid, name, enabled, created_at, updated_at)
            VALUES ('webdav', ?1, 'WebDAV', 1, ?2, ?2)
            ON CONFLICT(kind, device_uid) DO UPDATE SET enabled = 1, updated_at = excluded.updated_at",
            rusqlite::params![root, now_ms()])?;
        save_credentials().map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
        tx.commit()
    }

    fn last_dav_round(&self, target: i64) -> Result<Option<String>> {
        self.connection().query_row(
            "SELECT state FROM sync_task WHERE device_row = ?1 AND phase = 'dav-round' ORDER BY id DESC LIMIT 1",
            [target], |row| row.get(0),
        ).optional()
    }

    fn dav_badge(&self, target: i64) -> Result<Option<crate::storage::sync_activity::DavBadge>> {
        self.connection().query_row(
            "SELECT COALESCE(d.last_sync, CASE WHEN t.state = 'done' THEN t.updated_at END), t.state
             FROM sync_device d JOIN sync_task t ON t.device_row = d.id
             WHERE d.id = ?1 AND d.enabled = 1 AND t.phase = 'dav-round' ORDER BY t.id DESC LIMIT 1",
            [target], |row| {
                let last_sync: Option<i64> = row.get(0)?;
                let state: String = row.get(1)?;
                Ok(last_sync.map(|last_sync| crate::storage::sync_activity::DavBadge { last_sync, retry: state != "done" }))
            },
        ).optional().map(Option::flatten)
    }

    /// 使用诊断表将本机密文目录对应到内容哈希，不修改诊断或游标。
    fn dav_cache_sources(&self, wire_bytes: usize, id: &str) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.connection().prepare(
            "SELECT DISTINCT sha256, bytes FROM sync_object WHERE chunk_bytes=?1 AND remote_id=?2",
        )?;
        stmt.query_map(rusqlite::params![wire_bytes as i64, id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect()
    }

    /// 诊断不替代云端认证，也不推进批次水位。
    fn plan_dav_object(
        &mut self,
        target: i64,
        id: &str,
        hash: &str,
        bytes: u64,
        size: clip_store::settings::SyncChunkSize,
    ) -> Result<()> {
        use crate::storage::sync_crypto::OVERHEAD;
        use crate::storage::sync_crypto::chunk_count;
        use crate::storage::sync_crypto::chunk_payload;
        let count = chunk_count(bytes, size) as i64;
        let capacity = chunk_payload(size);
        let limit = size.wire_bytes() as i64;
        let now = now_ms();
        let tx = self.connection().unchecked_transaction()?;
        tx.execute("INSERT INTO sync_object(device_row, chunk_bytes, sha256, bytes, chunks, state, remote_id, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, 'preparing', ?6, ?7)
                    ON CONFLICT(device_row, sha256, chunk_bytes) DO UPDATE SET state='preparing', error=NULL, updated_at=?7",
                    rusqlite::params![target, limit, hash, bytes as i64, count, id, now])?;
        {
            let mut stmt = tx.prepare("INSERT OR IGNORE INTO sync_chunk(device_row, chunk_bytes, sha256, idx, bytes, updated_at)
                                       VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for index in 0..count {
                let wire = (bytes.saturating_sub(index as u64 * capacity).min(capacity)) as i64
                    + OVERHEAD as i64;
                stmt.execute(rusqlite::params![target, limit, hash, index, wire, now])?;
            }
        }
        tx.commit()
    }

    fn dav_object_state(
        &self,
        target: i64,
        hash: &str,
        size: usize,
        state: &str,
        error: Option<&str>,
    ) -> Result<()> {
        self.connection().execute(
            "UPDATE sync_object SET state=?4, error=?5, updated_at=?6
                           WHERE device_row=?1 AND sha256=?2 AND chunk_bytes=?3",
            rusqlite::params![target, hash, size as i64, state, error, now_ms()],
        )?;
        Ok(())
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
        self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_chunk c JOIN sync_object o
                USING(device_row, chunk_bytes, sha256)
             WHERE c.device_row=?1 AND c.sha256=?2 AND o.remote_id=?3 AND c.chunk_bytes=?4
               AND c.idx=?5 AND c.bytes=?6 AND c.state='verified')",
            rusqlite::params![target, hash, id, size as i64, index, limit as i64],
            |r| r.get(0),
        )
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
        self.connection().execute(
            "UPDATE sync_chunk SET state=?5, error=?6, updated_at=?7
                           WHERE device_row=?1 AND sha256=?2 AND chunk_bytes=?3 AND idx=?4",
            rusqlite::params![target, hash, size as i64, index, state, error, now_ms()],
        )?;
        Ok(())
    }

    fn dav_log(&self, level: &str, text: &str) -> Result<()> {
        self.connection().execute(
            "INSERT INTO sync_log(at, level, text) VALUES (?1, ?2, ?3)",
            rusqlite::params![now_ms(), level, text],
        )?;
        self.connection().execute("DELETE FROM sync_log WHERE id <= (SELECT id FROM sync_log ORDER BY id DESC LIMIT 1 OFFSET 512)", [])?;
        Ok(())
    }

    /// 使用同一条任务记录重试；真实上传/接收进度只从 sync_cursor 读取。
    fn begin_dav_round(&mut self, target: i64, direction: &str) -> Result<i64> {
        let tx = self.connection().unchecked_transaction()?;
        let now = now_ms();
        let task = tx.query_row(
            "SELECT id FROM sync_task WHERE device_row = ?1 AND phase = 'dav-round' ORDER BY id DESC LIMIT 1",
            [target], |r| r.get::<_, i64>(0),
        ).optional()?;
        let id = if let Some(id) = task {
            // 旧版把最后一次成功存在任务状态里；改为 running 前先保留时间。
            tx.execute("UPDATE sync_device SET last_sync = (SELECT updated_at FROM sync_task WHERE id = ?2 AND state = 'done') WHERE id = ?1 AND last_sync IS NULL", rusqlite::params![target, id])?;
            tx.execute("UPDATE sync_task SET direction = ?2, state = 'running', error = NULL, updated_at = ?3 WHERE id = ?1", rusqlite::params![id, direction, now])?;
            id
        } else {
            tx.query_row(
                "INSERT INTO sync_task(device_row, direction, phase, started_at, updated_at)
                VALUES (?1, ?2, 'dav-round', ?3, ?3) RETURNING id",
                rusqlite::params![target, direction, now],
                |r| r.get(0),
            )?
        };
        tx.execute(
            "INSERT OR IGNORE INTO sync_cursor(device_row, updated_at) VALUES (?1, ?2)",
            rusqlite::params![target, now],
        )?;
        tx.commit()?;
        Ok(id)
    }

    fn finish_dav_round(&self, id: i64, retry: bool) -> Result<()> {
        let (state, error) = if retry {
            ("todo", Some("dav-round-incomplete"))
        } else {
            ("done", None)
        };
        let now = now_ms();
        let tx = self.connection().unchecked_transaction()?;
        let changed = tx.execute("UPDATE sync_task SET state = ?2, error = ?3, updated_at = ?4 WHERE id = ?1 AND state = 'running'",
            rusqlite::params![id, state, error, now])?;
        if changed > 0 && !retry {
            tx.execute("UPDATE sync_device SET last_sync = ?2 WHERE id = (SELECT device_row FROM sync_task WHERE id = ?1)", rusqlite::params![id, now])?;
        }
        tx.commit()
    }

    fn dav_pull_target(&self, root: &str, sender: &str) -> Result<i64> {
        if !crate::storage::sync_batch::valid_device(sender) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let peer = format!("{root}:{sender}");
        self.connection().query_row(
            "INSERT INTO sync_device(kind, device_uid, name, addr, path, direction, enabled, created_at, updated_at)
             SELECT 'webdav', ?3, ?2, ?2, device_uid, 'pull', 1, ?4, ?4
             FROM sync_device WHERE kind = 'webdav' AND device_uid = ?1 AND enabled = 1 AND direction IN ('both', 'pull')
             ON CONFLICT(kind, device_uid) DO UPDATE SET updated_at = excluded.updated_at
             RETURNING id",
            rusqlite::params![root, sender, peer, now_ms()], |r| r.get(0),
        )
    }

    /// 保存已完整确认的上传水位，重复确认或旧任务回调不能让游标回退。
    fn confirm_sync_push(&self, target: i64, seq: i64) -> Result<bool> {
        let changed = self.connection().execute(
            "INSERT INTO sync_cursor(device_row, push_seq, updated_at)
             SELECT id, ?2, CAST(unixepoch('subsec') * 1000 AS INTEGER) FROM sync_device
             WHERE id = ?1 AND enabled = 1 AND direction IN ('both', 'push') AND ?2 > 0
               AND EXISTS(SELECT 1 FROM sync_change WHERE seq = ?2)
             ON CONFLICT(device_row) DO UPDATE SET push_seq = excluded.push_seq,
               updated_at = excluded.updated_at WHERE excluded.push_seq > sync_cursor.push_seq",
            [target, seq],
        )?;
        Ok(changed != 0)
    }

    /// 第一次启用时固定存量载荷，和开启增量日志在同一事务内生效。
    fn start_sync_journal(&mut self) -> Result<()> {
        let tx = self.connection().unchecked_transaction()?;
        if tx.execute(
            "INSERT INTO meta(key, value, updated_at) VALUES('sync_journal_active', '1', 0)
             ON CONFLICT(key) DO UPDATE SET value = '1' WHERE value <> '1'",
            [],
        )? == 0
        {
            return Ok(());
        }
        let seed_card = |uid: &str| {
            format!(
                "({ATTACHMENTS_ON} AND NOT EXISTS(
            SELECT 1 FROM meta WHERE key = 'sync_private_attachment:' || {uid}))"
            )
        };
        let snapshots = ENTITIES.iter().map(|(table, entity, uid, _, columns)| {
            let payload = if *entity == "item" {
                item_snapshot(columns, "src", &format!("CASE WHEN {SEED_NOTES} THEN
                    (SELECT uid FROM category WHERE id = src.category_id AND deleted_at IS NULL) END"),
                    &format!("CASE WHEN {SEED_PINS} THEN src.pinned ELSE 0 END"))
            } else { snapshot(columns, "src") };
            let scope_filter = match *entity {
                "category" | "note" => format!("AND {SEED_NOTES}"),
                "top" => format!("AND {SEED_PINS}"),
                _ => String::new(),
            };
            let visible = seed_card("card.uid");
            let filter = match *entity {
                "item" => format!("AND src.kind <> 4 AND (src.kind <> 3 OR {})", seed_card("src.uid")),
                "asset" => format!("AND src.kind <> 0 AND EXISTS(SELECT 1 FROM item_image AS img
                    JOIN item AS card ON card.uid = img.item_uid WHERE card.deleted_at IS NULL
                    AND img.deleted_at IS NULL AND src.uid IN (img.image_uid, img.thumb_uid) AND {visible})"),
                "image" | "note" | "top" => format!("AND NOT EXISTS(SELECT 1 FROM item AS card
                    WHERE card.uid = src.item_uid AND (card.kind = 4 OR (card.kind = 3 AND NOT {visible})))"),
                _ => String::new(),
            };
            format!("SELECT '{entity}', src.{uid}, src.rev, {payload} FROM {table} AS src WHERE src.deleted_at IS NULL {filter} {scope_filter}")
        }).collect::<Vec<_>>().join(" UNION ALL ");
        tx.execute_batch(&format!(
            "WITH snapshots(entity, uid, rev, payload) AS ({snapshots}), numbered AS MATERIALIZED (
                 SELECT entity, uid, rev, payload,
                        COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0)
                         + row_number() OVER (ORDER BY CASE
                             WHEN entity = 'category' THEN 0 WHEN entity = 'asset' THEN 1
                             WHEN entity = 'item' AND json_extract(payload, '$.kind') <> 4 THEN 2
                             WHEN entity = 'image' THEN 3 WHEN entity = 'item' THEN 4 ELSE 5 END,
                             entity, uid) AS next_seq,
                        (SELECT value FROM meta WHERE key = 'device_id') AS device
                 FROM snapshots
             )
             INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
             SELECT next_seq, device || ':' || next_seq, device, next_seq, entity, uid, 'put', rev,
                    CAST(unixepoch('subsec') * 1000 AS INTEGER), payload FROM numbered ORDER BY next_seq;",
        ))?;
        tx.commit()
    }
}

#[allow(dead_code)]
#[cfg(test)]
mod tests {
    use super::SyncDbExt as _;
    use clip_store::db::Db;
    use clip_store::db::SCHEMA_VERSION;
    use std::path::Path;

    fn memory() -> Db {
        let db = crate::storage::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.connection()
            .execute("INSERT INTO meta VALUES('sync_journal_active', '1', 0)", [])
            .unwrap();
        db
    }

    #[test]
    fn dav_chunk_progress_survives_reopen_before_batch_confirmation() {
        use clip_store::settings::SyncChunkSize;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite3");
        let size = SyncChunkSize::Kib(8);
        {
            let mut db = crate::storage::open_sync_test_db(&path).unwrap();
            db.begin_dav_round(1, "both").unwrap();
            db.plan_dav_object(1, "id", "hash", 20_000, size).unwrap();
            let pending: i64 = db
                .connection()
                .query_row(
                    "SELECT count(*) FROM sync_chunk WHERE state='todo'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(pending, 3);
            db.dav_chunk_state(1, "hash", 8192, 0, "verified", None)
                .unwrap();
            db.dav_chunk_state(1, "hash", 8192, 1, "failed", Some("HTTP 413"))
                .unwrap();
            db.dav_chunk_state(1, "hash", 8192, 2, "uploading", None)
                .unwrap();
        }
        let mut db = crate::storage::open_sync_test_db(&path).unwrap();
        db.plan_dav_object(1, "id", "hash", 20_000, size).unwrap();
        db.plan_dav_object(2, "id", "hash", 20_000, size).unwrap();
        let states: String = db.connection().query_row("SELECT group_concat(state, ',') FROM (SELECT state FROM sync_chunk WHERE device_row=1 ORDER BY idx)", [], |r| r.get(0)).unwrap();
        assert_eq!(states, "verified,failed,interrupted");
        assert!(
            db.verified_dav_chunk(1, "hash", "id", 8192, 0, 8192)
                .unwrap()
        );
        for (target, id, size, index, length) in [
            (2, "id", 8192, 0, 8192),
            (1, "different", 8192, 0, 8192),
            (1, "id", 1024 * 1024, 0, 8192),
            (1, "id", 8192, 0, 8191),
            (1, "id", 8192, 1, 8192),
        ] {
            assert!(
                !db.verified_dav_chunk(target, "hash", id, size, index, length)
                    .unwrap()
            );
        }
        let after: i64 = db
            .connection()
            .query_row(
                "SELECT push_seq FROM sync_cursor WHERE device_row=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after, 0);
    }

    #[test]
    fn legacy_dav_diagnostics_migrate_without_losing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite3");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE sync_object(sha256 TEXT PRIMARY KEY, bytes INTEGER, chunks INTEGER, state TEXT, remote_id TEXT, updated_at INTEGER);
                CREATE TABLE sync_chunk(sha256 TEXT, idx INTEGER, bytes INTEGER, state TEXT, etag TEXT, PRIMARY KEY(sha256, idx));
                INSERT INTO sync_object VALUES('hash', 12, 1, 'local', NULL, 10);
                INSERT INTO sync_chunk VALUES('hash', 0, 52, 'todo', NULL);").unwrap();
        }
        for _ in 0..2 {
            let db = crate::storage::open_sync_test_db(&path).unwrap();
            let bytes: i64 = db.connection().query_row("SELECT bytes FROM sync_chunk WHERE device_row=0 AND chunk_bytes=0 AND sha256='hash'", [], |r| r.get(0)).unwrap();
            assert_eq!(bytes, 52);
        }
    }

    #[test]
    fn dav_card_badge_tracks_confirmed_version_and_selected_root() {
        let root = tempfile::tempdir().unwrap();
        let mut db = crate::storage::open_sync_test_db(&root.path().join("test.db")).unwrap();
        db.start_sync_journal().unwrap();
        let mut card = clip_core::model::ClipItem::fresh(
            1,
            clip_core::model::Kind::Text,
            "first".into(),
            None,
            Vec::new(),
            1,
            None,
            None,
        );
        db.insert_item(&mut card, "first").unwrap();
        let synced = |db: &Db| db.load_items_in(root.path())[0].dav_synced;
        assert!(!synced(&db));
        db.select_dav_root("first", || Ok(())).unwrap();
        let (target, _, _, _) = db.dav_sync_state("first").unwrap();
        assert!(!synced(&db));
        let seq = |db: &Db| {
            db.connection()
                .query_row("SELECT max(seq) FROM sync_change", [], |r| r.get(0))
                .unwrap()
        };
        assert!(db.confirm_sync_push(target, seq(&db)).unwrap());
        assert!(synced(&db));
        db.select_dav_root("other", || Ok(())).unwrap();
        assert!(!synced(&db));
        db.select_dav_root("first", || Ok(())).unwrap();
        assert!(synced(&db));
        db.update_text(1, "second").unwrap();
        assert!(!synced(&db));
        assert!(db.confirm_sync_push(target, seq(&db)).unwrap());
        assert!(synced(&db));
    }

    #[test]
    fn journal_is_opt_in() {
        let db = crate::storage::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.connection()
            .execute("INSERT INTO item_top VALUES('card', 1, 1, 1, NULL)", [])
            .unwrap();
        let count: i64 = db
            .connection()
            .query_row("SELECT count(*) FROM sync_change", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn first_enable_indexes_existing_records_once_and_captures_followup() {
        let mut db = crate::storage::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.connection()
            .execute_batch(
                "INSERT INTO item_top VALUES('card', 1, 1, 1, NULL), ('deleted', 1, 1, 1, 9);
             INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', '备注', 1);",
            )
            .unwrap();
        db.start_sync_journal().unwrap();
        db.start_sync_journal().unwrap();
        db.connection()
            .execute("DELETE FROM item_top WHERE item_uid = 'card'", [])
            .unwrap();
        let changes = db.connection().prepare("SELECT uid, entity, op, parent_change_id IS NOT NULL FROM sync_change ORDER BY seq")
            .unwrap().query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, bool>(3)?)))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(
            changes
                .iter()
                .map(|(uid, entity, op, parent)| (
                    uid.as_str(),
                    entity.as_str(),
                    op.as_str(),
                    *parent
                ))
                .collect::<Vec<_>>(),
            [
                ("card", "note", "put", false),
                ("card", "top", "put", false),
                ("card", "top", "del", true)
            ]
        );
    }

    #[test]
    fn snapshots_preserve_versions_and_exclude_local_paths() {
        let mut db = crate::storage::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.connection().execute_batch(
            "INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(7, 'cat-uid', '分类', 1, 1);
             INSERT INTO item(id, uid, kind, text, ts, updated_at, category_id) VALUES
                 (1, 'card', 0, '初版', 1, 1, 7), (2, 'files', 4, 'C:/private/secret.txt', 1, 1, NULL);
             INSERT INTO item_file(item_uid, pos, path, path_key) VALUES('files', 0, 'C:/private/secret.txt', 'c:/private/secret.txt');",
        ).unwrap();
        db.start_sync_journal().unwrap();
        db.connection()
            .execute_batch(
                "UPDATE item SET text = '新版' WHERE uid = 'card';
                               UPDATE item SET deleted_at = 2 WHERE uid = 'card';",
            )
            .unwrap();
        let mut rows = db.connection().prepare("SELECT change_id, parent_change_id, payload FROM sync_change WHERE uid = 'card' ORDER BY seq").unwrap();
        let versions = rows
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[1].1.as_deref(), Some(versions[0].0.as_str()));
        assert_eq!(versions[2].1.as_deref(), Some(versions[1].0.as_str()));
        let first: serde_json::Value = serde_json::from_str(&versions[0].2).unwrap();
        assert_eq!(first["text"], "初版");
        assert_eq!(first["category_uid"], "cat-uid");
        let second: serde_json::Value = serde_json::from_str(&versions[1].2).unwrap();
        assert_eq!(second["text"], "新版");
        assert_eq!(versions[2].2, "null");
        let paths: i64 = db
            .connection()
            .query_row(
                "SELECT count(*) FROM sync_change WHERE payload LIKE '%secret.txt%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(paths, 0);
    }

    #[test]
    fn encrypted_log_retry_confirms_only_the_previous_batch_after_restart() {
        use crate::storage::sync_batch::Batch;
        use crate::storage::sync_crypto::Keys;
        use crate::storage::sync_dav::Error;
        use crate::storage::sync_dav::LogError;
        use crate::storage::sync_dav::Method;
        use crate::storage::sync_dav::publish_log_with;
        use clip_store::settings::SyncChunkSize::Mb8;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sender.sqlite");
        let keys = Keys::expand(&[92; 32]).unwrap();
        let mut saved = None;
        let device = "test-sender";
        {
            let mut db = crate::storage::open_sync_test_db(&path).unwrap();
            db.connection().execute_batch(
                "INSERT INTO sync_device(id, kind, device_uid, name, enabled, created_at, updated_at)
                     VALUES(1, 'webdav', 'dav', 'test', 1, 0, 0);
                 INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'before restart', 1);",
            ).unwrap();
            db.start_sync_journal().unwrap();
            let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
            let wire = batch.seal(&keys, device, Mb8).unwrap();
            let result =
                publish_log_with(&keys, device, &batch, &wire, |method, data| match method {
                    Method::CreateFile => {
                        saved = Some(data.to_vec());
                        Err(Error::Transport)
                    }
                    Method::Get => Err(Error::Transport),
                    _ => unreachable!(),
                });
            assert!(matches!(result, Err(LogError::Dav(Error::Transport))));
        }
        let db = crate::storage::open_sync_test_db(&path).unwrap();
        db.connection()
            .execute(
                "UPDATE item_note SET body = 'after restart' WHERE item_uid = 'card'",
                [],
            )
            .unwrap();
        let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
        let wire = batch.seal(&keys, device, Mb8).unwrap();
        let saved = saved.unwrap();
        let confirmed = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
            Method::CreateFile => Err(Error::Http(412)),
            Method::Get => Ok(saved.clone()),
            _ => unreachable!(),
        })
        .unwrap();
        assert_eq!(confirmed, 1);
        assert!(db.confirm_sync_push(1, confirmed).unwrap());
        let incremental = Batch::read(&db, confirmed, Mb8).unwrap().unwrap();
        assert_eq!(incremental.cursor(), 2);
        assert_eq!(incremental.changes().len(), 1);
        let wire = incremental.seal(&keys, device, Mb8).unwrap();
        assert!(Batch::open(&keys, device, 0, Mb8, &wire).is_err());
        assert!(Batch::open(&keys, "other-device", 1, Mb8, &wire).is_err());
        let opened = Batch::open(&keys, device, 1, Mb8, &wire).unwrap();
        assert_eq!(opened.sender(), Some(device));
        assert_eq!(opened.after(), incremental.after());
        assert_eq!(opened.changes(), incremental.changes());
        let other = memory();
        other.connection().execute("INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'different history', 1)", []).unwrap();
        let other = Batch::read(&other, 0, Mb8).unwrap().unwrap();
        let alternate = other.seal(&keys, device, Mb8).unwrap();
        let result = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
            Method::CreateFile => Err(Error::Http(412)),
            Method::Get => Ok(alternate.clone()),
            _ => unreachable!(),
        });
        assert!(matches!(result, Err(LogError::Diverged)));
        let mut corrupted = saved;
        corrupted[40] ^= 1;
        let result = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
            Method::CreateFile => Err(Error::Http(412)),
            Method::Get => Ok(corrupted.clone()),
            _ => unreachable!(),
        });
        assert!(matches!(result, Err(LogError::Batch(_))));
    }

    #[test]
    fn oversized_change_does_not_hide_the_ready_prefix_or_advance_past_it() {
        use crate::storage::sync_batch::Batch;
        use crate::storage::sync_batch::Error;
        use clip_store::settings::SyncChunkSize::Mb8;
        let db = memory();
        db.connection().execute_batch(
            "INSERT INTO item_note(item_uid, body, updated_at) VALUES('small', 'short', 1);
             INSERT INTO item_note(item_uid, body, updated_at) VALUES('large', hex(zeroblob(4000001)), 1);
             INSERT INTO item_note(item_uid, body, updated_at) VALUES('later', 'short', 1);",
        ).unwrap();
        let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
        assert_eq!(batch.cursor(), 1);
        assert!(matches!(
            Batch::read(&db, batch.cursor(), Mb8),
            Err(Error::Limit)
        ));
    }

    #[test]
    fn confirmed_checkpoint_survives_reopen_and_never_regresses() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.sqlite");
        {
            let mut db = crate::storage::open_sync_test_db(&path).unwrap();
            db.start_sync_journal().unwrap();
            db.connection().execute_batch(
                "INSERT INTO sync_device(id, kind, device_uid, name, enabled, created_at, updated_at)
                    VALUES(1, 'webdav', 'dav', 'test', 1, 0, 0);
                 INSERT INTO item_top VALUES('one', 1, 1, 1, NULL), ('two', 1, 1, 1, NULL);",
            ).unwrap();
            assert!(db.confirm_sync_push(1, 2).unwrap());
        }
        let db = crate::storage::open_sync_test_db(&path).unwrap();
        assert!(!db.confirm_sync_push(1, 1).unwrap());
        assert!(!db.confirm_sync_push(1, 999).unwrap());
        let seq: i64 = db
            .connection()
            .query_row(
                "SELECT push_seq FROM sync_cursor WHERE device_row = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(seq, 2);
    }

    #[test]
    fn interrupted_dav_round_reopens_on_the_same_task_and_checkpoint() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.sqlite");
        let task;
        {
            let mut db = crate::storage::open_sync_test_db(&path).unwrap();
            db.select_dav_root("first", || Ok(())).unwrap();
            let (target, _, _, direction) = db.dav_sync_state("first").unwrap();
            task = db.begin_dav_round(target, &direction).unwrap();
            db.start_sync_journal().unwrap();
            db.connection()
                .execute("INSERT INTO item_top VALUES('one', 1, 1, 1, NULL)", [])
                .unwrap();
            assert!(db.confirm_sync_push(target, 1).unwrap());
        }
        let mut db = crate::storage::open_sync_test_db(&path).unwrap();
        let (target, after, _, direction) = db.dav_sync_state("first").unwrap();
        assert_eq!(after, 1);
        assert_eq!(db.begin_dav_round(target, &direction).unwrap(), task);
        db.finish_dav_round(task, true).unwrap();
        assert_eq!(db.last_dav_round(target).unwrap().as_deref(), Some("todo"));
        assert_eq!(db.begin_dav_round(target, &direction).unwrap(), task);
        db.finish_dav_round(task, false).unwrap();
        assert_eq!(db.last_dav_round(target).unwrap().as_deref(), Some("done"));
        assert!(
            db.select_dav_root("other", || Err(std::io::Error::other("write failed")))
                .is_err()
        );
        assert!(db.dav_sync_state("other").is_err());
        assert_eq!(db.dav_sync_state("first").unwrap().1, 1);
        db.select_dav_root("other", || Ok(())).unwrap();
        assert!(db.dav_sync_state("first").is_err());
        let (other, after, _, _) = db.dav_sync_state("other").unwrap();
        assert_eq!(after, 0);
        assert_eq!(db.last_dav_round(other).unwrap(), None);
        db.select_dav_root("first", || Ok(())).unwrap();
        assert_eq!(db.dav_sync_state("first").unwrap().1, 1);
    }

    #[test]
    fn dav_badge_remembers_success_after_retry_and_reopen_but_not_for_another_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("badge.sqlite");
        let mut db = crate::storage::open_sync_test_db(&path).unwrap();
        db.select_dav_root("first", || Ok(())).unwrap();
        let (target, _, _, direction) = db.dav_sync_state("first").unwrap();
        let task = db.begin_dav_round(target, &direction).unwrap();
        db.finish_dav_round(task, true).unwrap();
        assert_eq!(db.dav_badge(target).unwrap(), None);
        db.begin_dav_round(target, &direction).unwrap();
        db.finish_dav_round(task, false).unwrap();
        // 模拟升级之前：成功时间只在 done 任务里。
        db.connection()
            .execute(
                "UPDATE sync_device SET last_sync = NULL WHERE id = ?1",
                [target],
            )
            .unwrap();
        let success = db.dav_badge(target).unwrap().unwrap();
        assert!(!success.retry);
        db.begin_dav_round(target, &direction).unwrap();
        db.finish_dav_round(task, true).unwrap();
        drop(db);
        let mut db = crate::storage::open_sync_test_db(&path).unwrap();
        let retried = db.dav_badge(target).unwrap().unwrap();
        assert!(retried.retry);
        assert_eq!(retried.last_sync, success.last_sync);
        db.select_dav_root("second", || Ok(())).unwrap();
        let (second, _, _, _) = db.dav_sync_state("second").unwrap();
        assert_eq!(db.dav_badge(second).unwrap(), None);
        assert_eq!(db.dav_badge(target).unwrap(), None);
    }

    #[test]
    fn all_sync_tables_and_resume_cursor_exist() {
        let db = memory();
        assert_eq!(db.schema_version(), SCHEMA_VERSION);
        let count: i64 = db
            .connection()
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name GLOB 'sync_*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 10);
        db.connection().execute("INSERT INTO sync_cursor(device_row, remote_change_id, updated_at) VALUES(1, 'remote:12', 1)", []).unwrap();
        let cursor: String = db
            .connection()
            .query_row("SELECT remote_change_id FROM sync_cursor", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cursor, "remote:12");
    }

    #[test]
    fn journals_changed_content_and_deletions() {
        let db = memory();
        db.connection().execute_batch(
            "INSERT INTO item(id, uid, kind, text, ts, updated_at) VALUES(1, 'card', 0, '正文', 1, 1);
             INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'cat', 'Book', 1, 1);
             UPDATE category SET name = 'book' WHERE id = 1;
             INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', '备注', 1);
             UPDATE item_note SET deleted_at = 2 WHERE item_uid = 'card';
             DELETE FROM item_note WHERE item_uid = 'card';
             INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);
             DELETE FROM item_top WHERE item_uid = 'card';
             INSERT INTO asset(uid, sha256, kind, rel_path, created_at, updated_at) VALUES('pic', 'sha', 1, 'path', 1, 1);
             UPDATE asset SET ref_count = 2 WHERE uid = 'pic';
             INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('card', 'pic', 1);
             UPDATE item SET pinned = 1, rev = rev + 1 WHERE id = 1;
             DELETE FROM item WHERE id = 1;",
        ).unwrap();
        let mut statement = db
            .connection()
            .prepare("SELECT entity || ':' || op FROM sync_change ORDER BY seq")
            .unwrap();
        let events = statement
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            events,
            [
                "item:put",
                "category:put",
                "category:put",
                "note:put",
                "note:del",
                "top:put",
                "top:del",
                "asset:put",
                "image:put",
                "item:put",
                "item:del"
            ]
        );
        let (id, parent, origin_seq): (String, String, i64) = db.connection().query_row(
            "SELECT change_id, parent_change_id, origin_seq FROM sync_change ORDER BY seq DESC LIMIT 1", [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!(origin_seq, 11);
        assert!(id.ends_with(":11"));
        assert_eq!(parent, format!("{}:10", id.rsplit_once(':').unwrap().0));
    }

    #[test]
    fn local_file_existence_checks_do_not_change_the_journal() {
        let db = memory();
        db.connection().execute_batch(
            "INSERT INTO item_file(item_uid, pos, path, path_key) VALUES('card', 0, 'local', 'local');
             UPDATE item_file SET exists_flag = 0;
             DELETE FROM item_file;",
        ).unwrap();
        assert!(db.next_sync_change(0, 4096).unwrap().is_none());
    }

    #[test]
    fn bulk_mutations_get_distinct_sequences() {
        let db = memory();
        db.connection().execute_batch(
            "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('one', 1, 1), ('two', 1, 1);
             DELETE FROM item_top;",
        ).unwrap();
        let (count, seq): (i64, i64) = db
            .connection()
            .query_row(
                "SELECT count(*), max(origin_seq) FROM sync_change",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((count, seq), (4, 4));
    }

    #[test]
    fn rollback_and_log_cleanup_preserve_identity_rules() {
        let db = memory();
        db.connection()
            .execute_batch(
                "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);
             BEGIN;
             DELETE FROM item_top WHERE item_uid = 'card';
             ROLLBACK;",
            )
            .unwrap();
        let (rows, op): (i64, String) = db
            .connection()
            .query_row("SELECT count(*), min(op) FROM sync_change", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((rows, op.as_str()), (1, "put"));
        db.connection()
            .execute_batch("DELETE FROM sync_change; DELETE FROM item_top;")
            .unwrap();
        let (seq, parent): (i64, Option<String>) = db
            .connection()
            .query_row(
                "SELECT origin_seq, parent_change_id FROM sync_change",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((seq, parent), (2, None));
    }
}

/// 在写连接的安装事务内恢复未走完的同步操作。
pub(in crate::storage) fn recover(
    tx: &rusqlite::Transaction<'_>,
    root: &std::path::Path,
) -> rusqlite::Result<()> {
    incoming::recover_card_resolutions(tx, root)?;
    incoming::recover_imported_pictures(tx)
}

/// 按本机设置启用同步日志并写入初始快照。
pub(in crate::storage) fn prepare_sync_journal(db: &mut Db) -> rusqlite::Result<()> {
    let (settings, warning) = clip_store::settings::read_settings_file();
    if warning.is_some() {
        // 无法确认范围时不启用或重建同步日志。
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.set_source_scope(&settings.sync)?;
    db.start_sync_journal()?;
    db.journal_settings(&clip_store::settings::Settings::default(), &settings, true)
}
