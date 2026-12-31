use super::{TRANSFER, database, service::HEARTBEAT};
use crate::db::sync::SyncDbExt as _;
use clip_store::db;
pub use clip_store::db::device_scope::{CustomScope, Groups};

pub fn save_scope(uid: &str, scope: Option<CustomScope>) -> bool {
    update_peer(|db| db::device_scope::save(db.connection(), uid, scope))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Peer {
    pub uid: String,
    pub name: String,
    pub addr: String,
    pub enabled: bool,
    pub last_ping: Option<i64>,
    pub last_seen: Option<i64>,
    pub last_sync: Option<i64>,
    pub status: String,
    pub scope: Option<CustomScope>,
    pub scope_invalid: bool,
    pub scope_waiting: i64,
    pub scope_skipped: i64,
    pub(crate) probing_since: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Presence {
    Checking,
    Online,
    Reconnecting,
    Offline,
}

impl Presence {
    pub(super) fn status(self) -> &'static str {
        match self {
            Self::Checking => "idle",
            Self::Online => "online",
            Self::Reconnecting => "reconnecting",
            Self::Offline => "offline",
        }
    }
}

impl Peer {
    pub fn presence(&self) -> Presence {
        if !self.enabled {
            return Presence::Offline;
        }
        match self.status.as_str() {
            "online" => Presence::Online,
            "reconnecting" => Presence::Reconnecting,
            "offline" | "offline_identity" | "offline_protocol" => Presence::Offline,
            _ => Presence::Checking,
        }
    }
}

pub(super) fn presence_at(last_ping: Option<i64>, started: i64, now: i64) -> Presence {
    let age = now.saturating_sub(last_ping.unwrap_or(started));
    match age {
        60_000.. => Presence::Offline,
        30_000.. => Presence::Reconnecting,
        // 24 秒内为新鲜回包；到 30 秒前显示探测中，不抢先进入重连态。
        0..=24_000 if last_ping.is_some() => Presence::Online,
        _ => Presence::Checking,
    }
}

pub fn peers() -> Option<Vec<Peer>> {
    db::with(|db| db.lan_peers())?.ok()
}

pub fn disconnect(uid: &str) -> bool {
    update_peer(|db| db.set_lan_peer_enabled(uid, false))
}

pub fn reconnect(uid: &str) -> bool {
    update_peer(|db| db.set_lan_peer_enabled(uid, true))
}

pub fn remove(uid: &str) -> bool {
    // 等现有批次结束后再删游标，防止正在完成的批次把游标写回来。
    let _guard = TRANSFER.lock().unwrap();
    update_peer(|db| db.remove_lan_peer(uid))
}

fn update_peer(update: impl FnOnce(&mut db::Db) -> rusqlite::Result<bool>) -> bool {
    let ok = database(update).unwrap_or(false);
    if ok {
        publish_peers();
        wake_probe();
    }
    ok
}

pub(super) fn publish_peers() {
    let _ = db::with(|db| db.lan_peers().map(crate::sync_activity::set_lan_peers));
}

pub(super) fn wake_probe() {
    if let Some((_, worker)) = HEARTBEAT.lock().unwrap().as_ref() {
        worker.unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::service::sync_paired;

    #[test]
    fn heartbeat_marks_30_and_60_seconds_and_recovers_on_reply() {
        for (elapsed, expected) in [(24_000, Presence::Online), (29_999, Presence::Checking),
            (30_000, Presence::Reconnecting), (59_999, Presence::Reconnecting), (60_000, Presence::Offline)]
        {
            assert_eq!(presence_at(Some(100), 100, 100 + elapsed), expected);
        }
        assert_eq!(presence_at(Some(61_000), 100, 61_000), Presence::Online);
        assert_eq!(presence_at(None, 100, 60_100), Presence::Offline);
    }

    #[test]
    fn disconnected_peer_stays_listed_but_is_not_a_sync_target() {
        let root = tempfile::tempdir().unwrap();
        let mut db = crate::open_sync_test_db(&root.path().join("test.db")).unwrap();
        db.register_lan_peer("B", "Laptop", "127.0.0.1:1", "b-key", "stream-b").unwrap();
        assert!(db.set_lan_peer_enabled("B", false).unwrap());
        let peers = db.lan_peers().unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].uid, "B");
        assert!(!peers[0].enabled);
        assert!(peers[0].presence() == Presence::Offline);
        let mut attempted = false;
        sync_paired(peers, || true, |_| { attempted = true; Ok(()) });
        assert!(!attempted);
    }

    #[test]
    fn removing_peer_only_removes_its_record_and_cursor() {
        let root = tempfile::tempdir().unwrap();
        let mut db = crate::open_sync_test_db(&root.path().join("test.db")).unwrap();
        for peer in ["B", "C"] {
            db.register_lan_peer(peer, peer, "127.0.0.1:1", "key", peer).unwrap();
        }
        let b = db.lan_trust("B").unwrap().0;
        let c = db.lan_trust("C").unwrap().0;
        let conn = rusqlite::Connection::open(root.path().join("test.db")).unwrap();
        for row in [b, c] {
            conn.execute("INSERT INTO sync_cursor(device_row, push_seq, updated_at) VALUES (?1, 7, 0)", [row]).unwrap();
        }
        assert!(!db.remove_lan_peer("B").unwrap());
        assert!(db.set_lan_peer_enabled("B", false).unwrap());
        assert_eq!(conn.query_row("SELECT push_seq FROM sync_cursor WHERE device_row=?1", [b], |r| r.get::<_, i64>(0)).unwrap(), 7);
        assert!(db.remove_lan_peer("B").unwrap());
        assert_eq!(db.lan_peers().unwrap().iter().map(|p| p.uid.as_str()).collect::<Vec<_>>(), ["C"]);
        assert!(!conn.query_row("SELECT EXISTS(SELECT 1 FROM sync_cursor WHERE device_row=?1)", [b], |r| r.get::<_, bool>(0)).unwrap());
        assert_eq!(db.lan_trust("C").unwrap().4, 7);
    }
}
