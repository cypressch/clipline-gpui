use super::{database, hex, invalid, prepare};
use super::pairing::{PAIR_INBOX, PAIR_TAG, address};
use super::peers::{Peer, Presence, peers, presence_at, publish_peers};
use super::transfer::{TRANSFER, Transfer, paused, send_cards, transfer, transfer_connection};
use crate::db::sync::SyncDbExt as _;
use crate::sync_activity::SendReceipt;
use crate::sync_lan::{self, Role};
use clip_store::db;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::Path,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const PING_TAG: &[u8; 4] = b"CLH1";
pub(super) static HEARTBEAT: Mutex<Option<(bool, thread::Thread)>> = Mutex::new(None);

pub(super) static LISTENER: Mutex<Option<(u16, thread::Thread)>> = Mutex::new(None);

static AUTO_SYNC: Mutex<Option<(bool, thread::Thread)>> = Mutex::new(None);
#[derive(Clone)]
struct QueuedCards {
    uid: String,
    ids: Vec<u64>,
    receipt: SendReceipt,
}

static QUEUE_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn card_queue_revision() -> u64 {
    QUEUE_REVISION.load(std::sync::atomic::Ordering::Acquire)
}

static CARD_QUEUE: Mutex<Vec<QueuedCards>> = Mutex::new(Vec::new());

pub fn wake(enabled: bool, port: u16, auto: bool) {
    update_listener(enabled, port);
    let enabled = enabled && port != 0;
    {
        let mut slot = HEARTBEAT.lock().unwrap();
        if let Some((on, worker)) = slot.as_mut() {
            *on = enabled;
            worker.unpark();
        } else if enabled {
            match thread::Builder::new().name("clipline-lan-ping".into()).spawn(heartbeat) {
                Ok(worker) => *slot = Some((true, worker.thread().clone())),
                Err(err) => eprintln!("LAN heartbeat worker: {:?}", err.kind()),
            }
        }
    }
    let auto = enabled && auto;
    let mut slot = AUTO_SYNC.lock().unwrap();
    if let Some((active, worker)) = slot.as_mut() {
        if *active != auto {
            *active = auto;
            worker.unpark();
        }
    } else if enabled {
        match thread::Builder::new()
            .name("clipline-lan-sync".into())
            .spawn(auto_sync)
        {
            Ok(worker) => *slot = Some((auto, worker.thread().clone())),
            Err(_) => eprintln!("无法启动局域网后台同步"),
        }
    }
}

pub(crate) fn nudge() {
    if let Some((true, worker)) = AUTO_SYNC.lock().unwrap().as_ref() {
        worker.unpark();
    }
}

fn auto_enabled() -> bool {
    AUTO_SYNC
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(on, _)| *on)
}

fn auto_ready() -> bool {
    auto_enabled() && !paused() && PAIR_INBOX.lock().unwrap().is_none()
}

pub(super) fn sync_paired(
    peers: Vec<Peer>,
    ready: impl Fn() -> bool,
    mut sync: impl FnMut(&str) -> io::Result<()>,
) {
    for peer in peers {
        if !ready() {
            break;
        }
        if peer.enabled && peer.presence() != Presence::Offline {
            // 单台设备忙碌不阻断其余设备；下一轮再试。
            let _ = sync(&peer.uid);
        }
    }
}

pub fn queue_cards(uid: &str, ids: Vec<u64>) -> Option<SendReceipt> {
    let worker = AUTO_SYNC.lock().unwrap().as_ref().map(|(_, worker)| worker.clone())?;
    let mut queue = CARD_QUEUE.lock().unwrap();
    if let Some(pending) = queue.iter().find(|entry| entry.uid == uid && entry.ids == ids) {
        return Some(pending.receipt.clone());
    }
    if queue.len() >= 16 {
        return None;
    }
    let receipt = SendReceipt::default();
    queue.push(QueuedCards { uid: uid.to_owned(), ids, receipt: receipt.clone() });
    QUEUE_REVISION.fetch_add(1, std::sync::atomic::Ordering::Release);
    worker.unpark();
    Some(receipt)
}

pub fn cards_queued(uid: &str, ids: &[u64]) -> bool {
    CARD_QUEUE.lock().unwrap().iter().any(|entry| entry.uid == uid && entry.ids == ids)
}

fn send_queued_cards() {
    if !HEARTBEAT.lock().unwrap().as_ref().is_some_and(|(on, _)| *on) || paused() { return; }
    let pending = CARD_QUEUE.lock().unwrap().clone();
    if pending.is_empty() { return; }
    let Some(peers) = peers() else { return };
    for QueuedCards { uid, ids, receipt } in pending {
        let peer = peers.iter().find(|peer| peer.uid == uid && peer.enabled);
        let result = match peer {
            Some(peer) if peer.presence() == Presence::Online => send_cards(&uid, &ids),
            Some(_) => continue,
            None => Err(invalid()),
        };
        if result.is_ok() || result.as_ref().is_err_and(|err| err.kind() == io::ErrorKind::InvalidInput)
            || peer.is_none()
        {
            let mut queue = CARD_QUEUE.lock().unwrap();
            if result.is_ok() {
                let _ = receipt.set(Instant::now());
            }
            let before = queue.len();
            queue.retain(|entry| entry.uid != uid || entry.ids != ids);
            if queue.len() != before {
                QUEUE_REVISION.fetch_add(1, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

fn auto_sync() {
    loop {
        send_queued_cards();
        if !auto_enabled() || paused() {
            thread::park();
            continue;
        }
        if auto_ready()
            && let Some(peers) = peers()
        {
            sync_paired(peers, auto_ready, |uid| transfer(uid, false));
        }
        // 错开两端同时拨号，避免它们反复争抢各自的收发锁。
        let mut jitter = [0];
        let _ = getrandom::fill(&mut jitter);
        thread::park_timeout(Duration::from_millis(60_000 + u64::from(jitter[0]) * 40));
    }
}

struct Probe {
    generation: i64,
    started: i64,
    next: Instant,
    failures: usize,
}

fn heartbeat() {
    let mut probes = std::collections::HashMap::<String, Probe>::new();
    loop {
        if !HEARTBEAT.lock().unwrap().as_ref().is_some_and(|(on, _)| *on) {
            probes.clear();
            thread::park();
            continue;
        }
        let Some(peers) = peers() else {
            thread::park_timeout(Duration::from_secs(1));
            continue;
        };
        let now = Instant::now();
        let wall = db::now_ms();
        probes.retain(|uid, _| peers.iter().any(|peer| peer.enabled && &peer.uid == uid));
        for peer in peers.iter().filter(|peer| peer.enabled) {
            let fresh = || Probe { generation: peer.probing_since, started: wall, next: now, failures: 0 };
            let probe = probes.entry(peer.uid.clone()).or_insert_with(fresh);
            if probe.generation != peer.probing_since {
                *probe = fresh();
            }
            let status = presence_at(peer.last_ping, probe.started, wall).status();
            if peer.status != status && !matches!(peer.status.as_str(), "offline_identity" | "offline_protocol") {
                let _ = database(|db| db.mark_lan_presence(&peer.uid, peer.probing_since, status, peer.last_ping));
            }
        }
        publish_peers();
        // 每轮只拨一台；下一轮重新核对启用状态。
        if let Some(peer) = peers.iter().filter(|peer| peer.enabled && probes[&peer.uid].next <= now)
            .min_by_key(|peer| probes[&peer.uid].next)
        {
            let probe = probes.get_mut(&peer.uid).unwrap();
            let delay = match ping_peer(peer) {
                Ok(()) => {
                    let _ = database(|db| db.record_lan_pong(&peer.uid, probe.generation, db::now_ms(), None));
                    probe.failures = 0;
                    if !CARD_QUEUE.lock().unwrap().is_empty()
                        && let Some((_, worker)) = AUTO_SYNC.lock().unwrap().as_ref()
                    {
                        worker.unpark();
                    }
                    let mut jitter = [0; 2];
                    let _ = getrandom::fill(&mut jitter);
                    Duration::from_millis(16_000 + u64::from(u16::from_le_bytes(jitter)) % 8_001)
                }
                Err(err) => {
                    probe.failures = probe.failures.saturating_add(1);
                    if let Some(status) = match err.kind() {
                        io::ErrorKind::PermissionDenied if err.raw_os_error().is_none() => Some("offline_identity"),
                        io::ErrorKind::InvalidData => Some("offline_protocol"),
                        _ => None,
                    } {
                        let _ = database(|db| db.mark_lan_presence(&peer.uid, probe.generation, status, peer.last_ping));
                    }
                    if probe.failures == 1 || probe.failures == 2 {
                        eprintln!("LAN heartbeat {:?}: {:?}: {}", peer.name, err.kind(), err);
                    }
                    Duration::from_secs([5, 10, 20][(probe.failures - 1).min(2)])
                }
            };
            probe.next = Instant::now() + delay;
            continue;
        }
        thread::park_timeout(Duration::from_secs(1));
    }
}

fn ping_peer(peer: &Peer) -> io::Result<()> {
    let addr = address(&peer.addr, 0).ok_or_else(invalid)?;
    let mut wire = TcpStream::connect_timeout(&addr.into(), Duration::from_secs(1))?;
    prepare(&wire)?;
    wire.write_all(PING_TAG)?;
    ping_connection(&mut wire, Role::Client, Some(&peer.uid), &clip_store::paths::data_dir(), |uid| {
        database(|db| db.lan_ping_peer(uid))
    }).map(|_| ())
}

fn ping_connection(
    wire: &mut TcpStream, role: Role, expected: Option<&str>, root: &Path,
    trust: impl FnOnce(&str) -> io::Result<(String, String, i64)>,
) -> io::Result<(String, String, i64)> {
    wire.set_read_timeout(Some(Duration::from_secs(1)))?;
    wire.set_write_timeout(Some(Duration::from_secs(1)))?;
    let identity = sync_lan::load_identity(root)?;
    let session = sync_lan::exchange_pairing(wire, role, &identity)
        .map_err(|err| io::Error::new(err.kind(), format!("heartbeat handshake: {err}")))?;
    let (uid, key) = session.identity();
    let uid = hex(&uid);
    let identity_changed = || io::Error::new(io::ErrorKind::PermissionDenied, "heartbeat identity differs from pairing");
    if expected.is_some_and(|want| want != uid) {
        return Err(identity_changed());
    }
    let (saved_key, saved_addr, generation) = trust(&uid)?;
    if saved_key != hex(&key) {
        return Err(identity_changed());
    }
    let (mut out, mut input) = session.into_verified_session();
    match role {
        Role::Client => {
            out.send(&mut *wire, b"Ping")?;
            if input.receive_limited(wire, 4)?.as_slice() != b"Pong" {
                return Err(invalid());
            }
        }
        Role::Server => {
            if input.receive_limited(&mut *wire, 4)?.as_slice() != b"Ping" {
                return Err(invalid());
            }
            out.send(wire, b"Pong")?;
        }
    }
    Ok((uid, saved_addr, generation))
}

fn incoming_ping(
    wire: &mut TcpStream,
    source: SocketAddr,
    root: &Path,
    trust: impl FnOnce(&str) -> io::Result<(String, String, i64)>,
    record: impl FnOnce(&str, i64, Option<&str>) -> io::Result<()>,
) -> io::Result<()> {
    let (uid, saved_addr, generation) = ping_connection(wire, Role::Server, None, root, trust)?;
    // TCP 来路端口是临时端口，只更新通过已有身份校验的来路 IP。
    let addr = match (source, address(&saved_addr, 0)) {
        (SocketAddr::V4(source), Some(saved)) => Some(SocketAddrV4::new(*source.ip(), saved.port()).to_string()),
        _ => None,
    };
    record(&uid, generation, addr.as_deref())
}

fn update_listener(enabled: bool, port: u16) {
    let mut slot = LISTENER.lock().unwrap();
    if !enabled || port == 0 {
        if let Some((_, old)) = slot.take() {
            old.unpark();
        }
        return;
    }
    if slot.as_ref().is_some_and(|(p, _)| *p == port) {
        return;
    }
    if let Some((_, old)) = slot.take() {
        old.unpark();
    }
    let Ok(worker) = thread::Builder::new()
        .name("clipline-lan-listen".into())
        .spawn(move || listen(port))
    else {
        return;
    };
    *slot = Some((port, worker.thread().clone()));
}

fn listen(port: u16) {
    let owner = thread::current().id();
    let active = || {
        LISTENER
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(_, t)| t.id() == owner)
    };
    let listener = loop {
        if !active() {
            return;
        }
        if let Ok(listener) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
            break listener;
        }
        thread::park_timeout(Duration::from_secs(2));
    };
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    // 同步轮次可能很长；监听器仍要及时应答短心跳。
    // 正文后的 CLC1 可能先于接收线程收尾到达，留一个等待位。
    let (transfer_tx, transfer_rx) = mpsc::sync_channel::<(TcpStream, Transfer)>(1);
    if thread::Builder::new().name("clipline-lan-receive".into()).spawn(move || {
        while let Ok((mut wire, mode)) = transfer_rx.recv() {
            if let Ok(_guard) = TRANSFER.try_lock() {
                if let Err(err) = transfer_connection(&mut wire, Role::Server, None, mode) {
                    eprintln!("LAN receive: {:?}: {err}", err.kind());
                }
            } else {
                eprintln!("LAN receive: transfer busy");
            }
        }
    }).is_err() {
        return;
    }
    let (media_tx, media_rx) = mpsc::sync_channel::<TcpStream>(0);
    // 每条媒体连接单独一个线程：一条停在等用户确认，不能挡住下一条报价。
    if thread::Builder::new().name("clipline-media-dispatch".into()).spawn(move || {
        while let Ok(mut wire) = media_rx.recv() {
            let spawned = thread::Builder::new().name("clipline-media-receive".into())
                .spawn(move || { let _ = super::media::receive(&mut wire); });
            if spawned.is_err() { break; }
        }
    }).is_err() {
        return;
    }
    while active() {
        if let Ok((mut wire, addr)) = listener.accept() {
            if address(&addr.to_string(), port).is_none() || prepare(&wire).is_err() {
                continue;
            }
            let mut tag = [0; 4];
            if wire.read_exact(&mut tag).is_err() || !active() {
                continue;
            }
            match &tag {
                PAIR_TAG => {
                    if let Some(inbox) = PAIR_INBOX.lock().unwrap().as_ref() {
                        let _ = inbox.try_send(wire);
                    }
                }
                b"CLT1" => {
                    let _ = transfer_tx.try_send((wire, Transfer::Sync));
                }
                b"CLT2" | b"CLT3" => {
                    if wire.write_all(&tag).is_ok() {
                        if transfer_tx.try_send((wire, Transfer::V2 { pull_only: false, code_marks: &tag == b"CLT3" })).is_err() {
                            eprintln!("LAN receive: field transfer queue unavailable");
                        }
                    }
                }
                b"CLC1" => {
                    // 即使同步线程还在收尾，也让新版客户端区分忙与旧端不支持。
                    if wire.write_all(b"CLC1").is_ok() {
                        if transfer_tx.try_send((wire, Transfer::CodeMarks { pull_only: false, verify: false })).is_err() {
                            eprintln!("LAN receive: legacy code marks queue unavailable");
                        }
                    }
                }
                b"CLM1" => {
                    let _ = media_tx.try_send(wire);
                }
                PING_TAG => {
                    if incoming_ping(
                        &mut wire, addr, &clip_store::paths::data_dir(),
                        |uid| database(|db| db.lan_ping_peer(uid)),
                        |uid, generation, addr| database(|db| db.record_lan_pong(uid, generation, db::now_ms(), addr)),
                    ).is_ok() {
                        publish_peers();
                    }
                }
                _ => {}
            }
        } else {
            thread::park_timeout(Duration::from_millis(80));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_pings_using_pinned_keys_without_pairing_code_or_cursor_writes() {
        let a_root = tempfile::tempdir().unwrap();
        let b_root = tempfile::tempdir().unwrap();
        let identity = |root: &Path| {
            let key = sync_lan::load_identity(root).unwrap();
            let public = x25519_dalek::PublicKey::from(&key).to_bytes();
            (hex(&sync_lan::device_id(&public)), hex(&public))
        };
        let (a_uid, a_key) = identity(a_root.path());
        let (b_uid, b_key) = identity(b_root.path());
        let mut a = crate::open_sync_test_db(&a_root.path().join("a.db")).unwrap();
        let mut b = crate::open_sync_test_db(&b_root.path().join("b.db")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        a.register_lan_peer(&b_uid, "B", &addr.to_string(), &b_key, "stream-b").unwrap();
        b.register_lan_peer(&a_uid, "A", "192.168.1.20:47821", &a_key, "stream-a").unwrap();
        let b_row = a.lan_trust(&b_uid).unwrap().0;
        let conn = rusqlite::Connection::open(a_root.path().join("a.db")).unwrap();
        conn.execute("INSERT INTO sync_cursor(device_row, push_seq, updated_at) VALUES (?1, 7, 0)", [b_row]).unwrap();
        assert!(a.set_lan_peer_enabled(&b_uid, false).unwrap());
        assert!(a.lan_ping_peer(&b_uid).is_err());
        assert!(a.set_lan_peer_enabled(&b_uid, true).unwrap());
        let server = thread::spawn(move || {
            let (mut wire, source) = listener.accept().unwrap();
            prepare(&wire).unwrap();
            let mut tag = [0; 4];
            wire.read_exact(&mut tag).unwrap();
            assert_eq!(&tag, PING_TAG);
            let generation = b.lan_peers().unwrap()[0].probing_since;
            incoming_ping(
                &mut wire, source, b_root.path(),
                |uid| b.lan_ping_peer(uid).map_err(io::Error::other),
                |uid, generation, addr| b.record_lan_pong(uid, generation, db::now_ms(), addr).map_err(io::Error::other),
            ).unwrap();
            b.mark_lan_presence(&a_uid, generation, "offline", None).unwrap();
            let peer = b.lan_peers().unwrap().pop().unwrap();
            assert_eq!(peer.presence(), Presence::Online);
            assert_eq!(peer.addr, "127.0.0.1:47821");
            assert_eq!(peer.last_sync, None);
        });
        let mut wire = TcpStream::connect(addr).unwrap();
        prepare(&wire).unwrap();
        wire.write_all(PING_TAG).unwrap();
        ping_connection(&mut wire, Role::Client, Some(&b_uid), a_root.path(), |uid| a.lan_ping_peer(uid).map_err(io::Error::other)).unwrap();
        server.join().unwrap();
        let generation = a.lan_peers().unwrap()[0].probing_since;
        let now = db::now_ms();
        a.record_lan_pong(&b_uid, generation, now, None).unwrap();
        let peer = a.lan_peers().unwrap().pop().unwrap();
        assert_eq!(peer.presence(), Presence::Online);
        assert_eq!(peer.last_ping, Some(now));
        assert_eq!(peer.last_seen, Some(now));
        assert_eq!(peer.last_sync, None);
        assert_eq!(a.lan_trust(&b_uid).unwrap().4, 7);
    }

    #[test]
    fn inbound_ping_with_a_different_saved_key_cannot_update_the_address() {
        let client_root = tempfile::tempdir().unwrap();
        let server_root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, source) = listener.accept().unwrap();
        let worker = thread::spawn(move || {
            let err = incoming_ping(
                &mut server, source, server_root.path(),
                |_| Ok(("different key".into(), "192.168.1.20:47821".into(), 1)),
                |_, _, _| panic!("unverified heartbeat must not write"),
            ).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        });
        assert!(ping_connection(&mut client, Role::Client, None, client_root.path(),
            |_| Ok(("different key".into(), "127.0.0.1:47821".into(), 1))).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn accepted_connection_waits_for_the_pairing_header() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        prepare(&server).unwrap();
        server
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();

        // 对端还没发送握手头，读操作应遵守超时，而非立即返回。
        let mut tag = [0; 4];
        let started = Instant::now();
        server.read_exact(&mut tag).unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(75));

        client.write_all(PAIR_TAG).unwrap();
        server.read_exact(&mut tag).unwrap();
        assert_eq!(&tag, PAIR_TAG);
    }

    #[test]
    fn auto_sync_continues_after_offline_peer_and_stops_before_next_peer() {
        let paired = ["offline", "reachable", "not-called"].map(|uid| Peer {
            uid: uid.into(),
            name: uid.into(),
            enabled: true,
            ..Peer::default()
        });
        let ready = std::cell::Cell::new(true);
        let mut attempted = Vec::new();
        sync_paired(
            paired.into(),
            || ready.get(),
            |uid| {
                attempted.push(uid.to_owned());
                if uid == "offline" {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                ready.set(false);
                Ok(())
            },
        );
        assert_eq!(attempted, ["offline", "reachable"]);
    }
}
