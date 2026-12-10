//! LAN 配对与加密收发。发现结果只作为地址提示，不建立信任。
use crate::storage::db::sync::incoming::IncomingDbExt as _;
use crate::storage::db::sync::SyncDbExt as _;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, UdpSocket},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use clip_store::db;
use super::sync_batch::valid_device;
use super::sync_crypto::Keys;
use super::sync_lan;
use super::sync_lan::FrameCodec;
use super::sync_lan::Role;

const WINDOW: Duration = Duration::from_secs(120);
const IO_TIMEOUT: Duration = Duration::from_secs(4);
const SEARCH_INTERVAL: Duration = Duration::from_secs(5);
const PAIR_TAG: &[u8; 4] = b"CLP2";
const PING_TAG: &[u8; 4] = b"CLH1";
static HEARTBEAT: Mutex<Option<(bool, thread::Thread)>> = Mutex::new(None);
const DISCOVERY_PORT: u16 = 47822;
const QUERY: &[u8] = b"CLIPLINE1\0find";
const RESPONSE: &[u8] = b"CLIPLINE1\0here\0";
static LISTENER: Mutex<Option<(u16, thread::Thread)>> = Mutex::new(None);
static PAIR_INBOX: Mutex<Option<mpsc::SyncSender<TcpStream>>> = Mutex::new(None);
pub(super) static TRANSFER: Mutex<()> = Mutex::new(());
static AUTO_SYNC: Mutex<Option<(bool, thread::Thread)>> = Mutex::new(None);
static CARD_QUEUE: Mutex<Vec<(String, Vec<u64>)>> = Mutex::new(Vec::new());
static PAIR_RETRIES: Mutex<PairRetries> = Mutex::new(PairRetries(Vec::new()));
const PAIR_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const PAIR_FAILURE_LIMIT: u8 = 5;
const PAIR_RETRY_CAPACITY: usize = 256;

struct PairRetries(Vec<([u8; 16], u8, Instant)>);

impl PairRetries {
    fn allow(&mut self, uid: [u8; 16], now: Instant) -> bool {
        self.0.retain(|(_, _, until)| now < *until);
        match self.0.iter().find(|(peer, _, _)| *peer == uid) {
            Some((_, failures, _)) => *failures < PAIR_FAILURE_LIMIT,
            None => self.0.len() < PAIR_RETRY_CAPACITY,
        }
    }

    fn failed(&mut self, uid: [u8; 16], now: Instant) {
        if let Some((_, failures, until)) = self.0.iter_mut().find(|(peer, _, _)| *peer == uid) {
            *failures += 1;
            *until = now + PAIR_COOLDOWN;
        } else {
            self.0.push((uid, 1, now + PAIR_COOLDOWN));
        }
    }

    fn clear(&mut self, uid: [u8; 16]) {
        self.0.retain(|(peer, _, _)| *peer != uid);
    }
}

const LAN_SALT: &[u8; 32] = b"ClipLine LAN passphrase v1......";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Peer {
    pub uid: String,
    pub name: String,
    pub addr: String,
    pub enabled: bool,
    pub last_ping: Option<i64>,
    pub last_seen: Option<i64>,
    pub last_sync: Option<i64>,
    pub status: String,
    pub(super) probing_since: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Presence {
    Checking,
    Online,
    Reconnecting,
    Offline,
}

impl Presence {
    fn status(self) -> &'static str {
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
            "offline" => Presence::Offline,
            _ => Presence::Checking,
        }
    }
}

fn presence_at(last_ping: Option<i64>, started: i64, now: i64) -> Presence {
    let age = now.saturating_sub(last_ping.unwrap_or(started));
    match age {
        60_000.. => Presence::Offline,
        30_000.. => Presence::Reconnecting,
        // 24 秒内为新鲜回包；到 30 秒前显示探测中，不抢先进入重连态。
        0..=24_000 if last_ping.is_some() => Presence::Online,
        _ => Presence::Checking,
    }
}

pub(crate) fn peers() -> Option<Vec<Peer>> {
    db::with(|db| db.lan_peers())?.ok()
}

pub(crate) fn disconnect(uid: &str) -> bool {
    update_peer(|db| db.set_lan_peer_enabled(uid, false))
}

pub(crate) fn reconnect(uid: &str) -> bool {
    update_peer(|db| db.set_lan_peer_enabled(uid, true))
}

pub(crate) fn remove(uid: &str) -> bool {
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

fn publish_peers() {
    let _ = db::with(|db| db.lan_peers().map(super::sync_activity::set_lan_peers));
}

fn wake_probe() {
    if let Some((_, worker)) = HEARTBEAT.lock().unwrap().as_ref() {
        worker.unpark();
    }
}

#[derive(Clone)]
pub(crate) enum PairState {
    Waiting,
    Searching(Vec<SocketAddrV4>),
    ManualOnly,
    Found(Vec<SocketAddrV4>),
    Connecting,
    ShowCode(Zeroizing<String>),
    EnterCode,
    Verifying,
    Done,
    Failed(PairFailure),
}

#[derive(Clone, Copy)]
pub(crate) enum PairFailure {
    Listen,
    Network,
    Passphrase,
    Store,
    Timeout,
    Cancelled,
    Code,
    Cooldown,
}

type State = Arc<Mutex<PairState>>;

enum Command {
    Search,
    Connect(SocketAddrV4),
    SubmitCode(Zeroizing<String>),
    Cancel,
}

pub(crate) struct PairJob {
    state: State,
    commands: mpsc::Sender<Command>,
    pub deadline: Instant,
}

impl PairJob {
    pub fn state(&self) -> PairState {
        self.state.lock().unwrap().clone()
    }

    pub fn search(&self) {
        let _ = self.commands.send(Command::Search);
    }
    pub fn connect(&self, addr: SocketAddrV4) {
        let _ = self.commands.send(Command::Connect(addr));
    }
    pub fn submit_code(&self, code: Zeroizing<String>) {
        let mut state = self.state.lock().unwrap();
        if matches!(*state, PairState::EnterCode)
            && sync_lan::valid_pairing_code(&code)
            && self.commands.send(Command::SubmitCode(code)).is_ok()
        {
            *state = PairState::Verifying;
        }
    }
}

impl Drop for PairJob {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Cancel);
    }
}

pub(crate) use sync_lan::valid_pairing_code;

pub(crate) fn address(text: &str, port: u16) -> Option<SocketAddrV4> {
    let addr = text.trim().parse::<SocketAddrV4>().ok().or_else(|| {
        text.trim()
            .parse::<Ipv4Addr>()
            .ok()
            .map(|ip| SocketAddrV4::new(ip, port))
    })?;
    let ip = addr.ip();
    (addr.port() != 0 && (ip.is_private() || ip.is_link_local() || ip.is_loopback()))
        .then_some(addr)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    name: String,
    stream: String,
    port: u16,
    verifier: [u8; 8],
}

fn send_profile(wire: &mut TcpStream, out: &mut FrameCodec, profile: &Profile) -> io::Result<()> {
    out.send(
        wire,
        &serde_json::to_vec(profile).map_err(io::Error::other)?,
    )
}

fn receive_profile(wire: &mut TcpStream, input: &mut FrameCodec) -> io::Result<Profile> {
    let bytes = input.receive(wire)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "Invalid device profile");
    if bytes.len() > 512 {
        return Err(bad());
    }
    let profile: Profile = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if !valid_device(&profile.stream)
        || profile.port == 0
        || profile.name.chars().count() > 40
        || profile.name.chars().any(char::is_control)
    {
        return Err(bad());
    }
    Ok(profile)
}

fn prepare(wire: &TcpStream) -> io::Result<()> {
    // Windows 的连接会继承监听器的非阻塞模式，握手读写需要等待对端。
    wire.set_nonblocking(false)?;
    wire.set_read_timeout(Some(IO_TIMEOUT))?;
    wire.set_write_timeout(Some(IO_TIMEOUT))?;
    wire.set_nodelay(true)
}

pub(super) fn wake(enabled: bool, port: u16, auto: bool) {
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

pub(super) fn nudge() {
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

fn sync_paired(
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

pub(crate) fn queue_cards(uid: &str, ids: Vec<u64>) -> bool {
    let worker = AUTO_SYNC.lock().unwrap().as_ref().map(|(_, worker)| worker.clone());
    let Some(worker) = worker else { return false };
    let mut queue = CARD_QUEUE.lock().unwrap();
    if queue.iter().any(|(target, cards)| target == uid && *cards == ids) { return true; }
    if queue.len() >= 16 { return false; }
    queue.push((uid.to_owned(), ids));
    worker.unpark();
    true
}

pub(crate) fn cards_queued(uid: &str, ids: &[u64]) -> bool {
    CARD_QUEUE.lock().unwrap().iter().any(|(target, cards)| target == uid && cards == ids)
}

fn send_queued_cards() {
    if !HEARTBEAT.lock().unwrap().as_ref().is_some_and(|(on, _)| *on) || paused() { return; }
    let pending = CARD_QUEUE.lock().unwrap().clone();
    if pending.is_empty() { return; }
    let Some(peers) = peers() else { return };
    for (uid, ids) in pending {
        let peer = peers.iter().find(|peer| peer.uid == uid && peer.enabled);
        let finished = match peer {
            Some(peer) if peer.presence() == Presence::Online => match send_cards(&uid, &ids) {
                Ok(()) => true,
                Err(err) => err.kind() == io::ErrorKind::InvalidInput,
            },
            Some(_) => false,
            None => true,
        };
        if finished { CARD_QUEUE.lock().unwrap().retain(|entry| entry != &(uid.clone(), ids.clone())); }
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
            if peer.status != status {
                let _ = database(|db| db.mark_lan_presence(&peer.uid, peer.probing_since, status, None));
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
                    let _ = database(|db| db.mark_lan_presence(&peer.uid, probe.generation, "online", Some(db::now_ms())));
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
                    if probe.failures >= 2 {
                        eprintln!("LAN heartbeat {:?}: {:?}", peer.name, err.kind());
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
        database(|db| db.lan_ping_key(uid))
    })
}

fn ping_connection(
    wire: &mut TcpStream, role: Role, expected: Option<&str>, root: &Path,
    trust: impl FnOnce(&str) -> io::Result<String>,
) -> io::Result<()> {
    wire.set_read_timeout(Some(Duration::from_secs(1)))?;
    wire.set_write_timeout(Some(Duration::from_secs(1)))?;
    let identity = sync_lan::load_identity(root)?;
    let session = sync_lan::exchange_pairing(wire, role, &identity)?;
    let (uid, key) = session.identity();
    let uid = hex(&uid);
    if expected.is_some_and(|want| want != uid) || trust(&uid)? != hex(&key) {
        return Err(invalid());
    }
    let (mut out, mut input) = session.into_verified_session();
    match role {
        Role::Client => {
            out.send(&mut *wire, b"Ping")?;
            if input.receive_limited(wire, 4)?.as_slice() != b"Pong" {
                return Err(invalid());
            }
            Ok(())
        }
        Role::Server => {
            if input.receive_limited(&mut *wire, 4)?.as_slice() != b"Ping" {
                return Err(invalid());
            }
            out.send(wire, b"Pong")
        }
    }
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
    let (transfer_tx, transfer_rx) = mpsc::sync_channel::<TcpStream>(0);
    if thread::Builder::new().name("clipline-lan-receive".into()).spawn(move || {
        while let Ok(mut wire) = transfer_rx.recv() {
            if let Ok(_guard) = TRANSFER.try_lock() {
                let _ = transfer_connection(&mut wire, Role::Server, None, Transfer::Sync { pull_only: false });
            }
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
                    let _ = transfer_tx.try_send(wire);
                }
                PING_TAG => {
                    let _ = ping_connection(&mut wire, Role::Server, None, &clip_store::paths::data_dir(), |uid| {
                        database(|db| db.lan_ping_key(uid))
                    });
                }
                _ => {}
            }
        } else {
            thread::park_timeout(Duration::from_millis(80));
        }
    }
}

pub(crate) fn start(
    name: String,
    port: u16,
    discovery: bool,
    password: Zeroizing<String>,
) -> io::Result<PairJob> {
    let (commands, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(PairState::Waiting));
    let deadline = Instant::now() + WINDOW;
    let status = state.clone();
    thread::Builder::new()
        .name("clipline-lan-pair".into())
        .spawn(move || {
            let result = run(name, port, discovery, password, deadline, &status, &rx);
            *status.lock().unwrap() = match result {
                Ok(()) => PairState::Done,
                Err(reason) => PairState::Failed(reason),
            };
        })?;
    Ok(PairJob {
        state,
        commands,
        deadline,
    })
}

// 只看套接字是否有数据，不消费下一条认证帧；关闭窗口时不用等倒计时。
fn wait_for_code(
    wire: &TcpStream,
    deadline: Instant,
    rx: &mpsc::Receiver<Command>,
    role: Role,
) -> Result<Option<Zeroizing<String>>, PairFailure> {
    use PairFailure::*;
    wire.set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|_| Network)?;
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(Command::Cancel) | Err(mpsc::TryRecvError::Disconnected) => return Err(Cancelled),
            Ok(Command::SubmitCode(code)) if matches!(role, Role::Client) => return Ok(Some(code)),
            _ => {}
        }
        match wire.peek(&mut [0]) {
            Ok(0) => return Err(Cancelled),
            Ok(_) if matches!(role, Role::Server) => return Ok(None),
            Ok(_) => return Err(Network),
            Err(err) if matches!(err.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => return Err(Network),
        }
    }
    Err(Timeout)
}

fn run(
    name: String,
    port: u16,
    discovery: bool,
    password: Zeroizing<String>,
    deadline: Instant,
    state: &State,
    rx: &mpsc::Receiver<Command>,
) -> Result<(), PairFailure> {
    use PairFailure::*;
    if port == 0 || !(8..=1024).contains(&password.len()) || password.chars().count() < 8 {
        return Err(Passphrase);
    }
    let (inbox, incoming) = mpsc::sync_channel(1);
    struct CloseInbox;
    impl Drop for CloseInbox {
        fn drop(&mut self) {
            PAIR_INBOX.lock().unwrap().take();
        }
    }
    let mut slot = PAIR_INBOX.lock().unwrap();
    if slot.is_some() {
        return Err(Listen);
    }
    *slot = Some(inbox);
    let _close = CloseInbox;
    drop(slot);
    let udp = if discovery {
        let socket = discovery_socket(DISCOVERY_PORT).ok();
        if socket.is_none() {
            *state.lock().unwrap() = PairState::ManualOnly;
        }
        socket
    } else {
        None
    };
    let root = clip_store::paths::data_dir();
    let save_password =
        match super::sync_secret::load(&root, super::sync_secret::Slot::LanPassphrase) {
            Ok(saved) if saved.as_slice() != password.as_bytes() => return Err(Passphrase),
            Ok(_) => false,
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(_) => return Err(Store),
        };
    let identity = sync_lan::load_identity(&root).map_err(|_| Store)?;
    let keys = Keys::derive(&password, LAN_SALT).map_err(|_| Passphrase)?;
    let stream = db::with(|db| db.local_sync_stream())
        .and_then(Result::ok)
        .ok_or(Store)?;
    let local = Profile {
        name: name.chars().filter(|c| !c.is_control()).take(40).collect(),
        stream,
        port,
        verifier: keys.verifier(),
    };
    let mut next_search = Instant::now();
    let (mut wire, role) = loop {
        if Instant::now() >= deadline {
            return Err(Timeout);
        }
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(Command::Cancel) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Cancelled);
            }
            Ok(Command::Search) => next_search = Instant::now(),
            Ok(Command::Connect(addr)) => {
                *state.lock().unwrap() = PairState::Connecting;
                let mut wire =
                    TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT).map_err(|_| Network)?;
                prepare(&wire).map_err(|_| Network)?;
                wire.write_all(PAIR_TAG).map_err(|_| Network)?;
                break (wire, Role::Client);
            }
            _ => {}
        }
        if let Ok(wire) = incoming.try_recv() {
            *state.lock().unwrap() = PairState::Connecting;
            break (wire, Role::Server);
        }
        if let Some(udp) = &udp {
            if Instant::now() >= next_search {
                {
                    let mut state = state.lock().unwrap();
                    let previous = if let PairState::Found(found) = &*state { found.clone() } else { Vec::new() };
                    *state = PairState::Searching(previous);
                }
                let target = SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT);
                *state.lock().unwrap() = match search(udp, port, target) {
                    Ok(found) => PairState::Found(found),
                    Err(_) => PairState::ManualOnly,
                };
                // 对端可能稍后开窗；窗口有效期间继续发现，不要求两边同时点按钮。
                next_search = Instant::now() + SEARCH_INTERVAL;
            } else {
                reply(udp, port, None);
            }
        }
    };
    let pending = sync_lan::exchange_pairing(&mut wire, role, &identity).map_err(|_| Network)?;
    // 只按握手已证明的长期身份计数，不信任发现地址或资料里的设备名。
    let (peer, _) = pending.identity();
    if !PAIR_RETRIES.lock().unwrap().allow(peer, Instant::now()) {
        return Err(Cooldown);
    }
    let failed = || PAIR_RETRIES.lock().unwrap().failed(peer, Instant::now());
    let code = match role {
        Role::Client => {
            *state.lock().unwrap() = PairState::EnterCode;
            wait_for_code(&wire, deadline, rx, role)?.ok_or(Network)?
        }
        Role::Server => {
            let code = sync_lan::new_pairing_code().map_err(|_| Network)?;
            *state.lock().unwrap() = PairState::ShowCode(code.clone());
            wait_for_code(&wire, deadline, rx, role)?;
            code
        }
    };
    *state.lock().unwrap() = PairState::Verifying;
    prepare(&wire).map_err(|_| Network)?;
    let (uid, key) = pending.identity();
    let (mut out, mut input) = pending.authenticate(&mut wire, &code).map_err(|error| {
        if error.kind() == io::ErrorKind::PermissionDenied {
            failed();
            Code
        } else {
            Network
        }
    })?;
    send_profile(&mut wire, &mut out, &local).map_err(|_| Network)?;
    let remote = receive_profile(&mut wire, &mut input).map_err(|_| Network)?;
    if remote.verifier != local.verifier {
        failed();
        return Err(Passphrase);
    }
    if Instant::now() >= deadline {
        return Err(Timeout);
    }
    if remote.stream == local.stream {
        return Err(Network);
    }
    if rx.try_iter().any(|command| matches!(command, Command::Cancel)) {
        return Err(Cancelled);
    }
    let addr = std::net::SocketAddr::new(wire.peer_addr().map_err(|_| Network)?.ip(), remote.port);
    if save_password {
        super::sync_secret::save(
            &root,
            super::sync_secret::Slot::LanPassphrase,
            password.as_bytes(),
        )
        .map_err(|_| Store)?;
    }
    db::with(|db| {
        db.register_lan_peer(
            &hex(&uid),
            &remote.name,
            &addr.to_string(),
            &hex(&key),
            &remote.stream,
        )
    })
    .and_then(Result::ok)
    .ok_or(Store)?;
    PAIR_RETRIES.lock().unwrap().clear(peer);
    publish_peers();
    wake_probe();
    Ok(())
}

enum Transfer {
    Sync { pull_only: bool },
    Cards(Vec<SentCard>, bool),
}

pub(crate) fn transfer(uid: &str, pull_only: bool) -> io::Result<()> {
    connect_transfer(uid, Transfer::Sync { pull_only })
}

pub(crate) fn paused() -> bool {
    is_paused(Transport::Lan)
}

fn send_cards(uid: &str, ids: &[u64]) -> io::Result<()> {
    let cards = db::with(|db| db.cards_to_send(ids))
        .ok_or_else(invalid)?
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Card selection no longer available"))?;
    match connect_transfer(uid, Transfer::Cards(cards, true)) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            let legacy = db::with(|db| db.cards_to_send(ids)).ok_or_else(invalid)?.map_err(|_| invalid())?
                .into_iter().map(SentCard::into_legacy).collect();
            connect_transfer(uid, Transfer::Cards(legacy, false))
        }
        result => result,
    }
}

fn connect_transfer(uid: &str, mode: Transfer) -> io::Result<()> {
    let _guard = TRANSFER
        .try_lock()
        .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "LAN transfer busy"))?;
    check_paused(is_paused(Transport::Lan))?;
    if LISTENER.lock().unwrap().is_none() {
        return Err(invalid());
    }
    let (_, _, _, addr, _) = database(|db| db.lan_trust(uid))?;
    let addr = address(&addr, 0).ok_or_else(invalid)?;
    let mut wire = TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT)?;
    prepare(&wire)?;
    wire.write_all(b"CLT1")?;
    transfer_connection(&mut wire, Role::Client, Some(uid), mode)
}

fn check_paused(paused: bool) -> io::Result<()> {
    if paused {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "LAN sync paused",
        ));
    }
    Ok(())
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid LAN sync state or message",
    )
}

fn database<T>(f: impl FnOnce(&mut db::Db) -> rusqlite::Result<T>) -> io::Result<T> {
    db::with(f).ok_or_else(invalid)?.map_err(io::Error::other)
}

fn transfer_connection(
    wire: &mut TcpStream,
    role: Role,
    expected: Option<&str>,
    mode: Transfer,
) -> io::Result<()> {
    check_paused(is_paused(Transport::Lan))?;
    let activity = Round::begin(Transport::Lan);
    let root = clip_store::paths::data_dir();
    let identity = sync_lan::load_identity(&root)?;
    let session = sync_lan::exchange_pairing(wire, role, &identity)?;
    let (uid, key) = session.identity();
    let uid = hex(&uid);
    if expected.is_some_and(|want| want != uid) {
        return Err(invalid());
    }
    let (target, pinned, remote, _, _) = database(|db| db.lan_trust(&uid))?;
    if pinned != hex(&key) {
        return Err(invalid());
    }
    check_paused(activity.stop_requested())?;
    let (out, input) = session.into_verified_session();
    let password = super::sync_secret::load(&root, super::sync_secret::Slot::LanPassphrase)?;
    let keys = Keys::derive(
        std::str::from_utf8(&password).map_err(io::Error::other)?,
        LAN_SALT,
    )
    .map_err(|_| invalid())?;
    drop(password);
    database(crate::storage::db::sync::prepare_sync_journal)?;
    let local = database(|db| db.local_sync_stream())?;
    let mut channel = Channel { wire, out, input };
    let verifier = keys.verifier();
    channel.send(&verifier)?;
    if channel.receive()?.as_slice() != verifier {
        return Err(invalid());
    }
    let round = Lane {
        root: &root,
        keys: &keys,
        target,
        uid: &uid,
        activity: Some(&activity),
        #[cfg(test)]
        isolated: None,
    };
    match (role, mode) {
        (Role::Client, Transfer::Cards(cards, extended)) => {
            if extended {
                // 旧接收端严格校验字段；先确认子操作，再发正文，避免失败后重复发送。
                channel.send(&[3])?;
                match channel.receive() {
                    Ok(reply) if reply.as_slice() == [3] => {}
                    Err(error) if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {
                        return Err(io::Error::new(io::ErrorKind::Unsupported, "Legacy LAN card receiver"));
                    }
                    Ok(_) => return Err(invalid()),
                    Err(error) => return Err(error),
                }
            } else {
                channel.send(&[2])?;
            }
            round.send_cards(&mut channel, &cards)?;
        }
        (Role::Client, Transfer::Sync { pull_only }) => {
            channel.send(&[u8::from(!pull_only)])?;
            if !pull_only {
                round.push(&mut channel, &local)?;
            }
            round.pull(&mut channel, &remote)?;
        }
        (Role::Server, _) => match channel.receive()?.as_slice() {
            [2] => round.receive_cards(&mut channel)?,
            [3] => {
                channel.send(&[3])?;
                round.receive_cards(&mut channel)?;
            }
            [1] => {
                round.pull(&mut channel, &remote)?;
                round.push(&mut channel, &local)?;
            }
            [0] => round.push(&mut channel, &local)?,
            _ => return Err(invalid()),
        },
    }
    database(|db| db.finish_lan_round(target))?;
    publish_peers();
    activity.complete();
    Ok(())
}

use clip_store::settings::SyncChunkSize;
use crate::storage::db::sync::incoming::CARD_SEND_BYTES;
use crate::storage::db::sync::incoming::SentCard;
use crate::storage::db::sync::incoming::file_objects;
use crate::storage::db::sync::incoming::image_object;
use super::sync_activity::Phase;
use super::sync_activity::Round;
use super::sync_activity::Transport;
use super::sync_activity::is_paused;
use super::sync_batch::Batch;
use super::sync_batch::wire_limit;
use super::sync_files::FileObject;
use super::sync_object::ImageObject;
use super::sync_object::ObjectStore;
use std::{collections::BTreeSet, path::Path};

const SIZE: SyncChunkSize = SyncChunkSize::Mb8;
const PIECE: usize = 256 * 1024;
const CARD_WIRE_LIMIT: usize = 3 * CARD_SEND_BYTES;
// 一次显式操作逐批确认，最多处理 32 批，避免单条连接无限占用监听器。
const ROUNDS: usize = 32;

struct Channel<'a> {
    wire: &'a mut TcpStream,
    out: FrameCodec,
    input: FrameCodec,
}
impl Channel<'_> {
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.send(&mut *self.wire, bytes)
    }
    fn receive(&mut self) -> io::Result<Zeroizing<Vec<u8>>> {
        self.input.receive(&mut *self.wire)
    }
    fn send_bytes(&mut self, mut source: impl Read, mut len: u64) -> io::Result<()> {
        let mut buf = Zeroizing::new(vec![0; PIECE]);
        while len > 0 {
            let n = len.min(PIECE as u64) as usize;
            source.read_exact(&mut buf[..n])?;
            self.send(&buf[..n])?;
            len -= n as u64;
        }
        Ok(())
    }
}
struct Pieces<'a, 'b> {
    channel: &'a mut Channel<'b>,
    remaining: u64,
    buf: Zeroizing<Vec<u8>>,
    pos: usize,
}
impl Read for Pieces<'_, '_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.pos == self.buf.len() {
            if self.remaining == 0 {
                return Ok(0);
            }
            self.buf = self.channel.receive()?;
            if self.buf.len() != self.remaining.min(PIECE as u64) as usize {
                return Err(invalid());
            }
            self.remaining -= self.buf.len() as u64;
            self.pos = 0;
        }
        let n = output.len().min(self.buf.len() - self.pos);
        output[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
fn objects(batch: &Batch) -> io::Result<(BTreeSet<ImageObject>, BTreeSet<FileObject>)> {
    let mut images = BTreeSet::new();
    let mut files = BTreeSet::new();
    for change in batch.changes() {
        images.extend(image_object(change).map_err(|_| invalid())?);
        files.extend(file_objects(change).map_err(|_| invalid())?);
    }
    Ok((images, files))
}

struct Lane<'a> {
    root: &'a Path,
    keys: &'a Keys,
    target: i64,
    uid: &'a str,
    activity: Option<&'a Round>,
    #[cfg(test)]
    isolated: Option<&'a Mutex<db::Db>>,
}
impl Lane<'_> {
    fn db<T, E>(&self, f: impl FnOnce(&mut db::Db) -> Result<T, E>) -> io::Result<T> {
        #[cfg(test)]
        if let Some(db) = self.isolated {
            return f(&mut db.lock().unwrap()).map_err(|_| invalid());
        }
        db::with(f).ok_or_else(invalid)?.map_err(|_| invalid())
    }
    fn live(&self) -> io::Result<()> {
        #[cfg(test)]
        let isolated = self.isolated.is_some();
        #[cfg(not(test))]
        let isolated = false;
        if (!isolated && LISTENER.lock().unwrap().is_none())
            || self.db(|db| db.lan_trust(self.uid))?.0 != self.target
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn begin_batch(&self) -> io::Result<()> {
        check_paused(self.activity.is_some_and(Round::stop_requested))?;
        self.live()
    }

    fn send_cards(&self, channel: &mut Channel, cards: &[SentCard]) -> io::Result<()> {
        self.begin_batch()?;
        if let Some(activity) = self.activity {
            activity.phase(Phase::Push);
        }
        let body = Zeroizing::new(serde_json::to_vec(cards).map_err(io::Error::other)?);
        if body.len() > CARD_WIRE_LIMIT {
            return Err(invalid());
        }
        channel.send(&body)?;
        if channel.receive()?.as_slice() != [1] {
            return Err(invalid());
        }
        if let Some(activity) = self.activity {
            activity.committed(Phase::Push);
        }
        Ok(())
    }

    fn receive_cards(&self, channel: &mut Channel) -> io::Result<()> {
        self.begin_batch()?;
        if let Some(activity) = self.activity {
            activity.phase(Phase::Pull);
        }
        let body = channel.receive()?;
        if body.len() > CARD_WIRE_LIMIT {
            return Err(invalid());
        }
        let cards = serde_json::from_slice(&body).map_err(io::Error::other)?;
        self.live()?;
        let inserted = self.db(|db| db.receive_sent_cards(self.uid, cards))?;
        if let Some(activity) = self.activity {
            activity.committed(Phase::Pull);
            if inserted > 0 {
                clip_store::hooks::reload_from_disk();
            }
        }
        channel.send(&[1])
    }

    fn push(&self, channel: &mut Channel, device: &str) -> io::Result<()> {
        if let Some(activity) = self.activity {
            activity.phase(Phase::Push);
        }
        let mut sent = self.db(|db| db.lan_trust(self.uid))?.4;
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let cursor = channel.receive()?;
            check_paused(self.activity.is_some_and(Round::stop_requested))?;
            let after = i64::from_be_bytes(cursor.as_slice().try_into().map_err(|_| invalid())?);
            if after < sent || (after > sent && !self.db(|db| db.valid_lan_cursor(after))?) {
                return Err(invalid());
            }
            let batch = self.db(|db| Batch::read_outgoing(db, after, SIZE))?;
            let Some(batch) = batch else {
                channel.send(&0u32.to_be_bytes())?;
                return Ok(());
            };
            let batch = batch.supported_prefix().map_err(|_| invalid())?;
            let (images, _) = objects(&batch)?;
            let sealed = batch.seal(self.keys, device, SIZE).map_err(|_| invalid())?;
            channel.send(&(sealed.len() as u32).to_be_bytes())?;
            channel.send_bytes(sealed.as_slice(), sealed.len() as u64)?;
            for image in images {
                self.live()?;
                match channel.receive()?.as_slice() {
                    [0] => {}
                    [1] if super::sync_crypto::fits_object(image.bytes, SIZE) => {
                        let file = image.open_source(self.root).map_err(|_| invalid())?;
                        channel.send_bytes(file, image.bytes)?;
                    }
                    _ => return Err(invalid()),
                }
            }
            if channel.receive()?.as_slice() != batch.cursor().to_be_bytes() {
                return Err(invalid());
            }
            self.live()?;
            if !self.db(|db| db.confirm_sync_push(self.target, batch.cursor()))? {
                return Err(invalid());
            }
            sent = batch.cursor();
            if let Some(activity) = self.activity {
                activity.committed(Phase::Push);
            }
        }
        Ok(())
    }
    fn pull(&self, channel: &mut Channel, device: &str) -> io::Result<()> {
        if let Some(activity) = self.activity {
            activity.phase(Phase::Pull);
        }
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let after = self.db(|db| db.sync_pull_cursor(self.target, device))?;
            channel.send(&after.to_be_bytes())?;
            let size = channel.receive()?;
            let len =
                u32::from_be_bytes(size.as_slice().try_into().map_err(|_| invalid())?) as usize;
            if len == 0 {
                return Ok(());
            }
            if len > wire_limit(SIZE) {
                return Err(invalid());
            }
            let mut bytes = Zeroizing::new(vec![0; len]);
            Pieces {
                channel,
                remaining: len as u64,
                buf: Zeroizing::default(),
                pos: 0,
            }
            .read_exact(&mut bytes)?;
            let batch =
                Batch::open(self.keys, device, after, SIZE, &bytes).map_err(|_| invalid())?;
            let end = batch.cursor();
            let batch = batch.supported_prefix().map_err(|_| invalid())?;
            if end != batch.cursor() {
                return Err(invalid());
            }
            drop(bytes);
            let (images, files) = objects(&batch)?;
            for img in &images {
                use std::io::Seek;
                let path = self.root.join(img.relative_path());
                img.reuse_local(self.root);
                self.receive_object(channel, &path, img.bytes, &img.sha)?;
                let mut file = std::fs::File::open(path)?;
                img.verify_format(&mut file).map_err(|_| invalid())?;
                file.rewind()?;
                img.verify(file).map_err(|_| invalid())?;
            }
            // 旧发送端仍为每个文件等一个应答，0 表示接收端无需其字节。
            for _ in files {
                channel.send(&[0])?;
            }
            self.live()?;
            let applied = self
                .db(|db| db.apply_sync_batch_with_images(self.target, device, &batch, &images))?;
            if let Some(activity) = self.activity {
                activity.committed(Phase::Pull);
            }
            #[cfg(test)]
            let isolated = self.isolated.is_some();
            #[cfg(not(test))]
            let isolated = false;
            if !isolated && (applied.changed > 0 || applied.conflicts > 0) {
                clip_store::hooks::reload_from_disk();
            }
            channel.send(&batch.cursor().to_be_bytes())?;
        }
        Ok(())
    }
    fn receive_object(
        &self,
        channel: &mut Channel,
        path: &Path,
        len: u64,
        sha: &[u8; 32],
    ) -> io::Result<()> {
        self.live()?;
        let missing = !path.is_file();
        channel.send(&[u8::from(missing)])?;
        if !missing {
            return Ok(());
        }
        if !super::sync_crypto::fits_object(len, SIZE) {
            return Err(invalid());
        }
        let store = ObjectStore::new(self.root, self.keys, SIZE);
        let reader = Pieces {
            channel,
            remaining: len,
            buf: Zeroizing::default(),
            pos: 0,
        };
        store.stage(reader, len, sha).map_err(|_| invalid())?;
        std::fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
        if !path.is_file() {
            store.restore(path, len, sha).map_err(|_| invalid())?;
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn discovery_socket(port: u16) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn reply(socket: &UdpSocket, port: u16, ignore_port: Option<u16>) {
    let mut request = [0u8; 64];
    for _ in 0..8 {
        let Ok((n, addr)) = socket.recv_from(&mut request) else {
            break;
        };
        if Some(addr.port()) != ignore_port
            && &request[..n] == QUERY
            && address(&addr.to_string(), port).is_some()
        {
            let mut response = RESPONSE.to_vec();
            response.extend_from_slice(&port.to_be_bytes());
            let _ = socket.send_to(&response, addr);
        }
    }
}

fn search(responder: &UdpSocket, port: u16, target: SocketAddrV4) -> io::Result<Vec<SocketAddrV4>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    socket.send_to(QUERY, target)?;
    let local_port = socket.local_addr()?.port();
    let until = Instant::now() + Duration::from_millis(800);
    let mut found = std::collections::BTreeSet::new();
    let mut buf = [0; 64];
    while Instant::now() < until && found.len() < 16 {
        if let Ok((n, std::net::SocketAddr::V4(src))) = socket.recv_from(&mut buf) {
            if let Some(value) = buf[..n]
                .strip_prefix(RESPONSE)
                .and_then(|tail| <[u8; 2]>::try_from(tail).ok())
            {
                let candidate = SocketAddrV4::new(*src.ip(), u16::from_be_bytes(value));
                if address(&candidate.to_string(), port).is_some() {
                    found.insert(candidate);
                }
            }
        }
        // 搜索期间仍能响应另一台设备。避免把自己的广播回包列为设备。
        reply(responder, port, Some(local_port));
    }
    Ok(found.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut db = crate::storage::open_sync_test_db(&root.path().join("test.db")).unwrap();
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
        let mut db = crate::storage::open_sync_test_db(&root.path().join("test.db")).unwrap();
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
        let mut a = crate::storage::open_sync_test_db(&a_root.path().join("a.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&b_root.path().join("b.db")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        a.register_lan_peer(&b_uid, "B", &addr.to_string(), &b_key, "stream-b").unwrap();
        b.register_lan_peer(&a_uid, "A", "127.0.0.1:1", &a_key, "stream-a").unwrap();
        let b_row = a.lan_trust(&b_uid).unwrap().0;
        let conn = rusqlite::Connection::open(a_root.path().join("a.db")).unwrap();
        conn.execute("INSERT INTO sync_cursor(device_row, push_seq, updated_at) VALUES (?1, 7, 0)", [b_row]).unwrap();
        assert!(a.set_lan_peer_enabled(&b_uid, false).unwrap());
        assert!(a.lan_ping_key(&b_uid).is_err());
        assert!(a.set_lan_peer_enabled(&b_uid, true).unwrap());
        let server = thread::spawn(move || {
            let (mut wire, _) = listener.accept().unwrap();
            prepare(&wire).unwrap();
            let mut tag = [0; 4];
            wire.read_exact(&mut tag).unwrap();
            assert_eq!(&tag, PING_TAG);
            ping_connection(&mut wire, Role::Server, None, b_root.path(), |uid| b.lan_ping_key(uid).map_err(io::Error::other)).unwrap();
        });
        let mut wire = TcpStream::connect(addr).unwrap();
        prepare(&wire).unwrap();
        wire.write_all(PING_TAG).unwrap();
        ping_connection(&mut wire, Role::Client, Some(&b_uid), a_root.path(), |uid| a.lan_ping_key(uid).map_err(io::Error::other)).unwrap();
        server.join().unwrap();
        let generation = a.lan_peers().unwrap()[0].probing_since;
        let now = db::now_ms();
        a.mark_lan_presence(&b_uid, generation, "online", Some(now)).unwrap();
        let peer = a.lan_peers().unwrap().pop().unwrap();
        assert_eq!(peer.presence(), Presence::Online);
        assert_eq!(peer.last_ping, Some(now));
        assert_eq!(peer.last_seen, Some(now));
        assert_eq!(peer.last_sync, None);
        assert_eq!(a.lan_trust(&b_uid).unwrap().4, 7);
    }

    #[test]
    fn discovery_returns_the_peer_tcp_port_and_ignores_its_own_query() {
        let responder = discovery_socket(0).unwrap();
        let peer = discovery_socket(0).unwrap();
        let target = |socket: &UdpSocket| {
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port())
        };
        assert!(search(&responder, 47821, target(&responder)).unwrap().is_empty());
        let addr = target(&peer);
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            while stopped.recv_timeout(Duration::from_millis(10)).is_err_and(|e| e == mpsc::RecvTimeoutError::Timeout) {
                reply(&peer, 47829, None);
            }
        });
        let found = search(&responder, 47821, addr).unwrap();
        let _ = stop.send(());
        worker.join().unwrap();
        assert_eq!(found, [SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47829)]);
    }

    #[test]
    fn cancelling_the_displayed_code_does_not_wait_for_the_peer() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Command::Cancel).unwrap();
        assert!(matches!(
            wait_for_code(&server, Instant::now() + WINDOW, &rx, Role::Server),
            Err(PairFailure::Cancelled)
        ));
        drop(client);
        assert!(matches!(
            wait_for_code(&server, Instant::now() + WINDOW, &rx, Role::Server),
            Err(PairFailure::Cancelled)
        ));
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

    #[test]
    fn pairing_cooldown_blocks_sixth_attempt_and_expires_per_identity() {
        let now = Instant::now();
        let mut retries = PairRetries(Vec::new());
        let first = [1; 16];
        let other = [2; 16];
        for _ in 0..5 {
            assert!(retries.allow(first, now));
            retries.failed(first, now);
        }
        assert!(!retries.allow(first, now + Duration::from_secs(599)));
        assert!(retries.allow(other, now + Duration::from_secs(599)));
        assert!(retries.allow(first, now + Duration::from_secs(600)));
    }

    #[test]
    fn successful_pairing_clears_failures_and_full_table_keeps_active_cooldowns() {
        let now = Instant::now();
        let mut retries = PairRetries(Vec::new());
        let first = [0; 16];
        for id in 0..PAIR_RETRY_CAPACITY {
            let uid = (id as u128).to_be_bytes();
            assert!(retries.allow(uid, now));
            retries.failed(uid, now);
        }
        for _ in 0..4 {
            assert!(retries.allow(first, now));
            retries.failed(first, now);
        }
        let new = u128::MAX.to_be_bytes();
        assert!(!retries.allow(new, now));
        retries.clear(1_u128.to_be_bytes());
        assert!(retries.allow(new, now));
        assert!(!retries.allow(first, now));
        retries.failed(new, now);
        retries.clear(new);
        for _ in 0..5 {
            assert!(retries.allow(new, now));
            retries.failed(new, now);
        }
        assert!(!retries.allow(new, now));
    }

    #[test]
    fn pairing_reports_missing_passphrase_without_opening_network() {
        let job = start("fixture".into(), 47821, true, Zeroizing::new(String::new())).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match job.state() {
                PairState::Failed(PairFailure::Passphrase) => break,
                PairState::Waiting if Instant::now() < until => {
                    thread::sleep(Duration::from_millis(10))
                }
                _ => panic!("expected a missing-passphrase failure"),
            }
        }
    }

    #[test]
    fn manual_address_rejects_public_hosts_and_invalid_ports() {
        assert_eq!(address("192.168.1.20", 47821).unwrap().port(), 47821);
        assert!(address("10.0.0.7:5000", 0).is_some());
        for bad in [
            "8.8.8.8",
            "192.168.1.1:0",
            "255.255.255.255",
            "example.org",
            "0.0.0.0",
        ] {
            assert!(address(bad, 47821).is_none(), "{bad}");
        }
    }

    #[test]
    fn selected_card_transfer_does_not_advance_cursors_or_resend_unselected_cards() {
        let temp = tempfile::tempdir().unwrap();
        let a_root = temp.path().join("a");
        let b_root = temp.path().join("b");
        let mut a = crate::storage::open_sync_test_db(&a_root.join("data.db")).unwrap();
        let mut b = crate::storage::open_sync_test_db(&b_root.join("data.db")).unwrap();
        let a_stream = a.local_sync_stream().unwrap();
        let b_stream = b.local_sync_stream().unwrap();
        a.register_lan_peer("B", "B", "127.0.0.1:1", "b-key", &b_stream)
            .unwrap();
        b.register_lan_peer("A", "A", "127.0.0.1:1", "a-key", &a_stream)
            .unwrap();
        let source = rusqlite::Connection::open(a_root.join("data.db")).unwrap();
        let full = "全文".repeat(200);
        for (id, kind, text) in [
            (1, 0, full.as_str()),
            (2, 0, "不发送"),
            (3, 4, "附件"),
            (4, 2, "#010203"),
        ] {
            source.execute("INSERT INTO item(id,uid,kind,ts,updated_at,text) VALUES(?1, 'src-' || ?1, ?2, 1, 1, ?3)", rusqlite::params![id, kind, text]).unwrap();
        }
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        assert!(a.cards_to_send(&[1, 3]).is_err());
        assert!(a.cards_to_send(&[1, 999]).is_err());
        let cards = a.cards_to_send(&[1, 4]).unwrap();
        let target_a = a.lan_trust("B").unwrap().0;
        let target_b = b.lan_trust("A").unwrap().0;
        let a = Mutex::new(a);
        let b = Mutex::new(b);
        let keys = Keys::expand(&[25; 32]).unwrap();
        let a_lane = Lane {
            root: &a_root,
            keys: &keys,
            target: target_a,
            uid: "B",
            activity: None,
            isolated: Some(&a),
        };
        let b_lane = Lane {
            root: &b_root,
            keys: &keys,
            target: target_b,
            uid: "A",
            activity: None,
            isolated: Some(&b),
        };
        let run = || {
            thread::scope(|scope| {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let mut local = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                let (mut remote, _) = listener.accept().unwrap();
                prepare(&local).unwrap();
                prepare(&remote).unwrap();
                let session_keys = Zeroizing::new([137; 64]);
                let (out, input) = FrameCodec::pair(&session_keys, Role::Server);
                let lane = &b_lane;
                let receiver = scope.spawn(move || {
                    lane.receive_cards(&mut Channel {
                        wire: &mut remote,
                        out,
                        input,
                    })
                });
                let (out, input) = FrameCodec::pair(&session_keys, Role::Client);
                a_lane
                    .send_cards(
                        &mut Channel {
                            wire: &mut local,
                            out,
                            input,
                        },
                        &cards,
                    )
                    .unwrap();
                receiver.join().unwrap().unwrap();
            })
        };
        run();
        let imported = rusqlite::Connection::open(b_root.join("data.db")).unwrap();
        let id: i64 = imported
            .query_row("SELECT id FROM item WHERE text = ?1", [&full], |r| r.get(0))
            .unwrap();
        b.lock()
            .unwrap()
            .update_text(id as u64, "接收后编辑")
            .unwrap();
        run();
        let mut q = imported
            .prepare("SELECT text FROM item WHERE deleted_at IS NULL ORDER BY id")
            .unwrap();
        let texts: Vec<String> = q
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(texts, ["接收后编辑", "#010203"]);
        assert_eq!(a.lock().unwrap().lan_trust("B").unwrap().4, 0);
        assert_eq!(
            b.lock()
                .unwrap()
                .sync_pull_cursor(target_b, &a_stream)
                .unwrap(),
            0
        );
    }

    #[test]
    fn tcp_round_trip_commits_and_resumes_with_isolated_databases() {
        let temp = tempfile::tempdir().unwrap();
        let a_root = temp.path().join("a");
        let b_root = temp.path().join("b");
        let open = |root: &Path| crate::storage::open_sync_test_db(&root.join("data.db")).unwrap();
        let mut a = open(&a_root);
        let mut b = open(&b_root);
        let a_stream = a.local_sync_stream().unwrap();
        let b_stream = b.local_sync_stream().unwrap();
        a.register_lan_peer("B", "B", "127.0.0.1:1", "b-key", &b_stream)
            .unwrap();
        b.register_lan_peer("A", "A", "127.0.0.1:1", "a-key", &a_stream)
            .unwrap();
        assert!(
            b.register_lan_peer("A", "A", "127.0.0.1:1", "wrong-key", &a_stream)
                .is_err()
        );
        let target_a = a.lan_trust("B").unwrap().0;
        let target_b = b.lan_trust("A").unwrap().0;
        use sha2::{Digest, Sha256};
        let png = b"\x89PNG\r\n\x1a\nfixture";
        let sha = format!("{:x}", Sha256::digest(png));
        let image = ImageObject::new(&sha, png.len() as u64, "image/png").unwrap();
        for (root, text) in [(&a_root, "first"), (&b_root, "other")] {
            let source = root.join(format!("data/images/{}/{sha}.png", &sha[..2]));
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(&source, png).unwrap();
            let fixture = rusqlite::Connection::open(root.join("data.db")).unwrap();
            fixture
                .execute(
                    "INSERT INTO item(uid,kind,ts,updated_at,text) VALUES(?1,0,1,1,?1)",
                    [text],
                )
                .unwrap();
            let picture = format!("{text}-picture");
            let uid = format!("{text}-asset");
            fixture.execute("INSERT INTO asset(uid,sha256,kind,rel_path,mime,width,bytes,ref_count,created_at,updated_at) VALUES(?1,?2,1,?3,'image/png',1,?4,1,1,1)", rusqlite::params![uid, sha, source.strip_prefix(root).unwrap().to_str().unwrap(), png.len() as i64]).unwrap();
            fixture
                .execute(
                    "INSERT INTO item(uid,kind,ts,updated_at) VALUES(?1,3,1,1)",
                    [&picture],
                )
                .unwrap();
            fixture
                .execute(
                    "INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES(?1,?2,1)",
                    [&picture, &uid],
                )
                .unwrap();
        }
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let a = Mutex::new(a);
        let b = Mutex::new(b);
        let keys = Keys::expand(&[25; 32]).unwrap();
        let a_lane = Lane {
            root: &a_root,
            keys: &keys,
            target: target_a,
            uid: "B",
            activity: None,
            isolated: Some(&a),
        };
        let b_lane = Lane {
            root: &b_root,
            keys: &keys,
            target: target_b,
            uid: "A",
            activity: None,
            isolated: Some(&b),
        };
        let run = || {
            thread::scope(|scope| {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let mut local = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                let (mut remote, _) = listener.accept().unwrap();
                prepare(&local).unwrap();
                prepare(&remote).unwrap();
                let session_keys = Zeroizing::new([137; 64]);
                let (out, input) = FrameCodec::pair(&session_keys, Role::Server);
                let a_stream = &a_stream;
                let b_stream = &b_stream;
                let b_lane = &b_lane;
                let join = scope.spawn(move || {
                    let mut channel = Channel {
                        wire: &mut remote,
                        out,
                        input,
                    };
                    b_lane.pull(&mut channel, a_stream)?;
                    b_lane.push(&mut channel, b_stream)
                });
                let (out, input) = FrameCodec::pair(&session_keys, Role::Client);
                let mut channel = Channel {
                    wire: &mut local,
                    out,
                    input,
                };
                a_lane.push(&mut channel, a_stream).unwrap();
                a_lane.pull(&mut channel, b_stream).unwrap();
                join.join().unwrap().unwrap();
            })
        };
        run();
        assert_eq!(b.lock().unwrap().count_items(), 3);
        assert_eq!(a.lock().unwrap().count_items(), 3);
        for (root, original) in [(&a_root, "first-picture"), (&b_root, "other-picture")] {
            let conn = rusqlite::Connection::open(root.join("data.db")).unwrap();
            let picture = conn
                .prepare("SELECT item_uid FROM item_image")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(picture, [original]);
            assert_eq!(
                std::fs::read(root.join(image.relative_path())).unwrap(),
                png
            );
        }
        assert!(a.lock().unwrap().lan_trust("B").unwrap().4 > 0);
        run();
        assert_eq!(b.lock().unwrap().count_items(), 3);
        assert_eq!(a.lock().unwrap().count_items(), 3);
        assert_eq!(a.lock().unwrap().pending_sync_conflicts().unwrap(), 0);
        b.lock().unwrap().set_lan_peer_enabled("A", false).unwrap();
        assert!(b_lane.live().is_err());
    }
}
