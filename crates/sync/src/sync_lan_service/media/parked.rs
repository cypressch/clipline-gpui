use super::*;
use rusqlite::OptionalExtension as _;
use std::{collections::HashSet, sync::LazyLock};

#[derive(PartialEq, Eq, Hash)]
pub(super) struct Claim(i64, String, String);
static ACTIVE: LazyLock<Mutex<HashSet<(i64, String, String)>>> = LazyLock::new(Default::default);

pub(super) fn claim(device: i64, direction: &str, offer: &str) -> io::Result<Claim> {
    let key = (device, direction.into(), offer.into());
    if !ACTIVE.lock().unwrap().insert(key.clone()) { return Err(io::ErrorKind::WouldBlock.into()); }
    Ok(Claim(key.0, key.1, key.2))
}

impl Drop for Claim {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&(self.0, self.1.clone(), self.2.clone()));
    }
}

fn rows() -> io::Result<Vec<store::Parked>> {
    db_io(|db| store::parked(db.connection()).map_err(io::Error::other))
}

pub fn restore_media() {
    match rows() {
        Ok(rows) => rows.into_iter().for_each(|row| report(&row, None)),
        Err(err) => eprintln!("manual media restore: {err}"),
    }
}

fn report(row: &store::Parked, error: Option<String>) {
    crate::sync_activity::record_media(crate::sync_activity::ManualMedia {
        device_row: row.key.device_row, started_at: std::time::Instant::now(),
        offer_id: row.key.offer_id.clone(), peer_uid: row.peer.clone(), card_uid: row.card.clone(),
        local_card_id: None, completed_at: None, title: row.title.clone(),
        transport: crate::sync_activity::Transport::Lan,
        direction: if row.key.direction == "send" { "send" } else { "receive" },
        phase: match row.state.as_str() { "paused" => "paused", "failed" => "failed", _ => "interrupted" },
        done_bytes: row.done, total_bytes: row.total, error_code: error.or_else(|| row.error.clone()),
    });
}

fn offer(row: &store::Parked) -> Offer {
    Offer { id: row.key.offer_id.clone(), digest: row.key.sha256.clone(), card: row.card.clone(), total: row.total }
}

fn load(row: &store::Parked) -> io::Result<(Task, Vec<u8>)> {
    let bytes = db_io(|db| disk::found(store::manifest(db.connection(), &row.key)))?;
    let entries: Vec<Entry> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if digest(&bytes) != row.key.sha256 || entries.is_empty()
        || manual_media::validate_manifest(&entries, bytes.len())? != row.total { return Err(invalid()); }
    let task = Task::new(row.peer.clone(), row.key.device_row, &row.key.direction, offer(row), entries)?;
    Ok((task, bytes))
}

fn sender(row: &store::Parked) -> io::Result<(Task, Vec<PathBuf>)> {
    let (mut task, stored) = load(row)?;
    let paths = db_io(|db| {
        let conn = db.connection();
        let mut paths = store::source_paths(conn, &row.key).map_err(io::Error::other)?;
        // 更新前的文件任务没有独立源路径，从原卡恢复后仍要比对完整清单。
        if paths.is_empty() && image_mode(&task.entries) {
            let relative: Option<String> = conn.query_row(
                "SELECT a.rel_path FROM item_image i JOIN asset a ON a.uid=i.image_uid
                 WHERE i.item_uid=?1 AND a.deleted_at IS NULL",
                [&row.card], |r| r.get(0),
            ).optional().map_err(io::Error::other)?;
            return Ok(relative.map(|path| data_dir().join(path)).into_iter().collect());
        }
        if paths.is_empty() {
            let mut query = conn.prepare("SELECT path FROM item_file WHERE item_uid=?1 ORDER BY pos").map_err(io::Error::other)?;
            paths = query.query_map([&row.card], |r| r.get(0)).map_err(io::Error::other)?
                .collect::<rusqlite::Result<_>>().map_err(io::Error::other)?;
        }
        Ok(paths.into_iter().map(PathBuf::from).collect::<Vec<_>>())
    })?;
    let (manifest, bytes) = prepare_manifest(&paths, manual_media::image_name(&task.entries))?;
    if stored != bytes { return Err(io::Error::other("源文件已变更，无法从原断点继续")); }
    task.entries = manifest.entries;
    Ok((task, paths))
}

fn connect(row: &store::Parked) -> io::Result<TcpStream> {
    let (device, _, _, addr, _) = db_io(|db| db.lan_trust(&row.peer).map_err(io::Error::other))?;
    if device != row.key.device_row { return Err(invalid()); }
    let addr = address(&addr, 0).ok_or_else(invalid)?;
    let mut wire = TcpStream::connect_timeout(&addr.into(), IO_TIMEOUT)?;
    prepare(&wire)?;
    wire.write_all(b"CLM1")?;
    Ok(wire)
}

pub(super) fn run(row: &store::Parked, control: MediaControl) -> io::Result<()> {
    if control == MediaControl::Cancel {
        cancel(row)?;
        // 本地撤销已完成。在线对端也撤销；离线对端可独立取消。
        if let Ok(mut wire) = connect(row)
            && let Ok((mut ch, _, _)) = authenticate(&mut wire, Role::Client, Some(&row.peer))
        {
            ch.send(Frame::Request(offer(row), Some(row.key.direction == "receive")))?;
            let _ = ch.recv()?;
        }
        return Ok(());
    }
    let outgoing = if row.key.direction == "send" {
        let serial = SEND.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        let (task, paths) = sender(row)?;
        Some((serial, task, paths))
    } else { None };
    let mut wire = connect(row)?;
    let (mut ch, _, current) = authenticate(&mut wire, Role::Client, Some(&row.peer))?;
    if current != row.key.device_row { return Err(invalid()); }
    if let Some((_serial, task, paths)) = outgoing {
        task.accepted.set(true);
        ch.send(Frame::Resume(task.offer.clone()))?;
        return send_task(&mut ch, &task, &paths, &|| outbound_control(&row.peer, &row.key.offer_id).unwrap_or(MediaControl::Continue));
    }
    let (task, _) = load(row)?;
    ch.send(Frame::Request(task.offer.clone(), None))?;
    if !matches!(ch.recv()?, Frame::Result(true)) { return Err(io::Error::other("发送端无法继续原任务")); }
    ch.wire.set_read_timeout(Some(Duration::from_secs(300)))?;
    let Frame::Resume(reply) = ch.recv()? else { return Err(invalid()); };
    if reply != task.offer { return Err(invalid()); }
    ch.wire.set_read_timeout(Some(IO_TIMEOUT))?;
    receive_task(&mut ch, &task, hooks::choose_media_folder, &data_dir())
}

fn cancel(row: &store::Parked) -> io::Result<()> {
    db_io(|db| if manual_media::cancel(db, &row.key)? { Ok(()) } else { Err(invalid()) })?;
    crate::sync_activity::forget_media(row.key.device_row, &row.key.offer_id, &row.key.direction);
    Ok(())
}

pub fn control_media(device: i64, direction: &'static str, peer: String, offer_id: String, control: MediaControl) {
    let active = ACTIVE.lock().unwrap();
    let running = active.contains(&(device, direction.into(), offer_id.clone()));
    if running && control != MediaControl::Continue {
        request_media_control(&peer, &offer_id, control);
        if control == MediaControl::Pause { return; }
    }
    drop(active);
    if control == MediaControl::Pause { return; }
    std::thread::spawn(move || {
        // 界面先显示暂停，再由工作线程释放连接。
        let mut claim_result = claim(device, direction, &offer_id);
        for _ in 0..20 {
            if claim_result.is_ok() { break; }
            std::thread::sleep(Duration::from_millis(25));
            claim_result = claim(device, direction, &offer_id);
        }
        let Ok(_claim) = claim_result else { return; };
        let Ok(Some(row)) = rows().map(|rows| rows.into_iter().find(|row| row.key.device_row == device
            && row.key.direction == direction && row.key.offer_id == offer_id)) else { return; };
        if let Err(err) = run(&row, control) {
            eprintln!("manual media control {offer_id}: {err}");
            if let Ok(Some(current)) = rows().map(|rows| rows.into_iter().find(|r| r.key.device_row == device
                && r.key.direction == direction && r.key.offer_id == offer_id))
            { report(&current, Some(err.to_string())); }
        }
        forget_requests(&peer, &offer_id);
    });
}

pub(super) fn handle_request(ch: &mut Channel<'_>, peer: String, device: i64, requested: Offer,
    cancel_send: Option<bool>) -> io::Result<()> {
    let direction = if cancel_send == Some(false) { "receive" } else { "send" };
    let Ok(_claim) = claim(device, direction, &requested.id) else { return ch.send(Frame::Result(false)); };
    let Some(row) = rows()?.into_iter().find(|row| row.key.device_row == device && row.peer == peer
        && row.key.direction == direction && row.key.offer_id == requested.id && row.card == requested.card
        && row.key.sha256 == requested.digest && row.total == requested.total)
    else { return ch.send(Frame::Result(false)); };
    if cancel_send.is_some() {
        cancel(&row)?;
        return ch.send(Frame::Result(true));
    }
    // 重建清单可能读取大文件，先应答再准备，避免认证连接的短读超时。
    ch.send(Frame::Result(true))?;
    let result = (|| {
        let _serial = SEND.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        let (task, paths) = sender(&row)?;
        ch.send(Frame::Resume(task.offer.clone()))?;
        task.accepted.set(true);
        send_task(ch, &task, &paths, &|| outbound_control(&peer, &requested.id).unwrap_or(MediaControl::Continue))
    })();
    forget_requests(&peer, &requested.id);
    if let Err(err) = &result {
        if let Some(current) = rows()?.into_iter().find(|r| r.key.device_row == device && r.key.direction == direction
            && r.key.offer_id == requested.id) { report(&current, Some(err.to_string())); }
    }
    result
}
