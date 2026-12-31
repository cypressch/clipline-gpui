use super::{IO_TIMEOUT, LAN_SALT, database, hex, invalid, prepare};
use super::pairing::address;
use super::peers::publish_peers;
use super::service::LISTENER;
use crate::db::sync::SyncDbExt as _;
use crate::db::sync::incoming::IncomingDbExt as _;
use crate::sync_crypto::Keys;
use crate::sync_lan::{self, FrameCodec, Role};
use clip_store::db;
use std::{io::{self, Read, Write}, net::TcpStream, sync::Mutex};
use zeroize::Zeroizing;

use clip_store::settings::SyncChunkSize;
use crate::db::sync::incoming::CARD_SEND_BYTES;
use crate::db::sync::incoming::SentCard;
#[cfg(test)]
use crate::db::sync::incoming::file_objects;
#[cfg(test)]
use crate::db::sync::incoming::image_object;
use crate::sync_activity::{Failure, ManualLanEventKind, record_manual_lan};
use crate::sync_activity::Phase;
use crate::sync_activity::Round;
use crate::sync_activity::Transport;
use crate::sync_activity::is_paused;
#[cfg(test)]
use crate::sync_batch::Batch;
use crate::sync_batch::wire_limit;
#[cfg(test)]
use crate::sync_files::FileObject;
#[cfg(test)]
use crate::sync_object::ImageObject;
use crate::sync_object::ObjectStore;
#[cfg(test)]
use std::collections::BTreeSet;
use std::path::Path;

pub static TRANSFER: Mutex<()> = Mutex::new(());

mod v2;

pub(super) enum Transfer {
    Sync,
    V2 { pull_only: bool, code_marks: bool },
    CodeMarks { pull_only: bool, verify: bool },
    Cards { cards: Vec<SentCard>, ids: Vec<u64>, extended: bool },
}

impl Transfer {
    fn is_clt2(&self) -> bool {
        matches!(self, Transfer::V2 { .. })
    }
}

pub fn transfer(uid: &str, pull_only: bool) -> io::Result<()> {
    let result = match connect_transfer(uid, Transfer::V2 { pull_only, code_marks: true }) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            eprintln!("LAN sync: CLT3 unavailable, trying CLT2");
            connect_transfer(uid, Transfer::V2 { pull_only, code_marks: false })
        }
        result => result,
    };
    if let Err(err) = &result {
        eprintln!("LAN sync: {:?}: {err}", err.kind());
    }
    result
}

fn at_stage(stage: &'static str) -> impl FnOnce(io::Error) -> io::Error {
    move |err| io::Error::new(err.kind(), format!("{stage}: {err}"))
}

pub fn paused() -> bool {
    is_paused(Transport::Lan)
}

pub(super) fn send_cards(uid: &str, ids: &[u64]) -> io::Result<()> {
    send_cards_with(
        uid,
        ids,
        || {
            db::with(|db| db.cards_to_send(ids))
                .ok_or_else(invalid)?
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Card selection no longer available"))
        },
        connect_transfer,
    )
}

fn send_cards_with(
    uid: &str,
    ids: &[u64],
    load: impl Fn() -> io::Result<Vec<SentCard>>,
    mut connect: impl FnMut(&str, Transfer) -> io::Result<()>,
) -> io::Result<()> {
    let cards = load()?;
    match connect(uid, Transfer::Cards { cards, ids: ids.to_vec(), extended: true }) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            record_manual_lan(uid, ManualLanEventKind::FallbackToLegacy);
            let result = load()
                .map_err(|_| invalid())
                .and_then(|cards| {
                    let cards = cards.into_iter().map(SentCard::into_legacy).collect();
                    connect(uid, Transfer::Cards { cards, ids: ids.to_vec(), extended: false })
                });
            if let Err(error) = &result {
                record_manual_lan(uid, ManualLanEventKind::LegacyFailed(legacy_failure(error.kind())));
            }
            result
        }
        result => result,
    }
}

fn legacy_failure(kind: io::ErrorKind) -> Failure {
    use io::ErrorKind::*;
    let reason = match kind {
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe | NotConnected => {
            ("连接中断", "Connection interrupted")
        }
        TimedOut => ("连接或传输超时", "Connection or transfer timed out"),
        ConnectionRefused => ("连接被拒绝", "Connection refused"),
        WouldBlock => ("传输忙或等待超时", "Transfer busy or wait timed out"),
        Interrupted => ("传输已暂停或中断", "Transfer paused or interrupted"),
        InvalidData | InvalidInput => ("本地状态或对端数据无效", "Invalid local state or peer data"),
        _ => ("旧包重试未完成", "Legacy retry did not complete"),
    };
    Failure {
        stage: ("局域网旧包回退", "LAN legacy fallback"),
        reason,
        http: None,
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
    let mut wire = TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT).map_err(at_stage("connect"))?;
    prepare(&wire)?;
    wire.write_all(match mode {
        Transfer::V2 { code_marks: true, .. } => b"CLT3",
        Transfer::V2 { .. } => b"CLT2",
        _ => b"CLT1",
    })?;
    let migrate = mode.is_clt2();
    let verify = matches!(mode, Transfer::V2 { code_marks: true, .. });
    transfer_connection(&mut wire, Role::Client, Some(uid), mode).map_err(at_stage("field or card transfer"))?;
    if migrate && database(|db| clip_store::db::code_marks::legacy(db.connection()))? {
        drop(wire);
        let mut wire = TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT).map_err(at_stage("legacy code marks connect"))?;
        prepare(&wire)?;
        wire.write_all(b"CLC1")?;
        // 旧标识日志是独立通道，CLT2 对端也可能支持。未支持时保留迁移断点。
        match transfer_connection(&mut wire, Role::Client, Some(uid), Transfer::CodeMarks { pull_only: true, verify }) {
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                eprintln!("LAN sync: legacy code marks protocol unavailable; verification pending");
            }
            result => result.map_err(at_stage("legacy code marks verification"))?,
        }
    }
    Ok(())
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

pub(super) fn transfer_connection(
    wire: &mut TcpStream,
    role: Role,
    expected: Option<&str>,
    mode: Transfer,
) -> io::Result<()> {
    check_paused(is_paused(Transport::Lan))?;
    let activity = Round::begin(Transport::Lan);
    let root = clip_store::paths::data_dir();
    let identity = sync_lan::load_identity(&root)?;
    if matches!((&mode, role), (Transfer::CodeMarks { .. }, Role::Client)) {
        let mut ack = [0; 4];
        match wire.read_exact(&mut ack) {
            Ok(()) if &ack == b"CLC1" => {},
            Err(err) if !matches!(err.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) => return Err(err),
            _ => return Err(io::Error::new(io::ErrorKind::Unsupported, "No LAN code-mark v1 support")),
        }
    }
    if mode.is_clt2() && matches!(role, Role::Client) {
        let mut ack = [0; 4];
        wire.read_exact(&mut ack).map_err(|error| {
            if matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset) {
                io::Error::new(io::ErrorKind::Unsupported, "No LAN v2 support")
            } else {
                error
            }
        })?;
        let expected_tag = if matches!(mode, Transfer::V2 { code_marks: true, .. }) {
            b"CLT3"
        } else { b"CLT2" };
        if &ack != expected_tag { return Err(invalid()); }
    }
    let session = sync_lan::exchange_pairing(wire, role, &identity).map_err(at_stage("device handshake"))?;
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
    let password = crate::sync_secret::load(&root, crate::sync_secret::Slot::LanPassphrase)?;
    let keys = Keys::derive(
        std::str::from_utf8(&password).map_err(io::Error::other)?,
        LAN_SALT,
    )
    .map_err(|_| invalid())?;
    drop(password);
    let local = database(|db| db.local_sync_stream())?;
    let mut channel = Channel { wire, out, input };
    let verifier = keys.verifier();
    channel.send(&verifier)?;
    if channel.receive()?.as_slice() != verifier {
        return Err(invalid());
    }
    if let Transfer::CodeMarks { pull_only, verify } = mode {
        let result = match role {
            Role::Client => {
                channel.send(&[u8::from(!pull_only)])?;
                if !pull_only { send_code_marks(&mut channel, &activity)?; }
                let before = database(|db| db.code_mark_cursor(&format!("lan/{uid}/{remote}")))?;
                receive_code_marks(&mut channel, &uid, &remote, &activity)?;
                let after = database(|db| db.code_mark_cursor(&format!("lan/{uid}/{remote}")))?;
                // CLT2 对端仍可能写入旧日志，空批不能作为退役确认。
                if verify && before == after {
                    database(|db| clip_store::db::code_marks::mark_verified(db.connection(), "lan", &uid))?;
                }
                Ok(())
            }
            Role::Server => {
                match channel.receive()?.as_slice() {
                    [0] => {},
                    [1] if database(|db| clip_store::db::code_marks::legacy(db.connection()))? =>
                        receive_code_marks(&mut channel, &uid, &remote, &activity)?,
                    _ => return Err(invalid()),
                }
                send_code_marks(&mut channel, &activity)
            }
        };
        if result.is_ok() { activity.complete(); }
        return result.map_err(|err| io::Error::new(err.kind(), format!("LAN code marks: {err}")));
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
    if mode.is_clt2() {
        database(|db| crate::sync_v2::field_join::ensure_lan(db.connection()))?;
        round.sync_v2(&mut channel, role, matches!(&mode, Transfer::V2 { pull_only: false, .. }), &local, &remote,
            matches!(&mode, Transfer::V2 { code_marks: true, .. }))?;
        activity.complete();
        return Ok(());
    }
    match (role, mode) {
        (_, Transfer::V2 { .. }) => unreachable!(),
        (Role::Client, Transfer::CodeMarks { .. }) => unreachable!(),
        (Role::Client, Transfer::Cards { cards, ids, extended }) => {
            activity.manual_lan(&uid, ids);
            round.send_cards(&mut channel, &cards, extended)?;
        }
        (Role::Client, Transfer::Sync) => return Err(invalid()),
        (Role::Server, _) => match channel.receive()?.as_slice() {
            [2] => round.receive_cards(&mut channel)?,
            [3] => {
                channel.send(&[3])?;
                round.receive_cards(&mut channel)?;
            }
            [0] | [1] => return Err(io::Error::new(io::ErrorKind::Unsupported, "LAN peer requires CLT2")),
            _ => return Err(invalid()),
        },
    }
    database(|db| db.finish_lan_round(target))?;
    publish_peers();
    activity.complete();
    Ok(())
}

const CODE_STEPS: usize = 32;
const CODE_LIMIT: usize = 4096;

fn send_code_marks(channel: &mut Channel<'_>, activity: &Round) -> io::Result<()> {
    send_code_marks_with(channel, || check_paused(activity.stop_requested()), |after| database(|db| db.code_mark_after(after)))
}

fn send_code_marks_with(
    channel: &mut Channel<'_>,
    check: impl Fn() -> io::Result<()>,
    next: impl Fn(i64) -> io::Result<Option<(i64, clip_store::db::code_marks::CodeMark)>>,
) -> io::Result<()> {
    let cursor = channel.input.receive_limited(&mut *channel.wire, 8)?;
    let mut after = i64::from_be_bytes(cursor.as_slice().try_into().map_err(|_| invalid())?);
    if after < 0 { return Err(invalid()); }
    for _ in 0..CODE_STEPS {
        check()?;
        let Some((seq, mark)) = next(after)? else { break };
        let bytes = serde_json::to_vec(&(seq, mark)).map_err(io::Error::other)?;
        if bytes.len() > CODE_LIMIT { return Err(invalid()); }
        channel.send(&bytes)?;
        if channel.input.receive_limited(&mut *channel.wire, 8)?.as_slice() != seq.to_be_bytes() { return Err(invalid()); }
        after = seq;
    }
    channel.send(&[])
}

fn receive_code_marks(channel: &mut Channel<'_>, uid: &str, remote: &str, activity: &Round) -> io::Result<()> {
    let stream = format!("lan/{uid}/{remote}");
    let after = database(|db| db.code_mark_cursor(&stream))?;
    let mut changed = false;
    let result = receive_code_marks_with(channel, after, || check_paused(activity.stop_requested()), |seq, mark| {
        changed |= database(|db| db.receive_code_mark(&stream, seq, mark))?;
        Ok(())
    });
    if changed { clip_store::hooks::reload_from_disk(); }
    result
}

fn receive_code_marks_with(
    channel: &mut Channel<'_>, after: i64, check: impl Fn() -> io::Result<()>,
    mut apply: impl FnMut(i64, &clip_store::db::code_marks::CodeMark) -> io::Result<()>,
) -> io::Result<()> {
    channel.send(&after.to_be_bytes())?;
    for index in 0..=CODE_STEPS {
        check()?;
        let bytes = channel.input.receive_limited(&mut *channel.wire, CODE_LIMIT)?;
        if bytes.is_empty() { return Ok(()); }
        if index == CODE_STEPS { return Err(invalid()); }
        let (seq, mark) = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        apply(seq, &mark)?;
        channel.send(&seq.to_be_bytes())?;
    }
    Err(invalid())
}

#[test]
fn code_marks_resume_on_a_new_lan_connection() {
    use clip_store::db::code_marks::CodeChoice;
    use clip_core::model::{ClipItem, Kind};
    use std::net::TcpListener;

    let dir = tempfile::tempdir().unwrap();
    let mut sender = db::Db::open_legacy_fixture(&dir.path().join("sender.db"), None).unwrap();
    let mut receiver = db::Db::open_legacy_fixture(&dir.path().join("receiver.db"), None).unwrap();
    let body = "fn demo() {\r\n\tprintln!(\"中文🧪\");\r\n}\r\n";
    let mut item = ClipItem::fresh(1, Kind::Text, body.into(), None, vec![], 0, None, None);
    sender.insert_item(&mut item, body).unwrap();
    receiver.insert_item(&mut item, body).unwrap();
    sender.set_code_choice(1, body, CodeChoice::Code(Some("python".into()))).unwrap();
    sender.set_code_choice(1, body, CodeChoice::Text).unwrap();
    let exchange = |interrupt: bool| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let after = receiver.code_mark_cursor("test").unwrap();
        let sender_path = dir.path().join("sender.db");
        std::thread::scope(|scope| {
            let client = scope.spawn(move || {
                let sender = db::Db::open_legacy_fixture(&sender_path, None).unwrap();
                let mut wire = TcpStream::connect(addr).unwrap();
                prepare(&wire).unwrap();
                let (out, input) = FrameCodec::pair(&Zeroizing::new([7; 64]), Role::Client);
                send_code_marks_with(&mut Channel { wire: &mut wire, out, input }, || Ok(()),
                    |after| sender.code_mark_after(after).map_err(io::Error::other))
            });
            let (mut wire, _) = listener.accept().unwrap();
            prepare(&wire).unwrap();
            let (out, input) = FrameCodec::pair(&Zeroizing::new([7; 64]), Role::Server);
            let result = receive_code_marks_with(&mut Channel { wire: &mut wire, out, input }, after, || Ok(()), |seq, mark| {
                if interrupt && seq > 1 { return Err(io::ErrorKind::Interrupted.into()); }
                receiver.receive_code_mark("test", seq, mark).map_err(io::Error::other)?;
                Ok(())
            });
            drop(wire);
            assert_eq!(result.is_err(), interrupt);
            assert_eq!(client.join().unwrap().is_err(), interrupt);
        });
    };
    exchange(true);
    assert_eq!(receiver.code_mark_cursor("test").unwrap(), 1);
    assert_eq!(receiver.code_language(1).unwrap().as_deref(), Some("python"));
    exchange(false);
    assert_eq!(receiver.code_mark_cursor("test").unwrap(), 2);
    assert_eq!(receiver.code_choice(1).unwrap(), Some(CodeChoice::Text));
    assert_eq!(receiver.text_of(1).as_deref(), Some(body));
}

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
#[cfg(test)]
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

    #[cfg(test)]
    fn require_v1(&self) -> io::Result<()> {
        check_paused(!self.db(|db| clip_store::db::sync_v2::v1_writable(db.connection()))?)
    }

    fn send_cards(&self, channel: &mut Channel, cards: &[SentCard], extended: bool) -> io::Result<()> {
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
        self.begin_batch()?;
        if let Some(activity) = self.activity {
            activity.phase(Phase::Push);
        }
        let body = Zeroizing::new(serde_json::to_vec(cards).map_err(io::Error::other)?);
        if body.len() > CARD_WIRE_LIMIT {
            return Err(invalid());
        }
        if let Some(activity) = self.activity {
            channel.out.send_observed(&mut *channel.wire, &body, |sent, total| {
                activity.manual_bytes(sent, total);
            })?;
        } else {
            channel.send(&body)?;
        }
        if channel.receive()?.as_slice() != [1] {
            return Err(invalid());
        }
        // 对端已提交收卡事务，本地收尾失败也不撤销已收到的确认。
        record_manual_lan(self.uid, ManualLanEventKind::Delivered { extended });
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
        let received = self.db(|db| db.receive_sent_cards(self.uid, cards))?;
        if let Some(activity) = self.activity {
            activity.committed(Phase::Pull);
            if received.refresh || !received.uids.is_empty() {
                clip_store::hooks::reload_from_disk();
            }
            if !received.uids.is_empty() {
                clip_store::hooks::manual_cards_received(&received.uids);
            }
        }
        channel.send(&[1])
    }

    #[cfg(test)]
    fn push(&self, channel: &mut Channel, device: &str) -> io::Result<()> {
        self.require_v1()?;
        use crate::db::sync::device_scope;
        if let Some(activity) = self.activity {
            activity.phase(Phase::Push);
        }
        let mut sent = self.db(|db| db.lan_trust(self.uid))?.4;
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let cursor = channel.receive()?;
            check_paused(self.activity.is_some_and(Round::stop_requested))?;
            let after = i64::from_be_bytes(cursor.as_slice().try_into().map_err(|_| invalid())?);
            let peer = self.db(|db| db.lan_trust(self.uid))?.2;
            let batch = self.db(|db| device_scope::outgoing_v1(db, self.target, &peer, sent, after, SIZE))?;
            let Some(batch) = batch else {
                channel.send(&0u32.to_be_bytes())?;
                return Ok(());
            };
            let (images, _) = objects(&batch)?;
            let sealed = batch.seal(self.keys, device, SIZE).map_err(|_| invalid())?;
            channel.send(&(sealed.len() as u32).to_be_bytes())?;
            channel.send_bytes(sealed.as_slice(), sealed.len() as u64)?;
            for image in images {
                self.live()?;
                match channel.receive()?.as_slice() {
                    [0] => {}
                    [1] if crate::sync_crypto::fits_object(image.bytes, SIZE) => {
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
            self.db(|db| device_scope::acknowledge(db, self.target, after, batch.cursor()))?;
            sent = batch.cursor();
            if let Some(activity) = self.activity {
                activity.committed(Phase::Push);
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn pull(&self, channel: &mut Channel, device: &str) -> io::Result<()> {
        self.require_v1()?;
        use crate::db::sync::{device_scope, incoming::apply_lan_batch};
        if let Some(activity) = self.activity {
            activity.phase(Phase::Pull);
        }
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let (after, scope) = self.db(|db| Ok::<_, crate::db::sync::incoming::Error>((
                db.sync_pull_cursor(self.target, device)?, None,
            )))?;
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
            let (skips, duplicates) = self.db(|db| device_scope::receive_plan(db, self.target, scope, &batch))?;
            let mut needed = BTreeSet::new();
            for (index, change) in batch.changes().iter().enumerate() {
                if !skips.contains_key(&index) && !duplicates.contains(&index) {
                    needed.extend(image_object(change).map_err(|_| invalid())?);
                }
            }
            for img in &images {
                if !needed.contains(img) {
                    channel.send(&[0])?;
                    continue;
                }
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
                .db(|db| apply_lan_batch(db, self.target, device, &batch, &needed, &skips))?;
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
        if !crate::sync_crypto::fits_object(len, SIZE) {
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

#[cfg(test)]
mod scope_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::{Ipv4Addr, TcpListener}, thread};

    #[test]
    fn selected_card_transfer_does_not_advance_cursors_or_resend_unselected_cards() {
        let temp = tempfile::tempdir().unwrap();
        let a_root = temp.path().join("a");
        let b_root = temp.path().join("b");
        let mut a = crate::open_sync_test_db(&a_root.join("data.db")).unwrap();
        let mut b = crate::open_sync_test_db(&b_root.join("data.db")).unwrap();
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
        let run = |legacy_only, drop_legacy_receipt| {
            send_cards_with("B", &[1, 4], || a_lane.db(|db| db.cards_to_send(&[1, 4])), |uid, mode| {
                assert_eq!(uid, a_lane.uid);
                let Transfer::Cards { cards, extended, .. } = mode else { unreachable!() };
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
                        let mut channel = Channel { wire: &mut remote, out, input };
                        if legacy_only && extended {
                            assert_eq!(channel.receive().unwrap().as_slice(), [3]);
                            // 模拟只识别 [2] 的接收端，未确认扩展操作就关闭连接。
                            return Ok(());
                        }
                        if legacy_only {
                            assert_eq!(channel.receive().unwrap().as_slice(), [2]);
                            if drop_legacy_receipt {
                                channel.receive()?;
                                return Ok(());
                            }
                        } else {
                            assert_eq!(channel.receive().unwrap().as_slice(), [3]);
                            channel.send(&[3])?;
                        }
                        lane.receive_cards(&mut channel)
                    });
                    let (out, input) = FrameCodec::pair(&session_keys, Role::Client);
                    let result = a_lane.send_cards(
                        &mut Channel { wire: &mut local, out, input },
                        &cards,
                        extended,
                    );
                    receiver.join().unwrap().unwrap();
                    result
                })
            })
        };
        run(false, false).unwrap();
        let imported = rusqlite::Connection::open(b_root.join("data.db")).unwrap();
        let id: i64 = imported
            .query_row("SELECT id FROM item WHERE text = ?1", [&full], |r| r.get(0))
            .unwrap();
        b.lock()
            .unwrap()
            .update_text(id as u64, "接收后编辑")
            .unwrap();
        run(false, false).unwrap();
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

        let outcomes = || {
            crate::sync_activity::snapshot()
                .manual_lan_recent
                .iter()
                .filter(|event| event.uid == "B")
                .take(2)
                .map(|event| event.kind)
                .collect::<Vec<_>>()
        };
        use crate::sync_activity::ManualLanEventKind::*;
        assert_eq!(outcomes(), [Delivered { extended: true }; 2]);

        run(true, false).unwrap();
        assert_eq!(outcomes(), [Delivered { extended: false }, FallbackToLegacy]);

        run(true, true).unwrap_err();
        assert!(matches!(outcomes().as_slice(), [LegacyFailed(Failure {
            reason: ("连接中断", "Connection interrupted"), http: None, ..
        }), FallbackToLegacy]));
    }

    #[test]
    fn tcp_round_trip_commits_and_resumes_with_isolated_databases() {
        let temp = tempfile::tempdir().unwrap();
        let a_root = temp.path().join("a");
        let b_root = temp.path().join("b");
        let open = |root: &Path| crate::open_sync_test_db(&root.join("data.db")).unwrap();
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
