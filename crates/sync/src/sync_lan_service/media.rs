mod disk;
mod frame;
mod parked;
pub use parked::{restore_media, control_media};
#[cfg(test)]
mod tests;

use super::{IO_TIMEOUT, LAN_SALT, hex, invalid, pairing::address, prepare};
use crate::{db::sync::SyncDbExt as _, sync_crypto::Keys, sync_lan::{self, Role}};
use clip_store::{db::{self, Db, manual_media as store}, hooks};
use clip_win::manual_media::{self, Directory, Entry, IMAGE_TAG};
use frame::{Action, BLOCK, Channel, Decision, Frame, Offer};
use sha2::{Digest, Sha256};
use std::{io::{self, Read, Seek, SeekFrom, Write}, net::TcpStream, path::PathBuf, sync::Mutex, time::Duration};

static SEND: Mutex<()> = Mutex::new(());
/// 等待接收确认的上限，超时保留带原因的失败行。
const WAIT_ACCEPT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaControl { Continue, Pause, Cancel }

struct Task {
    offer: Offer,
    key: store::Key,
    entries: Vec<Entry>,
    peer: String,
    accepted: std::cell::Cell<bool>,
    #[cfg(test)]
    isolated: Option<Db>,
}

fn check(result: rusqlite::Result<bool>) -> io::Result<()> {
    if result.map_err(io::Error::other)? { Ok(()) } else { Err(invalid()) }
}

use store::Key;

fn db_io<T>(work: impl FnOnce(&Db) -> io::Result<T>) -> io::Result<T> {
    #[cfg(test)]
    let work = match tests::ENDPOINT.with(|endpoint| {
        match endpoint.borrow().as_ref() {
            Some((_, db)) => Ok(work(db)),
            None => Err(work),
        }
    }) {
        Ok(result) => return result,
        Err(work) => work,
    };
    db::with(|db| work(db)).ok_or_else(invalid)?
}

fn data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(root) = tests::ENDPOINT.with(|endpoint| endpoint.borrow().as_ref().map(|(root, _)| root.clone())) {
        return root;
    }
    clip_store::paths::data_dir()
}

fn authenticate<'a>(wire: &'a mut TcpStream, role: Role, expected: Option<&str>) -> io::Result<(Channel<'a>, String, i64)> {
    let root = data_dir();
    let identity = sync_lan::load_identity(&root)?;
    let session = sync_lan::exchange_pairing(wire, role, &identity)?;
    let (uid, public) = session.identity();
    let uid = hex(&uid);
    if expected.is_some_and(|want| want != uid) { return Err(invalid()); }
    let (device, pinned, _, _, _) = db_io(|db| db.lan_trust(&uid).map_err(io::Error::other))?;
    if pinned != hex(&public) { return Err(invalid()); }
    let password = crate::sync_secret::load(&root, crate::sync_secret::Slot::LanPassphrase)?;
    let keys = Keys::derive(std::str::from_utf8(&password).map_err(io::Error::other)?, LAN_SALT)
        .map_err(|_| invalid())?;
    let (mut out, mut input) = session.into_verified_session();
    let verifier = keys.verifier();
    out.send(&mut *wire, &verifier)?;
    if input.receive(&mut *wire)?.as_slice() != verifier { return Err(invalid()); }
    let mut channel = Channel { wire, out, input };
    channel.send(Frame::Caps)?;
    if !matches!(channel.recv()?, Frame::Caps) { return Err(invalid()); }
    Ok((channel, uid, device))
}

fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

impl Task {
    fn new(peer: String, device: i64, direction: &str, offer: Offer, entries: Vec<Entry>) -> io::Result<Self> {
        let token = |text: &str| !text.is_empty() && text.len() <= 128
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !token(&offer.id) || !token(&offer.card) || offer.digest.len() != 64
            || !offer.digest.bytes().all(|b| b.is_ascii_hexdigit()) { return Err(invalid()); }
        let key = Key { device_row: device, sha256: offer.digest.clone(), chunk_bytes: BLOCK as i64,
            transport: "lan".into(), direction: direction.into(), offer_id: offer.id.clone() };
        Ok(Self { offer, key, entries, peer, accepted: Default::default(), #[cfg(test)] isolated: None })
    }

    fn db<T>(&self, work: impl FnOnce(&Db) -> io::Result<T>) -> io::Result<T> {
        #[cfg(test)]
        if let Some(db) = &self.isolated { return work(db); }
        db_io(work)
    }

    #[cfg(test)]
    fn create(&self, bytes: &[u8]) -> io::Result<()> {
        self.create_with_paths(bytes, &[])
    }

    fn create_with_paths(&self, bytes: &[u8], paths: &[PathBuf]) -> io::Result<()> {
        let parts: Vec<_> = self.entries.iter().map(|e| store::Part {
            relative: &e.relative_path, sha256: e.sha256.as_deref(), bytes: e.bytes as i64,
        }).collect();
        let mut sources = Vec::new();
        for path in paths {
            let name = path.file_name().and_then(|name| name.to_str()).ok_or_else(invalid)?;
            let index = if image_mode(&self.entries) { Some(0) } else {
                self.entries.iter().position(|entry| entry.relative_path == name)
            };
            if let Some(index) = index {
                sources.push((index, path.to_str().ok_or_else(invalid)?.to_owned()));
            }
        }
        self.db(|db| store::create_with_sources(db.connection(), &self.key, &self.offer.card, bytes, &parts, &sources)
            .map_err(io::Error::other))
    }

    fn state(&self) -> io::Result<Option<String>> {
        self.db(|db| store::state(db.connection(), &self.key).map_err(io::Error::other))
    }

    fn move_to(&self, from: &str, to: &str) -> io::Result<()> {
        self.db(|db| check(store::transition(db.connection(), &self.key, from, to)))
    }

    fn report(&self, phase: &'static str, done: u64, error: Option<String>) {
        self.report_card(phase, done, error, None);
    }

    fn report_card(&self, phase: &'static str, done: u64, error: Option<String>, local_card_id: Option<i64>) {
        crate::sync_activity::record_media(crate::sync_activity::ManualMedia {
            offer_id: self.offer.id.clone(), peer_uid: self.peer.clone(), card_uid: self.offer.card.clone(),
            device_row: self.key.device_row, started_at: std::time::Instant::now(),
            local_card_id, completed_at: (phase == "complete").then(std::time::Instant::now),
            title: self.entries.first().map(|e| e.relative_path.clone()).unwrap_or_default(),
            transport: crate::sync_activity::Transport::Lan,
            direction: if self.key.direction == "send" { "send" } else { "receive" }, phase,
            done_bytes: done, total_bytes: self.offer.total, error_code: error,
        });
    }

    fn stopped(&self, action: Action) -> io::Result<()> {
        match action {
            Action::Cancel => {
                self.db(|db| if manual_media::cancel(db, &self.key)? { Ok(()) } else { Err(invalid()) })?;
                crate::sync_activity::forget_media(self.key.device_row, &self.offer.id, &self.key.direction);
            }
            Action::Pause => {
                let state = self.state()?.ok_or_else(invalid)?;
                if matches!(state.as_str(), "accepted" | "running" | "interrupted") || (state == "waiting" && self.key.direction == "send") {
                    self.move_to(&state, "paused")?;
                }
                if self.state()?.as_deref() == Some("paused") {
                    self.report("paused", self.water()?.iter().sum(), None);
                }
            }
            Action::Poll => return Err(invalid()),
        }
        Ok(())
    }

    fn acknowledge(&self, idx: i64, target: u64) -> io::Result<()> {
        self.db(|db| {
            let conn = db.connection();
            let mut water = disk::found(store::watermark(conn, &self.key, idx))? as u64;
            if target < water { return Err(invalid()); }
            while water < target {
                let next = (water + BLOCK as u64).min(target);
                check(store::advance(conn, &self.key, idx, water as i64, next as i64))?;
                water = next;
            }
            Ok(())
        })
    }

    fn water(&self) -> io::Result<Vec<u64>> {
        self.db(|db| self.entries.iter().map(|entry| {
            disk::found(store::watermark(db.connection(), &self.key, entry.entry_idx as i64)).map(|n| n as u64)
        }).collect())
    }

    fn error(&self, error: &io::Error, interrupted: bool) {
        let code = format!("{:?}: {}", error.kind(), error.to_string().chars().take(80).collect::<String>());
        let state = self.state();
        let keep_row = self.key.direction == "receive" || self.accepted.get();
        eprintln!("manual media {} offer={} stage={state:?}: {code}", self.key.direction, self.offer.id);
        if let Ok(Some(state)) = state {
            if matches!(state.as_str(), "complete" | "paused" | "cancelling") { return; }
            let next = if keep_row {
                if interrupted && matches!(state.as_str(), "running" | "interrupted") { "interrupted" } else { "failed" }
            } else { &state };
            match self.db(|db| check(store::record_error(db.connection(), &self.key, &state, next, &code))) {
                Ok(()) if keep_row => self.report(if next == "interrupted" { "interrupted" } else { "failed" },
                    self.water().map(|w| w.iter().sum()).unwrap_or_default(), Some(code)),
                Ok(()) => (),
                Err(err) => eprintln!("manual media offer={}: persist error: {err}", self.offer.id),
            }
        }
    }

    fn finish_error(&self, error: &io::Error) {
        self.error(error, false);
        if self.key.direction == "send" && !self.accepted.get() && self.state().ok().flatten().is_some() {
            if let Err(err) = self.stopped(Action::Cancel) {
                eprintln!("manual media offer={}: cleanup: {err}", self.offer.id);
            }
        }
    }
}

pub(super) fn receive(wire: &mut TcpStream) -> io::Result<()> {
    let (mut ch, peer, device) = authenticate(wire, Role::Server, None)?;
    let (offer, provided) = match ch.recv()? {
        Frame::Request(offer, request) => return parked::handle_request(&mut ch, peer, device, offer, request),
        Frame::Offer(offer, bytes) => (offer, Some(bytes)),
        Frame::Resume(offer) => (offer, None),
        _ => return Err(invalid()),
    };
    let _active = parked::claim(device, "receive", &offer.id)?;
    let mut task = Task::new(peer, device, "receive", offer, Vec::new())?;
    let stored = task.db(|db| store::manifest(db.connection(), &task.key).map_err(io::Error::other))?;
    let (bytes, new) = match (stored, provided) {
        (Some(bytes), Some(ref sent)) if &bytes != sent => return Err(invalid()),
        (Some(bytes), _) => (bytes, false),
        (None, Some(bytes)) => (bytes, true),
        (None, None) => return ch.send(Frame::Decision(Decision::Declined)),
    };
    task.entries = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if digest(&bytes) != task.offer.digest || task.entries.is_empty()
        || manual_media::validate_manifest(&task.entries, bytes.len())? != task.offer.total { return Err(invalid()); }
    if new {
        if let Err(error) = task.create_with_paths(&bytes, &[]) {
            eprintln!("manual media receive offer={} stage=create: {:?}: {error}", task.offer.id, error.kind());
            return Err(error);
        }
    }
    receive_task(&mut ch, &task, hooks::choose_media_folder, &data_dir())
}

fn image_mode(entries: &[Entry]) -> bool {
    manual_media::image_name(entries).is_some()
}

fn receive_task(
    ch: &mut Channel<'_>,
    task: &Task,
    choose: impl FnOnce(u64) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    assets: &std::path::Path,
) -> io::Result<()> {
    receive_with_timeout(ch, task, choose, assets, WAIT_ACCEPT)
}

fn receive_with_timeout(
    ch: &mut Channel<'_>,
    task: &Task,
    choose: impl FnOnce(u64) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    assets: &std::path::Path,
    wait_accept: Duration,
) -> io::Result<()> {
    let result = receive_transfer(ch, task, choose, assets, wait_accept);
    if let Err(error) = &result {
        let reconnecting = matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted | io::ErrorKind::TimedOut | io::ErrorKind::BrokenPipe)
            && task.accepted.get() && !image_mode(&task.entries)
            && task.water().is_ok_and(|water| water.iter().any(|&n| n > 0));
        if reconnecting { task.error(error, true); } else { task.finish_error(error); }
    }
    forget_requests(&task.peer, &task.offer.id);
    result
}

fn receive_transfer(
    ch: &mut Channel<'_>,
    task: &Task,
    choose: impl FnOnce(u64) -> Option<std::sync::mpsc::Receiver<Option<PathBuf>>>,
    assets: &std::path::Path,
    wait_accept: Duration,
) -> io::Result<()> {
    let mut state = task.state()?.ok_or_else(invalid)?;
    if state == "complete" { return ch.send(Frame::Result(true)); }
    if state == "failed" && task.db(|db| store::destination(db.connection(), &task.key)
        .map_err(io::Error::other))?.is_none() {
        task.move_to("failed", "waiting")?;
        state = "waiting".into();
    }
    if state == "waiting" {
        task.report("waiting", 0, None);
        if image_mode(&task.entries) {
            // 图片不进用户目录：落在应用管理的暂存里，收完直接入图片库。
            task.db(|db| disk::accept_image(db.connection(), &task.key, assets))?;
            state = "accepted".into();
        } else {
            // 文件与目录：先让临时卡停在等待态，界面上点「接收」才拉起目录选择。
            let mut choose = Some(choose);
            let mut picker: Option<std::sync::mpsc::Receiver<Option<PathBuf>>> = None;
            let deadline = std::time::Instant::now() + wait_accept;
            loop {
                if picker.is_none() && take_accept(&task.peer, &task.offer.id) {
                    let start = choose.take().ok_or_else(invalid)?;
                    let Some(started) = start(task.offer.total) else {
                        let _ = ch.send(Frame::Decision(Decision::Declined));
                        return Err(io::Error::other("无法打开接收目录选择器"));
                    };
                    picker = Some(started);
                }
                ch.send(Frame::Decision(Decision::Pending))?;
                if !receive_poll(ch, task)? { return Ok(()); }
                match picker.as_ref().map(|p| p.try_recv()) {
                    Some(Ok(Some(path))) => {
                        task.db(|db| disk::accept(db.connection(), &task.key, &path))?;
                        state = "accepted".into();
                        break;
                    }
                    Some(Err(std::sync::mpsc::TryRecvError::Empty)) => (),
                    Some(Ok(None)) => {
                        task.stopped(Action::Cancel)?;
                        return ch.send(Frame::Decision(Decision::Declined));
                    }
                    Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                        let _ = ch.send(Frame::Decision(Decision::Declined));
                        return Err(io::Error::other("接收目录选择器未返回结果"));
                    }
                    None if std::time::Instant::now() >= deadline => {
                        let _ = ch.send(Frame::Decision(Decision::Declined));
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "等待接收确认超时"));
                    }
                    None => (),
                }
            }
        }
    }
    if matches!(state.as_str(), "accepted" | "interrupted" | "paused" | "failed") {
        task.move_to(&state, "running")?;
        state = "running".into();
    }
    if !matches!(state.as_str(), "running" | "verifying" | "publishing") { return Err(invalid()); }
    let mut water = task.water()?;
    ch.send(Frame::Decision(Decision::Accepted(water.clone())))?;
    task.accepted.set(true);
    task.report("running", water.iter().sum(), None);
    while receive_poll(ch, task)? {
        match ch.recv()? {
            Frame::Data(idx, offset, bytes) if state == "running" => {
                let entry = task.entries.get(idx as usize).ok_or_else(invalid)?;
                let dir = task.db(|db| disk::open(db.connection(), &task.key))?.1;
                let next = task.db(|db| disk::write(db.connection(), &task.key, &dir, entry, offset, &bytes))?;
                water[idx as usize] = next;
                ch.send(Frame::Ack(idx, next))?;
                task.report("running", water.iter().sum(), None);
            }
            Frame::Finish if task.entries.iter().zip(&water).all(|(entry, n)| entry.bytes == *n) => {
                let result = task.db(|db| if let Some(name) = manual_media::image_name(&task.entries) {
                    // 图片：整文件轮验后按图片口径入库，再走同一个建卡事务。
                    let bytes = disk::verify_entry(db.connection(), &task.key, &task.entries[0])?;
                    manual_media::import_image(db, &task.key, name, &bytes, assets)
                } else {
                    disk::verify_and_publish(db.connection(), &task.key, &task.entries)?;
                    manual_media::link_published(db, &task.key)
                });
                let id = match result {
                    Ok(id) => id,
                    Err(err) => { let _ = ch.send(Frame::Result(false)); return Err(err); }
                };
                hooks::reload_from_disk();
                task.report_card("complete", task.offer.total, None, Some(id));
                return ch.send(Frame::Result(true));
            }
            _ => return Err(invalid()),
        }
    }
    Ok(())
}

/// 多条任务可能同时在等控制，按 (peer, offer) 分开存，谁取谁的。
static INBOUND_CONTROL: Mutex<Vec<(String, String, MediaControl)>> = Mutex::new(Vec::new());
/// 界面上点了「接收」的接收任务；取走即消耗。
static INBOUND_ACCEPT: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// 在下一次块间控制检查时处理对应的接收或发送任务。
/// 发送方向由 [`outbound_control`] 在下一块之前取走，两端共用这一个入口。
pub fn request_media_control(peer: &str, offer: &str, control: MediaControl) {
    let mut pending = INBOUND_CONTROL.lock().unwrap();
    match pending.iter_mut().find(|(target, id, _)| target == peer && id == offer) {
        Some((_, _, slot)) => *slot = control,
        None => pending.push((peer.into(), offer.into(), control)),
    }
}

/// 取走某一对 peer/offer 的控制请求；别的任务的不动。
fn take_control(peer: &str, offer: &str) -> Option<MediaControl> {
    let mut pending = INBOUND_CONTROL.lock().unwrap();
    let index = pending.iter().position(|(target, id, _)| target == peer && id == offer)?;
    Some(pending.remove(index).2)
}

/// 界面上点「接收」：等待循环取走后才去弹目录选择。
pub fn request_media_accept(peer: &str, offer: &str) {
    let mut pending = INBOUND_ACCEPT.lock().unwrap();
    if !pending.iter().any(|(target, id)| target == peer && id == offer) {
        pending.push((peer.into(), offer.into()));
    }
}

fn take_accept(peer: &str, offer: &str) -> bool {
    let mut pending = INBOUND_ACCEPT.lock().unwrap();
    match pending.iter().position(|(target, id)| target == peer && id == offer) {
        Some(index) => { pending.remove(index); true }
        None => false,
    }
}

/// 任务结束就清掉它的两个请求槽，别留一条永远没人取的记录。
fn forget_requests(peer: &str, offer: &str) {
    INBOUND_CONTROL.lock().unwrap().retain(|(target, id, _)| target != peer || id != offer);
    INBOUND_ACCEPT.lock().unwrap().retain(|(target, id)| target != peer || id != offer);
}

/// 发送端取走界面请求：只认自己那一对 peer/offer，取一次就没了。
fn outbound_control(peer: &str, offer: &str) -> Option<MediaControl> {
    take_control(peer, offer)
}

fn action(control: MediaControl) -> Action {
    match control { MediaControl::Continue => Action::Poll, MediaControl::Pause => Action::Pause, MediaControl::Cancel => Action::Cancel }
}

// 每轮先交换控制，再允许 DATA 或 FINISH。两端同时请求时取消优先。
fn receive_poll(ch: &mut Channel<'_>, task: &Task) -> io::Result<bool> {
    let Frame::Control(remote, false) = ch.recv()? else { return Err(invalid()); };
    let local = take_control(&task.peer, &task.offer.id).map(action).unwrap_or(Action::Poll);
    let next = if remote == Action::Cancel || local == Action::Cancel { Action::Cancel }
        else if remote == Action::Pause || local == Action::Pause { Action::Pause } else { Action::Poll };
    if next != Action::Poll { task.stopped(next)?; }
    ch.send(Frame::Control(next, true))?;
    Ok(next == Action::Poll)
}

fn send_poll(ch: &mut Channel<'_>, task: &Task, control: &impl Fn() -> MediaControl) -> io::Result<bool> {
    let requested = action(control());
    ch.send(Frame::Control(requested, false))?;
    let Frame::Control(reply, true) = ch.recv()? else { return Err(invalid()); };
    if reply == Action::Poll { return if requested == Action::Poll { Ok(true) } else { Err(invalid()) }; }
    task.stopped(reply)?;
    // 对端按下取消：任务已收摊，也要让界面看到一句话，不能静默结束。
    if reply == Action::Cancel && requested != Action::Cancel { return Err(declined()); }
    Ok(false)
}

/// 同一投递重试时沿用 offer_id、card_uid 与源路径。调用在后台线程执行。
pub fn send_media(peer: &str, offer_id: &str, card_uid: &str, paths: &[PathBuf], control: impl Fn() -> MediaControl) -> io::Result<()> {
    send(peer, offer_id, card_uid, paths, None, control)
}

/// 图片：单文件条目，接收端不弹目录选择、直接入库建图片卡。
pub fn send_image(peer: &str, offer_id: &str, card_uid: &str, path: &PathBuf, name: &str, control: impl Fn() -> MediaControl) -> io::Result<()> {
    send(peer, offer_id, card_uid, std::slice::from_ref(path), Some(name), control)
}

/// 对端不认 CLM1（旧版）单独报这个类型，界面据此提示「版本不支持」。
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "对端不支持 CLM1")
}

/// 对端拒收（点了取消或等待超时）。帧不能带原因，用错误文本区分。
pub const DECLINED: &str = "对端拒绝接收";

fn declined() -> io::Error {
    io::Error::other(DECLINED)
}

/// 清单条目撞上图片约定前缀时给这个标记：接收端会把真名 `@image` 的目录误判成图片。
pub const NAME_CONFLICT: &str = "清单条目以 @image/ 开头";

/// 前缀是图片条目的约定，真名撞上就没法只靠清单区分，只能请发送方改名。
fn name_conflict() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, NAME_CONFLICT)
}

/// 建清单并处理图片条目：图片加约定前缀；文件与目录撞上前缀就整批拒绝。
fn prepare_manifest(paths: &[PathBuf], image: Option<&str>) -> io::Result<(manual_media::Manifest, Vec<u8>)> {
    let mut manifest = manual_media::enumerate(paths)?;
    if let Some(name) = image {
        let [entry] = manifest.entries.as_mut_slice() else { return Err(invalid()); };
        let sha = entry.sha256.clone().ok_or_else(invalid)?;
        entry.relative_path = format!("{IMAGE_TAG}{}", image_file_name(name, &sha));
    } else if manifest.entries.iter().any(|entry| entry.relative_path.starts_with(IMAGE_TAG)) {
        return Err(name_conflict());
    }
    let bytes = serde_json::to_vec(&manifest.entries).map_err(io::Error::other)?;
    if image.is_some() {
        manual_media::validate_manifest(&manifest.entries, bytes.len())?;
    }
    Ok((manifest, bytes))
}

/// 图片条目的文件名：非法字符换掉，整段不合法就回退到「摘要.webp」。
fn image_file_name(name: &str, sha: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.replace('/', "_").replace('\\', "_");
    let cleaned = cleaned.trim().trim_end_matches([' ', '.']);
    let fallback = format!("{sha}.webp");
    let candidate = if cleaned.is_empty() { fallback.clone() } else { cleaned.to_owned() };
    if manual_media::validate_relative(&format!("{IMAGE_TAG}{candidate}")).is_err() { fallback } else { candidate }
}

fn send(peer: &str, offer_id: &str, card_uid: &str, paths: &[PathBuf], image: Option<&str>, control: impl Fn() -> MediaControl) -> io::Result<()> {
    let _serial = SEND.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
    // 界面上的暂停/取消优先于调用方自己的控制闭包。
    let control = || outbound_control(peer, offer_id).unwrap_or_else(|| control());
    let (manifest, bytes) = prepare_manifest(paths, image)?;
    if manifest.entries.is_empty() { return Err(invalid()); }
    let offer = Offer { id: offer_id.into(), digest: digest(&bytes), card: card_uid.into(), total: manifest.total_bytes };
    let (device, _, _, addr, _) = db_io(|db| db.lan_trust(peer).map_err(io::Error::other))?;
    let addr = address(&addr, 0).ok_or_else(invalid)?;
    let _active = parked::claim(device, "send", offer_id)?;
    let task = Task::new(peer.into(), device, "send", offer, manifest.entries)?;
    let resume = if let Some(state) = task.state()? {
        if state == "complete" { return Ok(()); }
        !matches!(state.as_str(), "waiting" | "paused") || task.water()?.iter().any(|&n| n > 0)
    } else { task.create_with_paths(&bytes, paths)?; false };
    let result = send_task_loop(addr, &task, paths, &bytes, resume, control);
    forget_requests(peer, offer_id);
    result
}

/// 连接与握手单独拆出来：连不上是「连接失败」，连上了握手不成就「旧端不认 CLM1」。
/// 两者都不回退成文字，也不留任务行（取消复用现成的清理）。
fn send_task_loop(
    addr: std::net::SocketAddrV4,
    task: &Task,
    paths: &[PathBuf],
    bytes: &[u8],
    mut resume: bool,
    control: impl Fn() -> MediaControl,
) -> io::Result<()> {
    task.accepted.set(resume);
    for attempt in 0..=3 {
        let mut wire = match TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT) {
            Ok(wire) => wire,
            Err(err) => {
                if attempt == 3 {
                    task.finish_error(&err);
                    return Err(err);
                }
                std::thread::sleep(Duration::from_secs(1 << attempt));
                continue;
            }
        };
        let result = (|| {
            prepare(&wire)?;
            wire.write_all(b"CLM1")?;
            let (mut ch, _, current) = authenticate(&mut wire, Role::Client, Some(&task.peer)).map_err(|_| unsupported())?;
            if current != task.key.device_row { return Err(unsupported()); }
            ch.send(if resume { Frame::Resume(task.offer.clone()) } else { Frame::Offer(task.offer.clone(), bytes.to_vec()) })?;
            send_task(&mut ch, task, paths, &control)
        })();
        let Err(error) = result else { return Ok(()); };
        // 只要动过字节（水位 > 0）断线才算「重连中」；握手阶段失败给具体原因。
        let transferred = task.water().is_ok_and(|water| water.iter().any(|&n| n > 0));
        use io::ErrorKind::*;
        if attempt == 3 || !matches!(error.kind(), ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof | TimedOut | WouldBlock) {
            task.finish_error(&error);
            return Err(error);
        }
        if task.state()?.as_deref() == Some("paused") { return Ok(()); }
        if transferred { task.error(&error, true); }
        resume = task.state()?.as_deref().is_some_and(|s| !matches!(s, "waiting" | "paused"));
        std::thread::sleep(Duration::from_secs(1 << attempt));
    }
    unreachable!()
}

/// 终态行（完成 / 失败）从列表撤走：先收拾本任务的暂存，再抽走任务与条目行。
///
/// 传输中的行一律不认；卡片与已发布的文件都不在这里动。
pub fn dismiss_media(row: &crate::sync_activity::ManualMedia) -> io::Result<()> {
    dismiss_media_with(row, |row| db_io(|db| dismiss_media_in(db, row)))
}

fn dismiss_media_with(row: &crate::sync_activity::ManualMedia, dismiss: impl FnOnce(&crate::sync_activity::ManualMedia) -> io::Result<()>) -> io::Result<()> {
    match dismiss(row) {
        Ok(()) => {
            crate::sync_activity::forget_media(row.device_row, &row.offer_id, row.direction);
            Ok(())
        }
        Err(err) => {
            eprintln!("manual media dismiss device={} offer={} direction={}: {err}", row.device_row, row.offer_id, row.direction);
            Err(err)
        }
    }
}

fn dismiss_media_in(db: &Db, row: &crate::sync_activity::ManualMedia) -> io::Result<()> {
    let conn = db.connection();
    let key = store::key_for(conn, row.device_row, row.direction, &row.offer_id)
        .map_err(io::Error::other)?.ok_or_else(|| io::Error::other("manual media task missing"))?;
    if !store::state(conn, &key).map_err(io::Error::other)?.is_some_and(|s| matches!(s.as_str(), "complete" | "failed")) {
        return Err(io::Error::other("manual media task is not complete or failed"));
    }
    manual_media::discard_staging(db, &key)?;
    if !store::dismiss_finished(conn, row.device_row, row.direction, &row.offer_id).map_err(io::Error::other)? {
        return Err(io::Error::other("manual media dismiss matched no terminal row"));
    }
    Ok(())
}

/// 界面提示用：按错误类型给出到底该说「版本不支持」还是「连接失败」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendFailure {
    /// 对端是老版本，不认 CLM1。
    Unsupported,
    /// 连不上：超时、拒绝、网络不可达。
    Unreachable,
    /// 条目名撞上图片条目约定（真名 `@image` 的目录），需要改名。
    NameConflict,
    /// 对端拒收（对方点了取消，或等待用户确认超时）。
    Declined,
    /// 本机发送通道被占用：上一张还没发完。
    Busy,
    /// 其它错误（权限、磁盘、内部状态）。
    Other,
}

pub fn classify_send_failure(err: &io::Error) -> SendFailure {
    use io::ErrorKind::*;
    if err.kind() == InvalidInput && err.to_string() == NAME_CONFLICT { return SendFailure::NameConflict; }
    if err.to_string() == DECLINED { return SendFailure::Declined; }
    match err.kind() {
        WouldBlock => SendFailure::Busy,
        Unsupported => SendFailure::Unsupported,
        TimedOut | ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected | AddrNotAvailable | HostUnreachable | NetworkUnreachable | NetworkDown => SendFailure::Unreachable,
        _ => SendFailure::Other,
    }
}

fn send_task(ch: &mut Channel<'_>, task: &Task, paths: &[PathBuf], control: &impl Fn() -> MediaControl) -> io::Result<()> {
    let water = loop {
        match ch.recv()? {
            Frame::Decision(Decision::Pending) => {
                task.report("waiting", 0, None);
                if !send_poll(ch, task, control)? { return Ok(()); }
                std::thread::sleep(Duration::from_millis(200));
            }
            Frame::Decision(Decision::Accepted(water)) => {
                task.accepted.set(true);
                break water;
            }
            Frame::Decision(Decision::Declined) => {
                if !task.accepted.get() { task.stopped(Action::Cancel)?; }
                return Err(declined());
            }
            Frame::Result(true) => return sender_complete(task),
            _ => return Err(invalid()),
        }
    };
    if water.len() != task.entries.len() { return Err(invalid()); }
    let state = task.state()?.ok_or_else(invalid)?;
    if state != "running" { task.move_to(&state, "running")?; }
    for (entry, &offset) in task.entries.iter().zip(&water) {
        if offset != entry.bytes && (offset > entry.bytes || offset % BLOCK as u64 != 0) {
            return Err(invalid());
        }
        task.acknowledge(entry.entry_idx as i64, offset)?;
    }
    let mut done = water.iter().sum();
    let image = image_mode(&task.entries);
    task.report("running", done, None);
    for (entry, mut offset) in task.entries.iter().zip(water) {
        if offset == entry.bytes { continue; }
        let mut file = open_source(paths, entry, image)?;
        while offset < entry.bytes {
            if !send_poll(ch, task, control)? { return Ok(()); }
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = vec![0; (entry.bytes - offset).min(BLOCK as u64) as usize];
            file.read_exact(&mut bytes)?;
            let end = offset + bytes.len() as u64;
            let idx = entry.entry_idx as u32;
            ch.send(Frame::Data(idx, offset, bytes))?;
            match ch.recv()? {
                Frame::Ack(got, n) if got == idx && n == end => (),
                _ => return Err(invalid()),
            }
            task.acknowledge(idx as i64, end)?;
            done += end - offset;
            offset = end;
            task.report("running", done, None);
        }
    }
    if !send_poll(ch, task, control)? { return Ok(()); }
    ch.wire.set_read_timeout(Some(Duration::from_secs(300)))?;
    ch.send(Frame::Finish)?;
    match ch.recv()? {
        Frame::Result(true) => sender_complete(task),
        Frame::Result(false) => Err(io::Error::other("对端收尾失败")),
        _ => Err(invalid()),
    }
}

fn sender_complete(task: &Task) -> io::Result<()> {
    let state = task.state()?.ok_or_else(invalid)?;
    task.move_to(&state, "complete")?;
    task.report("complete", task.offer.total, None);
    Ok(())
}

fn open_source(paths: &[PathBuf], entry: &Entry, image: bool) -> io::Result<std::fs::File> {
    if image {
        let path = paths.first().ok_or_else(invalid)?;
        let parent = path.parent().ok_or_else(invalid)?;
        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(invalid)?;
        let dir = Directory::open(parent)?;
        let file = dir.open_file(name, false)?;
        if file.metadata()?.len() != entry.bytes || dir.file_identity(name)? != entry.source_identity {
            return Err(invalid());
        }
        return Ok(file);
    }
    let mut parts = entry.relative_path.split('/');
    let top = parts.next().ok_or_else(invalid)?;
    let path = paths.iter().find(|p| p.file_name().and_then(|n| n.to_str()) == Some(top)).ok_or_else(invalid)?;
    let parent = path.parent().ok_or_else(invalid)?;
    let mut dir = Directory::open(parent)?;
    let mut name = top;
    for child in parts { dir = dir.open_directory(name)?; name = child; }
    let file = dir.open_file(name, false)?;
    if file.metadata()?.len() != entry.bytes || dir.file_identity(name)? != entry.source_identity { return Err(invalid()); }
    Ok(file)
}
