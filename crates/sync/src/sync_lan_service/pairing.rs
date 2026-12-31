use super::{IO_TIMEOUT, LAN_SALT, hex, prepare};
use super::peers::{publish_peers, wake_probe};
use crate::db::sync::SyncDbExt as _;
use crate::sync_batch::valid_device;
use crate::sync_crypto::Keys;
use crate::sync_lan::{self, FrameCodec, Role};
use clip_store::db;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const WINDOW: Duration = Duration::from_secs(120);

const SEARCH_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const PAIR_TAG: &[u8; 4] = b"CLP2";

const DISCOVERY_PORT: u16 = 47822;
const QUERY: &[u8] = b"CLIPLINE1\0find";
const RESPONSE: &[u8] = b"CLIPLINE1\0here\0";

pub(super) static PAIR_INBOX: Mutex<Option<mpsc::SyncSender<TcpStream>>> = Mutex::new(None);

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

#[derive(Clone)]
pub enum PairState {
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
pub enum PairFailure {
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

pub struct PairJob {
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

pub use sync_lan::valid_pairing_code;

pub fn address(text: &str, port: u16) -> Option<SocketAddrV4> {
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

pub fn start(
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
        match crate::sync_secret::load(&root, crate::sync_secret::Slot::LanPassphrase) {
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
                let targets = clip_win::network::lan_broadcasts().into_iter()
                    .map(|ip| SocketAddrV4::new(ip, DISCOVERY_PORT))
                    .collect::<Vec<_>>();
                *state.lock().unwrap() = match search(udp, port, &targets) {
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
        crate::sync_secret::save(
            &root,
            crate::sync_secret::Slot::LanPassphrase,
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

fn search(responder: &UdpSocket, port: u16, targets: &[SocketAddrV4]) -> io::Result<Vec<SocketAddrV4>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    // 指向各网段的广播由 Windows 选中对应网卡，全局广播可能走虚拟网卡。
    let mut sent = false;
    for target in targets {
        sent |= socket.send_to(QUERY, target).is_ok();
    }
    if !sent {
        socket.send_to(QUERY, SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT))?;
    }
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
    use std::net::TcpListener;

    #[test]
    fn discovery_returns_the_peer_tcp_port_and_ignores_its_own_query() {
        let responder = discovery_socket(0).unwrap();
        let peer = discovery_socket(0).unwrap();
        let target = |socket: &UdpSocket| {
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port())
        };
        assert!(search(&responder, 47821, &[target(&responder)]).unwrap().is_empty());
        let addr = target(&peer);
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            while stopped.recv_timeout(Duration::from_millis(10)).is_err_and(|e| e == mpsc::RecvTimeoutError::Timeout) {
                reply(&peer, 47829, None);
            }
        });
        let unavailable = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
        let found = search(&responder, 47821, &[unavailable, addr]).unwrap();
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
}
