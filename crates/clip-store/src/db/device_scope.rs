//! 本机 LAN 范围策略及簿记。
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Groups {
    pub attachments: bool,
    pub notes_categories: bool,
    pub pins_favorites: bool,
    pub source: bool,
    pub source_icons: bool,
    pub settings: bool,
}

impl Groups {
    pub const ALL: Self = Self {
        attachments: true,
        notes_categories: true,
        pins_favorites: true,
        source: true,
        source_icons: true,
        settings: true,
    };

    pub fn from_publish(settings: &crate::settings::SyncSettings) -> Self {
        Self {
            attachments: settings.publish_attachments,
            notes_categories: settings.publish_notes_categories,
            pins_favorites: settings.publish_pins_favorites,
            source: settings.publish_source,
            source_icons: settings.publish_source && settings.publish_source_icons,
            settings: settings.sync_allowed_settings,
        }
    }

    pub fn intersection(self, other: Self) -> Self {
        Self {
            attachments: self.attachments && other.attachments,
            notes_categories: self.notes_categories && other.notes_categories,
            pins_favorites: self.pins_favorites && other.pins_favorites,
            source: self.source && other.source,
            source_icons: self.source_icons && other.source_icons,
            settings: self.settings && other.settings,
        }
    }

    fn valid(self) -> bool {
        !self.source_icons || self.source
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomScope {
    v: u8,
    pub send: Groups,
    pub receive: Groups,
}

impl CustomScope {
    pub fn from_publish(settings: &crate::settings::SyncSettings) -> Self {
        Self {
            v: 1,
            send: Groups::from_publish(settings),
            receive: Groups::ALL,
        }
    }

    fn valid(self) -> bool {
        self.v == 1 && self.send.valid() && self.receive.valid()
    }
}

pub fn parse(raw: &str) -> Option<Option<CustomScope>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    if serde_json::from_str::<Empty>(raw).is_ok() && raw.trim_start().starts_with('{') {
        return Some(None);
    }
    let shape: serde_json::Value = serde_json::from_str(raw).ok()?;
    if !shape.is_object() || !shape["send"].is_object() || !shape["receive"].is_object() {
        return None;
    }
    let scope: CustomScope = serde_json::from_str(raw).ok()?;
    scope.valid().then_some(Some(scope))
}

pub fn save(conn: &Connection, uid: &str, custom: Option<CustomScope>) -> Result<bool> {
    let raw = match custom {
        None => "{}".to_owned(),
        Some(scope) if scope.valid() => {
            serde_json::to_string(&scope).map_err(|_| rusqlite::Error::InvalidQuery)?
        }
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE sync_device SET scope = ?2 WHERE kind = 'lan' AND device_uid = ?1",
        params![uid, raw],
    )? == 1;
    if changed && super::sync_records::has_legacy(&tx)? {
        tx.execute(
            "INSERT INTO lan_scope_state(device_row, revision)
            SELECT id, 1 FROM sync_device WHERE kind = 'lan' AND device_uid = ?1
            ON CONFLICT(device_row) DO UPDATE SET revision = revision + 1",
            [uid],
        )?;
    }
    tx.commit()?;
    Ok(changed)
}

pub fn snapshot(conn: &Connection, target: i64) -> Result<(Option<CustomScope>, i64)> {
    if !super::sync_records::has_legacy(conn)? {
        let raw: String = conn.query_row("SELECT scope FROM sync_device WHERE id=?1 AND kind='lan' AND enabled=1", [target], |r| r.get(0))?;
        return Ok((parse(&raw).ok_or(rusqlite::Error::InvalidQuery)?, 0));
    }
    let (raw, rev): (String, i64) = conn.query_row(
        "SELECT d.scope, COALESCE(s.revision, 0) FROM sync_device d
         LEFT JOIN lan_scope_state s ON s.device_row=d.id
         WHERE d.id=?1 AND d.kind='lan' AND d.enabled=1",
        [target],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((parse(&raw).ok_or(rusqlite::Error::InvalidQuery)?, rev))
}

pub fn cloud_receive(conn: &Connection, device: &str, defaults: Groups) -> Result<Groups> {
    let raw: Option<String> = conn.query_row(
        "SELECT scope FROM sync_device WHERE kind='lan' AND path=?1 AND enabled=1
         ORDER BY updated_at DESC, id DESC LIMIT 1",
        [device], |row| row.get(0),
    ).optional()?;
    let custom = raw.as_deref().map(|value| parse(value).ok_or(rusqlite::Error::InvalidQuery))
        .transpose()?.flatten();
    Ok(custom.map_or(defaults, |scope| defaults.intersection(scope.receive)))
}

#[derive(Default)]
pub struct SendState {
    pub examined: i64,
    pub after: Option<i64>,
    pub end: Option<i64>,
}

pub fn send_state(conn: &Connection, target: i64) -> Result<Option<SendState>> {
    conn.query_row(
        "SELECT examined, batch_after, batch_end FROM lan_scope_state WHERE device_row=?1",
        [target],
        |r| {
            Ok(SendState {
                examined: r.get(0)?,
                after: r.get(1)?,
                end: r.get(2)?,
            })
        },
    )
    .optional()
}

pub fn save_batch(
    conn: &Connection,
    target: i64,
    revision: i64,
    examined: i64,
    evidence: Option<(i64, i64)>,
) -> Result<()> {
    let (after, end) = evidence.unzip();
    conn.execute("INSERT INTO lan_scope_state(device_row, examined, batch_after, batch_end, batch_revision)
        VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(device_row) DO UPDATE SET examined=MAX(examined, excluded.examined),
            batch_after=excluded.batch_after, batch_end=excluded.batch_end, batch_revision=excluded.batch_revision",
        params![target, examined, after, end, revision])?;
    Ok(())
}

pub fn confirm_waiting(conn: &Connection, target: i64, confirmed: i64) -> Result<()> {
    conn.execute(
        "UPDATE lan_scope_skip SET reason='dependency' WHERE device_row=?1
        AND direction='send' AND reason='waiting' AND seq<=?2",
        params![target, confirmed],
    )?;
    Ok(())
}

pub fn clear_batch(conn: &Connection, target: i64) -> Result<()> {
    conn.execute("UPDATE lan_scope_state SET batch_after=NULL,batch_end=NULL,batch_revision=NULL WHERE device_row=?1",
        [target])?;
    Ok(())
}

pub struct Skip<'a> {
    pub seq: i64,
    pub id: &'a str,
    pub origin: &'a str,
    pub entity: &'a str,
    pub uid: &'a str,
    pub reason: &'static str,
}

pub fn remember_skip(
    conn: &Connection,
    target: i64,
    direction: &str,
    end: i64,
    skip: Skip<'_>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO lan_scope_skip(device_row, direction, change_id, origin_device,
        entity, uid, reason, seq, batch_end, at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
        ON CONFLICT(device_row, direction, change_id) DO UPDATE SET reason=excluded.reason,
            batch_end=excluded.batch_end, at=excluded.at WHERE reason='waiting'",
        params![
            target,
            direction,
            skip.id,
            skip.origin,
            skip.entity,
            skip.uid,
            skip.reason,
            skip.seq,
            end,
            super::now_ms()
        ],
    )?;
    Ok(())
}

pub fn skipped(conn: &Connection, target: i64, direction: &str, id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_scope_skip
        WHERE device_row=?1 AND direction=?2 AND change_id=?3 AND reason<>'waiting')",
        params![target, direction, id],
        |r| r.get(0),
    )
}

pub fn forget_waiting(conn: &Connection, target: i64, id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM lan_scope_skip WHERE device_row=?1 AND direction='send'
        AND change_id=?2 AND reason='waiting'",
        params![target, id],
    )?;
    Ok(())
}

pub fn has_send_skips(conn: &Connection, target: i64) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_scope_skip WHERE device_row=?1 AND direction='send')",
        [target],
        |r| r.get(0),
    )
}

pub fn has_receive_skips(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_scope_skip WHERE direction='receive')",
        [],
        |r| r.get(0),
    )
}

pub fn receive_dependency_skipped(conn: &Connection, id: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM lan_scope_skip WHERE direction='receive' AND change_id=?1)",
        [id],
        |r| r.get(0),
    )
}

pub fn skipped_entity(conn: &Connection, entity: &str, uid: &str) -> Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM lan_scope_skip WHERE direction='receive' AND entity=?1 AND uid=?2)",
        params![entity,uid], |r| r.get(0))
}

pub fn clear_peer(conn: &Connection, uid: &str) -> Result<()> {
    if !super::sync_records::has_legacy(conn)? { return Ok(()); }
    let filter = "SELECT id FROM sync_device WHERE kind='lan' AND device_uid=?1 AND (enabled=0 OR status='offline')";
    conn.execute(
        &format!("DELETE FROM lan_scope_skip WHERE device_row IN ({filter})"),
        [uid],
    )?;
    conn.execute(
        &format!("DELETE FROM lan_scope_state WHERE device_row IN ({filter})"),
        [uid],
    )?;
    Ok(())
}
