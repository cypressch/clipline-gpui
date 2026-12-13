use super::*;
use crate::sync_lan::FrameCodec;
use std::{net::TcpListener, sync::mpsc};
use zeroize::Zeroizing;

thread_local! {
    pub(super) static ENDPOINT: std::cell::RefCell<Option<(PathBuf, Db)>> = const { std::cell::RefCell::new(None) };
}

static AUTHENTICATED_SEND_TEST: Mutex<()> = Mutex::new(());

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    prepare(&client).unwrap();
    prepare(&server).unwrap();
    (client, server)
}

fn channel(wire: &mut TcpStream, role: Role) -> Channel<'_> {
    let (out, input) = FrameCodec::pair(&Zeroizing::new([41; 64]), role);
    Channel { wire, out, input }
}

fn fixture(path: &std::path::Path, files: &[PathBuf], id: &str, direction: &str) -> Task {
    let manifest = manual_media::enumerate(files).unwrap();
    let bytes = serde_json::to_vec(&manifest.entries).unwrap();
    let offer = Offer { id: id.into(), card: "file-card".into(), digest: digest(&bytes), total: manifest.total_bytes };
    let mut task = Task::new("test-peer".into(), 1, direction, offer, manifest.entries).unwrap();
    task.isolated = Some(Db::open_at(path).unwrap());
    if task.state().unwrap().is_none() { task.create(&bytes).unwrap(); }
    task
}

fn count(task: &Task, table: &str) -> i64 {
    task.db(|db| db.connection().query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).map_err(io::Error::other)).unwrap()
}

#[test]
fn sender_waits_for_durable_acceptance() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"sample").unwrap();
    let task = fixture(&root.path().join("send.db"), std::slice::from_ref(&source), "approval", "send");
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let mut ch = channel(&mut server, Role::Server);
            ch.send(Frame::Decision(Decision::Pending)).unwrap();
            assert!(matches!(ch.recv().unwrap(), Frame::Control(Action::Poll, false)));
            ch.send(Frame::Control(Action::Poll, true)).unwrap();
            ch.wire.set_read_timeout(Some(Duration::from_millis(450))).unwrap();
            assert!(matches!(ch.recv().unwrap_err().kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock));
            ch.send(Frame::Decision(Decision::Declined)).unwrap();
        });
        // 对端拒收要给出可读错误，不能静默收敛。
        let error = send_task(&mut channel(&mut client, Role::Client), &task, &[source], &|| MediaControl::Continue).unwrap_err();
        assert_eq!(error.to_string(), DECLINED);
        assert_eq!(classify_send_failure(&error), SendFailure::Declined);
        peer.join().unwrap();
    });
    assert_eq!(count(&task, "manual_media_task"), 0);
}

#[test]
fn resumes_from_flushed_watermark_and_publishes_without_journal() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    let dest = root.path().join("received");
    std::fs::create_dir(&dest).unwrap();
    let content = vec![47; BLOCK + 19];
    std::fs::write(&source, &content).unwrap();
    let path = root.path().join("recv.db");
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let task = fixture(&path, std::slice::from_ref(&source), "resume", "receive");
            let (tx, rx) = mpsc::channel();
            tx.send(Some(dest.clone())).unwrap();
            request_media_accept("test-peer", "resume");
            let error = receive_task(&mut channel(&mut server, Role::Server), &task, |bytes| {
                assert_eq!(bytes, content.len() as u64);
                Some(rx)
            }, root.path()).unwrap_err();
            server.shutdown(std::net::Shutdown::Both).unwrap();
            assert!(matches!(error.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset), "{error:?}");
        });
        let mut ch = channel(&mut client, Role::Client);
        assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Pending)));
        poll(&mut ch);
        assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Accepted(w)) if w == [0]));
        poll(&mut ch);
        ch.send(Frame::Data(0, BLOCK as u64, content[BLOCK..].to_vec())).unwrap();
        assert!(matches!(ch.recv().unwrap(), Frame::Ack(0, 0)));
        poll(&mut ch);
        ch.send(Frame::Data(0, 0, content[..BLOCK].to_vec())).unwrap();
        assert!(matches!(ch.recv().unwrap(), Frame::Ack(0, n) if n == BLOCK as u64));
        ch.wire.shutdown(std::net::Shutdown::Both).unwrap();
        peer.join().unwrap();
    });
    let sender = fixture(&root.path().join("send.db"), std::slice::from_ref(&source), "resume", "send");
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let task = fixture(&path, std::slice::from_ref(&source), "resume", "receive");
            assert_eq!(task.state().unwrap().as_deref(), Some("interrupted"));
            assert_eq!(task.water().unwrap(), [BLOCK as u64]);
            let mut ch = channel(&mut server, Role::Server);
            assert!(matches!(ch.recv().unwrap(), Frame::Resume(offer) if offer.digest == task.offer.digest));
            let before = count(&task, "sync_change");
            receive_task(&mut ch, &task, |_| panic!("accepted directory must be reused"), root.path()).unwrap();
            assert_eq!(count(&task, "sync_change"), before);
            assert_eq!(count(&task, "item"), 1);
            assert_eq!(count(&task, "item_file"), 1);
            task.db(|db| {
                let batch = crate::sync_batch::Batch::read_outgoing(db, 0, clip_store::settings::SyncChunkSize::Mb20)
                    .map_err(|error| io::Error::other(format!("{error:?}")))?;
                assert!(batch.is_none());
                let path: String = db.connection().query_row(
                    "SELECT path FROM manual_media_task t JOIN item i ON i.id=t.local_card_id
                     JOIN item_file f ON f.item_uid=i.uid WHERE i.kind=4 AND t.state='complete'
                     AND t.staging_name IS NULL", [], |r| r.get(0)).unwrap();
                // 库里存普通盘符路径：卡面预览不该出现 \\?\ 前缀。
                assert!(!path.starts_with(r"\\?\"), "{path}");
                assert_eq!(PathBuf::from(path), dest.join("file.txt"));
                assert!(!manual_media::cancel(db, &task.key)?);
                Ok(())
            }).unwrap();
            assert_eq!(task.state().unwrap().as_deref(), Some("complete"));
            assert_eq!(count(&task, "sync_change"), before);
            assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
        });
        let mut ch = channel(&mut client, Role::Client);
        ch.send(Frame::Resume(sender.offer.clone())).unwrap();
        send_task(&mut ch, &sender, std::slice::from_ref(&source), &|| MediaControl::Continue).unwrap();
        peer.join().unwrap();
    });
    assert_eq!(sender.state().unwrap().as_deref(), Some("complete"));
    assert_eq!(std::fs::read(dest.join("file.txt")).unwrap(), content);
}

fn poll(ch: &mut Channel<'_>) {
    ch.send(Frame::Control(Action::Poll, false)).unwrap();
    assert!(matches!(ch.recv().unwrap(), Frame::Control(Action::Poll, true)));
}

#[test]
fn pause_retry_preserves_water_and_completes_without_staging() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("received");
    std::fs::create_dir(&dest).unwrap();
    let source = root.path().join("file.txt");
    let payload = vec![7; BLOCK + 17];
    std::fs::write(&source, &payload).unwrap();
    let files = std::slice::from_ref(&source);
    let sender = fixture(&root.path().join("send.db"), files, "pause", "send");
    for retry in [false, true] {
        let (mut client, mut server) = sockets();
        std::thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let receiver = fixture(&root.path().join("recv.db"), files, "pause", "receive");
                if retry {
                    assert_eq!(receiver.water().unwrap(), [BLOCK as u64]);
                } else {
                    receiver.db(|db| disk::accept(db.connection(), &receiver.key, &dest)).unwrap();
                }
                receive_task(&mut channel(&mut server, Role::Server), &receiver, |_| panic!(), root.path()).unwrap();
                assert_eq!(receiver.state().unwrap().unwrap(), if retry { "complete" } else { "paused" });
                assert_eq!(count(&receiver, "item"), i64::from(retry));
                if !retry { assert_eq!(receiver.water().unwrap(), [BLOCK as u64]); }
            });
            let polls = std::cell::Cell::new(0);
            send_task(&mut channel(&mut client, Role::Client), &sender, files, &|| {
                polls.set(polls.get() + 1);
                if !retry && polls.get() == 2 { MediaControl::Pause } else { MediaControl::Continue }
            }).unwrap();
            assert_eq!(polls.get(), 2);
            if !retry { assert_eq!(sender.water().unwrap(), [BLOCK as u64]); }
            peer.join().unwrap();
        });
    }
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
    assert_eq!(std::fs::read(dest.join("file.txt")).unwrap(), payload);
}

#[test]
fn reopened_paused_transfer_continues_from_either_endpoint() {
    use crate::sync_secret::{self, Slot};
    let _serial = AUTHENTICATED_SEND_TEST.lock().unwrap();
    for from_receiver in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let dest = b.join("received");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let identity = |root: &std::path::Path| {
            sync_secret::save(root, Slot::LanPassphrase, b"isolated resume fixture").unwrap();
            let key = sync_lan::load_identity(root).unwrap();
            let public = x25519_dalek::PublicKey::from(&key).to_bytes();
            (hex(&sync_lan::device_id(&public)), hex(&public))
        };
        let (a_uid, a_key) = identity(&a);
        let (b_uid, b_key) = identity(&b);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let source = a.join("video.bin");
        let size = if std::env::var_os("CLIPLINE_TEST_LARGE_MEDIA").is_some() {
            400 * BLOCK
        } else {
            BLOCK + 19
        };
        let mut file = std::fs::File::create(&source).unwrap();
        let block = vec![73; BLOCK];
        for offset in (0..size).step_by(BLOCK) {
            file.write_all(&block[..(size - offset).min(BLOCK)]).unwrap();
        }
        drop(file);
        let paths = std::slice::from_ref(&source);
        let (manifest, bytes) = prepare_manifest(paths, None).unwrap();
        let offer = Offer { id: format!("restart-{from_receiver}"), card: "source-card".into(),
            digest: digest(&bytes), total: size as u64 };
        {
            let mut a_db = crate::open_sync_test_db(&a.join("db")).unwrap();
            let mut b_db = crate::open_sync_test_db(&b.join("db")).unwrap();
            a_db.register_lan_peer(&b_uid, "B", &addr, &b_key, "stream-b").unwrap();
            b_db.register_lan_peer(&a_uid, "A", &addr, &a_key, "stream-a").unwrap();
            let mut sender = Task::new(b_uid.clone(), a_db.lan_trust(&b_uid).unwrap().0,
                "send", offer.clone(), manifest.entries).unwrap();
            let mut receiver = Task::new(a_uid.clone(), b_db.lan_trust(&a_uid).unwrap().0,
                "receive", offer.clone(), serde_json::from_slice(&bytes).unwrap()).unwrap();
            sender.isolated = Some(a_db);
            receiver.isolated = Some(b_db);
            sender.create_with_paths(&bytes, paths).unwrap();
            receiver.create(&bytes).unwrap();
            receiver.db(|db| disk::accept(db.connection(), &receiver.key, &dest)).unwrap();
            let (mut client, mut server) = sockets();
            std::thread::scope(|scope| {
                let receiver = scope.spawn(move || receive_task(&mut channel(&mut server, Role::Server),
                    &receiver, |_| panic!(), std::path::Path::new(".")).unwrap());
                let polls = std::cell::Cell::new(0);
                send_task(&mut channel(&mut client, Role::Client), &sender, paths, &|| {
                    polls.set(polls.get() + 1);
                    if polls.get() == 2 { MediaControl::Pause } else { MediaControl::Continue }
                }).unwrap();
                receiver.join().unwrap();
            });
        }
        for (path, direction) in [(&a, "send"), (&b, "receive")] {
            ENDPOINT.set(Some((path.to_owned(), Db::open_at(&path.join("db")).unwrap())));
            let row = db_io(|db| Ok(store::parked(db.connection()).unwrap().remove(0))).unwrap();
            crate::sync_activity::forget_media(row.key.device_row, &offer.id, direction);
            restore_media();
            let restored = crate::sync_activity::snapshot().manual_media.into_iter()
                .find(|entry| entry.offer_id == offer.id && entry.direction == direction).unwrap();
            assert_eq!((restored.phase, restored.done_bytes, restored.total_bytes), ("paused", BLOCK as u64, offer.total));
            ENDPOINT.take();
        }
        let (client_root, server_root) = if from_receiver { (&b, &a) } else { (&a, &b) };
        std::thread::scope(|scope| {
            let server = scope.spawn(move || {
                ENDPOINT.set(Some((server_root.to_owned(), Db::open_at(&server_root.join("db")).unwrap())));
                let (mut wire, _) = listener.accept().unwrap();
                prepare(&wire).unwrap();
                let mut tag = [0; 4];
                wire.read_exact(&mut tag).unwrap();
                assert_eq!(&tag, b"CLM1");
                receive(&mut wire).unwrap();
            });
            ENDPOINT.set(Some((client_root.to_owned(), Db::open_at(&client_root.join("db")).unwrap())));
            let row = db_io(|db| Ok(store::parked(db.connection()).unwrap().remove(0))).unwrap();
            parked::run(&row, MediaControl::Continue).unwrap();
            ENDPOINT.take();
            server.join().unwrap();
        });
        let mut published = std::fs::File::open(dest.join("video.bin")).unwrap();
        let mut hash = Sha256::new();
        assert_eq!(io::copy(&mut published, &mut hash).unwrap(), offer.total);
        let entries: Vec<Entry> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(entries[0].sha256.as_deref(), Some(format!("{:x}", hash.finalize()).as_str()));
        for path in [&a, &b] {
            let db = Db::open_at(&path.join("db")).unwrap();
            assert!(store::parked(db.connection()).unwrap().is_empty());
            let state: String = db.connection().query_row("SELECT state FROM manual_media_task", [], |r| r.get(0)).unwrap();
            assert_eq!(state, "complete");
        }
    }
}

#[test]
fn cancellation_from_either_side_removes_rows_and_staging() {
    for receiver_cancels in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("received");
        std::fs::create_dir(&dest).unwrap();
        let source = root.path().join("file.txt");
        std::fs::write(&source, b"payload").unwrap();
        let id = if receiver_cancels { "receiver-cancel" } else { "sender-cancel" };
        let files = std::slice::from_ref(&source);
        let sender = fixture(&root.path().join("send.db"), files, id, "send");
        let (mut client, mut server) = sockets();
        if receiver_cancels { request_media_control("test-peer", id, MediaControl::Cancel); }
        std::thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let receiver = fixture(&root.path().join("recv.db"), files, id, "receive");
                receiver.db(|db| disk::accept(db.connection(), &receiver.key, &dest)).unwrap();
                receive_task(&mut channel(&mut server, Role::Server), &receiver, |_| None, root.path()).unwrap();
                assert_eq!(count(&receiver, "manual_media_task"), 0);
                assert_eq!(count(&receiver, "manual_media_part"), 0);
                assert_eq!(count(&receiver, "item"), 0);
                assert_eq!(count(&receiver, "item_file"), 0);
                assert!(!crate::sync_activity::snapshot().manual_media.iter()
                    .any(|m| m.offer_id == id && m.direction == "receive"));
            });
            let result = send_task(&mut channel(&mut client, Role::Client), &sender, files, &|| {
                if receiver_cancels { MediaControl::Continue } else { MediaControl::Cancel }
            });
            // 对端取消要报出来；自己取消就静默收摊。
            if receiver_cancels {
                assert_eq!(result.unwrap_err().to_string(), DECLINED);
            } else {
                result.unwrap();
            }
            peer.join().unwrap();
        });
        assert_eq!(count(&sender, "manual_media_task"), 0);
        assert_eq!(count(&sender, "manual_media_part"), 0);
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        assert_eq!(std::fs::read(&source).unwrap(), b"payload");
    }
}

/// 界面上的暂停/取消与发送端的控制闭包走同一个入口：取一次就消耗掉。
#[test]
fn outbound_control_is_taken_once() {
    request_media_control("ui-peer", "ui-offer", MediaControl::Pause);
    assert_eq!(outbound_control("ui-peer", "ui-offer"), Some(MediaControl::Pause));
    assert_eq!(outbound_control("ui-peer", "ui-offer"), None);
    // 别的任务取不走别人的请求。
    request_media_control("ui-peer", "other-offer", MediaControl::Cancel);
    assert_eq!(outbound_control("ui-peer", "ui-offer"), None);
    assert_eq!(outbound_control("ui-peer", "other-offer"), Some(MediaControl::Cancel));
}

fn webp_bytes() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::WebP).unwrap();
    out.into_inner()
}

#[test]
fn image_send_and_receive_through_authenticated_tcp_entries() {
    use crate::sync_secret::{self, Slot};
    let _serial = AUTHENTICATED_SEND_TEST.lock().unwrap();
    let sender_root = tempfile::tempdir().unwrap();
    let receiver_root = tempfile::tempdir().unwrap();
    let a = sender_root.path();
    let b = receiver_root.path();
    let identity = |root: &std::path::Path| {
        sync_secret::save(root, Slot::LanPassphrase, b"isolated loopback fixture").unwrap();
        let key = sync_lan::load_identity(root).unwrap();
        let public = x25519_dalek::PublicKey::from(&key).to_bytes();
        (hex(&sync_lan::device_id(&public)), hex(&public))
    };
    let (a_uid, a_key) = identity(a);
    let (b_uid, b_key) = identity(b);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut a_db = crate::open_sync_test_db(&a.join("a.db")).unwrap();
    let mut b_db = crate::open_sync_test_db(&b.join("b.db")).unwrap();
    a_db.register_lan_peer(&b_uid, "B", &addr, &b_key, "stream-b").unwrap();
    b_db.register_lan_peer(&a_uid, "A", &addr, &a_key, "stream-a").unwrap();
    let content = webp_bytes();
    let source = a.join("cat.webp");
    std::fs::write(&source, &content).unwrap();
    let state = |db: &Db| -> (String, Option<String>) {
        db.connection().query_row("SELECT state, error_code FROM manual_media_task", [],
            |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    };
    let server = std::thread::spawn({
        let b = b.to_owned();
        move || {
            ENDPOINT.set(Some((b, b_db)));
            // 发端遇到 EOF 会重试，四次都由真实入口接收。
            for _ in 0..=3 {
                let (mut wire, _) = listener.accept().unwrap();
                prepare(&wire).unwrap();
                let mut tag = [0; 4];
                wire.read_exact(&mut tag).unwrap();
                assert_eq!(&tag, b"CLM1");
                match receive(&mut wire) {
                    Ok(()) => return Ok(()),
                    Err(err) => eprintln!("image TCP receive: {:?}: {err}", err.kind()),
                }
            }
            Err("图片接收四次都失败")
        }
    });
    ENDPOINT.set(Some((a.to_owned(), a_db)));
    let sent = send_image(&b_uid, "image-tcp-entry", "image-card", &source, "photo.webp", || MediaControl::Continue);
    let (_, a_db) = ENDPOINT.take().unwrap();
    if let Err(err) = &sent {
        panic!("image TCP send: {:?}: {err}", err.kind());
    }
    server.join().unwrap().unwrap();
    let b_db = Db::open_at(&b.join("b.db")).unwrap();
    let states = (state(&a_db), state(&b_db));
    eprintln!("image TCP states (send, receive): {states:?}");
    assert_eq!(states, (("complete".into(), None), ("complete".into(), None)));
    let kinds = b_db.connection().prepare("SELECT kind FROM item").unwrap()
        .query_map([], |row| row.get::<_, i64>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(kinds, [3]);
    let sha = digest(&content);
    let file = b.join("data/images").join(&sha[..2]).join(format!("{sha}.webp"));
    assert_eq!(std::fs::read(file).unwrap(), content);
    assert_eq!(std::fs::read_dir(b.join("manual-media")).unwrap().count(), 0);
}

/// 图片条目的清单：与发送端 `send_image` 生成的那一份一致。
fn image_fixture(path: &std::path::Path, source: &std::path::Path, id: &str, direction: &str) -> Task {
    let mut manifest = manual_media::enumerate(&[source.to_path_buf()]).unwrap();
    manifest.entries[0].relative_path = format!("{IMAGE_TAG}photo.webp");
    let bytes = serde_json::to_vec(&manifest.entries).unwrap();
    let offer = Offer { id: id.into(), card: "image-card".into(), digest: digest(&bytes), total: manifest.total_bytes };
    let mut task = Task::new("test-peer".into(), 1, direction, offer, manifest.entries).unwrap();
    task.isolated = Some(Db::open_at(path).unwrap());
    if task.state().unwrap().is_none() { task.create(&bytes).unwrap(); }
    task
}

#[test]
fn image_receive_skips_folder_picker_and_builds_image_card() {
    let root = tempfile::tempdir().unwrap();
    let assets = root.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    let source = root.path().join("cat.webp");
    let content = webp_bytes();
    std::fs::write(&source, &content).unwrap();
    let sha = clip_store::db::asset::sha256_hex(&content);
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let receiver = image_fixture(&root.path().join("img.db"), &source, "image", "receive");
            // 图片不走目录选择：这个闭包一旦被调用就说明分流错了。
            receive_task(&mut channel(&mut server, Role::Server), &receiver,
                |_| panic!("图片不弹目录选择"), &assets).unwrap();
            assert_eq!(receiver.state().unwrap().as_deref(), Some("complete"));
            assert_eq!(count(&receiver, "item"), 1, "只建一张卡");
            receiver.db(|db| {
                let (kind, card): (i64, i64) = db.connection().query_row(
                    "SELECT i.kind, t.local_card_id FROM item i
                     JOIN manual_media_task t ON t.local_card_id=i.id", [], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(io::Error::other)?;
                assert_eq!(kind, 3, "接收的图片卡 kind = 3");
                assert!(card > 0);
                let images: i64 = db.connection().query_row(
                    "SELECT count(*) FROM item_image WHERE image_uid IS NOT NULL", [], |r| r.get(0))
                    .map_err(io::Error::other)?;
                assert_eq!(images, 1, "图片引用落在 item_image");
                Ok(())
            }).unwrap();
            let file = assets.join("data/images").join(&sha[..2]).join(format!("{sha}.webp"));
            assert!(file.exists(), "图片按内容寻址落成 webp");
            assert_eq!(std::fs::read(&file).unwrap(), content);
            assert_eq!(std::fs::read_dir(assets.join("manual-media")).unwrap().count(), 0, "完成收走暂存");
            dismiss_snapshot_row(&receiver);
            assert_eq!(count(&receiver, "item"), 1);
            assert_eq!(std::fs::read(&file).unwrap(), content);
        });
        let sender = image_fixture(&root.path().join("img-send.db"), &source, "image", "send");
        send_task(&mut channel(&mut client, Role::Client), &sender, std::slice::from_ref(&source), &|| MediaControl::Continue).unwrap();
        peer.join().unwrap();
        dismiss_snapshot_row(&sender);
        assert_eq!(std::fs::read(&source).unwrap(), content);
    });
}

#[test]
fn sender_retains_readable_failure_when_peer_rejects_finish() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"payload").unwrap();
    let paths = std::slice::from_ref(&source);
    let id = "finish-rejected";
    let sender = fixture(&root.path().join("finish.db"), paths, id, "send");
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let mut ch = channel(&mut server, Role::Server);
            ch.send(Frame::Decision(Decision::Accepted(vec![0]))).unwrap();
            for finishing in [false, true] {
                assert!(matches!(ch.recv().unwrap(), Frame::Control(Action::Poll, false)));
                ch.send(Frame::Control(Action::Poll, true)).unwrap();
                if finishing {
                    assert!(matches!(ch.recv().unwrap(), Frame::Finish));
                    ch.send(Frame::Result(false)).unwrap();
                } else {
                    assert!(matches!(ch.recv().unwrap(), Frame::Data(0, 0, bytes) if bytes == b"payload"));
                    ch.send(Frame::Ack(0, 7)).unwrap();
                }
            }
        });
        let error = send_task(&mut channel(&mut client, Role::Client), &sender, paths,
            &|| MediaControl::Continue).unwrap_err();
        peer.join().unwrap();
        sender.finish_error(&error);
    });
    assert_eq!(sender.state().unwrap().as_deref(), Some("failed"));
    let stored: String = sender.db(|db| db.connection().query_row(
        "SELECT error_code FROM manual_media_task WHERE offer_id = ?1", [id], |row| row.get(0),
    ).map_err(io::Error::other)).unwrap();
    eprintln!("finish-rejected error_code={stored}");
    assert!(stored.contains("对端收尾失败"), "{stored}");
    assert_eq!(media_row(id, "send"), Some(("failed".into(), Some(stored))));
}

#[test]
fn accepted_invalid_image_keeps_both_failed_rows() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("invalid.webp");
    std::fs::write(&source, b"not an image").unwrap();
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let receiver = image_fixture(&root.path().join("invalid-recv.db"), &source, "invalid-image", "receive");
            let err = receive_task(&mut channel(&mut server, Role::Server), &receiver,
                |_| panic!("图片不弹目录选择"), root.path()).unwrap_err();
            assert!(err.to_string().contains("读取接收图片尺寸失败"), "{err}");
            assert_eq!(receiver.state().unwrap().as_deref(), Some("failed"));
            assert_eq!(count(&receiver, "item"), 0);
            let (phase, code) = media_row("invalid-image", "receive").unwrap();
            assert_eq!(phase, "failed");
            assert!(code.unwrap().starts_with("InvalidData: 读取接收图片尺寸失败"));
            dismiss_snapshot_row(&receiver);
        });
        let sender = image_fixture(&root.path().join("invalid-send.db"), &source, "invalid-image", "send");
        let err = send_task(&mut channel(&mut client, Role::Client), &sender,
            std::slice::from_ref(&source), &|| MediaControl::Continue).unwrap_err();
        assert!(sender.accepted.get());
        sender.finish_error(&err);
        assert_eq!(sender.state().unwrap().as_deref(), Some("failed"));
        dismiss_snapshot_row(&sender);
        peer.join().unwrap();
    });
}

#[test]
fn image_staging_refuses_junction_with_readable_error() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let junction = root.path().join("manual-media");
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction).arg(&target).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let source = root.path().join("cat.webp");
    std::fs::write(&source, webp_bytes()).unwrap();
    let receiver = image_fixture(&root.path().join("junction.db"), &source, "junction", "receive");
    let (_client, mut server) = sockets();
    let error = receive_task(&mut channel(&mut server, Role::Server), &receiver,
        |_| panic!("图片不弹目录选择"), root.path()).unwrap_err();
    assert!(error.to_string().contains("manual-media") && error.to_string().contains("普通 Windows 目录"), "{error}");
    assert!(!receiver.accepted.get());
    let code = format!("{:?}: {error}", error.kind());
    assert_eq!(receiver.state().unwrap().as_deref(), Some("failed"));
    let stored: String = receiver.db(|db| db.connection().query_row(
        "SELECT error_code FROM manual_media_task", [], |r| r.get(0)).map_err(io::Error::other)).unwrap();
    assert_eq!(stored, code);
    assert_eq!(media_row("junction", "receive"), Some(("failed".into(), Some(code.clone()))));
    eprintln!("image staging error_code: {code}");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    dismiss_snapshot_row(&receiver);
}

#[test]
fn waiting_exit_clears_cancelled_rows_and_keeps_disconnect_failure() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"payload").unwrap();
    for id in ["timeout", "waiting-sender-cancel", "waiting-receiver-cancel", "picker-cancel", "peer-left"] {
        let (mut client, mut server) = sockets();
        std::thread::scope(|scope| {
            let receiver = scope.spawn(|| {
                let task = fixture(&root.path().join(format!("{id}.db")), std::slice::from_ref(&source), id, "receive");
                let timeout = if id == "timeout" { Duration::ZERO } else { WAIT_ACCEPT };
                let result = receive_with_timeout(&mut channel(&mut server, Role::Server), &task, |_| {
                    assert_eq!(id, "picker-cancel");
                    let (tx, rx) = mpsc::channel();
                    tx.send(None).unwrap();
                    Some(rx)
                }, root.path(), timeout);
                if matches!(id, "peer-left" | "timeout") {
                    let error = result.unwrap_err();
                    if id == "timeout" { assert_eq!(error.kind(), io::ErrorKind::TimedOut); }
                    assert_eq!(task.state().unwrap().as_deref(), Some("failed"));
                    assert_eq!(media_row(id, "receive"), Some(("failed".into(), Some(format!("{:?}: {error}", error.kind())))));
                    dismiss_snapshot_row(&task);
                } else {
                    result.unwrap();
                    assert!(task.state().unwrap().is_none());
                }
            });
            let mut ch = channel(&mut client, Role::Client);
            assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Pending)));
            assert_eq!(media_row(id, "receive").unwrap().0, "waiting");
            match id {
                "waiting-sender-cancel" | "waiting-receiver-cancel" => {
                    if id == "waiting-receiver-cancel" { request_media_control("test-peer", id, MediaControl::Cancel); }
                    ch.send(Frame::Control(if id == "waiting-sender-cancel" { Action::Cancel } else { Action::Poll }, false)).unwrap();
                    assert!(matches!(ch.recv().unwrap(), Frame::Control(Action::Cancel, true)));
                }
                "peer-left" => ch.wire.shutdown(std::net::Shutdown::Both).unwrap(),
                _ => {
                    if id == "picker-cancel" { request_media_accept("test-peer", id); }
                    poll(&mut ch);
                    if id == "picker-cancel" {
                        assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Pending)));
                        poll(&mut ch);
                    }
                    assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Declined)));
                }
            }
            receiver.join().unwrap();
            assert!(media_row(id, "receive").is_none(), "{id}");
        });
    }
}

fn dismiss_snapshot_row(task: &Task) {
    let row = crate::sync_activity::snapshot().manual_media.into_iter()
        .find(|row| row.offer_id == task.offer.id && row.direction == task.key.direction).unwrap();
    assert_eq!(row.device_row, task.key.device_row);
    dismiss_media_with(&row, |row| task.db(|db| dismiss_media_in(db, row))).unwrap();
    assert!(task.state().unwrap().is_none());
    assert_eq!(count(task, "manual_media_part"), 0);
    assert!(media_row(&task.offer.id, &task.key.direction).is_none());
}

#[test]
fn legacy_peer_leaves_no_task_rows_or_cards() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"payload").unwrap();
    let sender = fixture(&root.path().join("send.db"), std::slice::from_ref(&source), "legacy", "send");
    // 旧端只认 CLT1：读到 CLM1 标签就断开。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = match listener.local_addr().unwrap() {
        std::net::SocketAddr::V4(addr) => addr,
        other => panic!("只绑 IPv4：{other}"),
    };
    let legacy = std::thread::spawn(move || {
        let (mut wire, _) = listener.accept().unwrap();
        let mut tag = [0u8; 4];
        let _ = wire.read_exact(&mut tag);
        assert_eq!(&tag, b"CLM1");
    });
    let bytes = serde_json::to_vec(&sender.entries).unwrap();
    let error = send_task_loop(addr, &sender, std::slice::from_ref(&source), &bytes, false, || MediaControl::Continue).unwrap_err();
    legacy.join().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported, "旧端要报版本不支持：{error:?}");
    assert_eq!(count(&sender, "manual_media_task"), 0, "失败不留任务行");
    assert_eq!(count(&sender, "manual_media_part"), 0);
    assert_eq!(count(&sender, "item"), 0, "失败不建空卡");
    assert_eq!(count(&sender, "item_file"), 0);
}

#[test]
fn send_failure_maps_to_user_message() {
    use std::io::ErrorKind::*;
    let err = |kind| io::Error::new(kind, "x");
    assert_eq!(classify_send_failure(&err(Unsupported)), SendFailure::Unsupported);
    for kind in [TimedOut, ConnectionRefused, ConnectionAborted, NotConnected] {
        assert_eq!(classify_send_failure(&err(kind)), SendFailure::Unreachable);
    }
    assert_eq!(classify_send_failure(&err(PermissionDenied)), SendFailure::Other);
    assert_eq!(classify_send_failure(&io::Error::new(InvalidInput, NAME_CONFLICT)), SendFailure::NameConflict);
    assert_eq!(classify_send_failure(&io::Error::new(InvalidInput, "别的输入错")), SendFailure::Other);
}

#[test]
fn real_image_tag_directory_is_refused_with_readable_error() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(IMAGE_TAG.trim_end_matches('/'));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cat.webp"), webp_bytes()).unwrap();
    // 真名撞上图片约定：整批不发出，也不建任务行。
    let Err(error) = prepare_manifest(std::slice::from_ref(&dir), None) else { panic!("真名撞前缀要拦住") };
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), NAME_CONFLICT, "提示要能直接给界面");
    assert_eq!(classify_send_failure(&error), SendFailure::NameConflict);
}

#[test]
fn plain_directory_passes_the_name_check() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("photos");
    std::fs::create_dir_all(dir.join("trip")).unwrap();
    std::fs::write(dir.join("a.txt"), b"a").unwrap();
    std::fs::write(dir.join("trip/b.txt"), b"b").unwrap();
    let (manifest, _) = prepare_manifest(std::slice::from_ref(&dir), None).unwrap();
    let files: Vec<_> = manifest.entries.iter().filter(|e| e.entry_kind == "file").collect();
    assert_eq!(files.len(), 2, "文件条目不缺也不多");
    assert_eq!(files[0].relative_path, "photos/a.txt");
    assert_eq!(files[1].relative_path, "photos/trip/b.txt");
}

#[test]
fn image_manifest_keeps_its_prefix() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("cat.webp");
    std::fs::write(&source, webp_bytes()).unwrap();
    let (mut manifest, bytes) = prepare_manifest(std::slice::from_ref(&source), Some("cat.webp")).unwrap();
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].relative_path, format!("{IMAGE_TAG}cat.webp"));
    assert!(image_mode(&manifest.entries), "图片分支仍按原逻辑加前缀");
    assert_eq!(manual_media::validate_manifest(&manifest.entries, bytes.len()).unwrap(), manifest.total_bytes);
    manifest.entries[0].relative_path = format!("{IMAGE_TAG}nested/cat.webp");
    assert!(manual_media::validate_manifest(&manifest.entries, bytes.len()).is_err());
    manifest.entries[0].relative_path = format!("{IMAGE_TAG}cat.webp");
    let mut other = manual_media::enumerate(&[source]).unwrap().entries.remove(0);
    other.entry_idx = 1;
    manifest.entries.push(other);
    assert!(manual_media::validate_manifest(&manifest.entries, bytes.len()).is_err());
}

fn media_row(offer: &str, direction: &str) -> Option<(String, Option<String>)> {
    crate::sync_activity::snapshot().manual_media.iter()
        .find(|row| row.offer_id == offer && row.direction == direction)
        .map(|row| (row.phase.to_owned(), row.error_code.clone()))
}

/// 等待态不碰选目录回调：点了「接收」才拉起选择器。
#[test]
fn waiting_does_not_pick_a_folder_until_accepted() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("received");
    std::fs::create_dir(&dest).unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"payload").unwrap();
    let id = "accept-gate";
    let picked = AtomicBool::new(false);
    let (mut client, mut server) = sockets();
    std::thread::scope(|scope| {
        let peer = scope.spawn(|| {
            let receiver = fixture(&root.path().join("recv.db"), std::slice::from_ref(&source), id, "receive");
            let (tx, rx) = mpsc::channel();
            tx.send(Some(dest.clone())).unwrap();
            let error = receive_task(&mut channel(&mut server, Role::Server), &receiver, |_| {
                picked.store(true, Ordering::SeqCst);
                Some(rx)
            }, root.path()).unwrap_err();
            assert!(matches!(error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset), "{error:?}");
        });
        let mut ch = channel(&mut client, Role::Client);
        assert!(matches!(ch.recv().unwrap(), Frame::Decision(Decision::Pending)));
        poll(&mut ch);
        std::thread::sleep(Duration::from_millis(120));
        assert!(!picked.load(Ordering::SeqCst), "点接收之前不许弹目录选择");
        request_media_accept("test-peer", id);
        loop {
            match ch.recv().unwrap() {
                Frame::Decision(Decision::Pending) => poll(&mut ch),
                Frame::Decision(Decision::Accepted(_)) => break,
                other => panic!("没等到接受：{other:?}"),
            }
        }
        assert!(picked.load(Ordering::SeqCst), "点接收之后才拉起选择器");
        ch.wire.shutdown(std::net::Shutdown::Both).unwrap();
        peer.join().unwrap();
    });
}

/// 两条接收能同时在等待态：一条停着不再挡住另一条的握手。
#[test]
fn two_receivers_wait_side_by_side() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"payload").unwrap();
    let files = std::slice::from_ref(&source);
    let (mut client_a, mut server_a) = sockets();
    let (mut client_b, mut server_b) = sockets();
    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            let receiver = fixture(&root.path().join("a.db"), files, "wait-a", "receive");
            let _ = receive_task(&mut channel(&mut server_a, Role::Server), &receiver, |_| None, root.path());
        });
        let b = scope.spawn(|| {
            let receiver = fixture(&root.path().join("b.db"), files, "wait-b", "receive");
            let _ = receive_task(&mut channel(&mut server_b, Role::Server), &receiver, |_| None, root.path());
        });
        let mut ch_a = channel(&mut client_a, Role::Client);
        let mut ch_b = channel(&mut client_b, Role::Client);
        assert!(matches!(ch_a.recv().unwrap(), Frame::Decision(Decision::Pending)), "第一条进等待态");
        assert!(matches!(ch_b.recv().unwrap(), Frame::Decision(Decision::Pending)), "第二条也要进等待态");
        poll(&mut ch_a);
        poll(&mut ch_b);
        ch_a.wire.shutdown(std::net::Shutdown::Both).unwrap();
        ch_b.wire.shutdown(std::net::Shutdown::Both).unwrap();
        a.join().unwrap();
        b.join().unwrap();
    });
}

/// 握手阶段断掉不算「重连中」，真传过字节之后才算。
#[test]
fn handshake_failure_is_not_reconnecting() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("file.txt");
    std::fs::write(&source, b"x").unwrap();
    let files = std::slice::from_ref(&source);
    let send = fixture(&root.path().join("s.db"), files, "phase-send", "send");
    let error = io::Error::new(io::ErrorKind::UnexpectedEof, "连接断开".repeat(30));
    send.finish_error(&error);
    assert!(send.state().unwrap().is_none());
    assert!(media_row("phase-send", "send").is_none());
    let recv = fixture(&root.path().join("r.db"), files, "phase-recv", "receive");
    recv.move_to("waiting", "running").unwrap();
    recv.accepted.set(true);
    recv.finish_error(&error);
    let (phase, code) = media_row("phase-recv", "receive").unwrap();
    assert_eq!(phase, "failed");
    let code = code.unwrap();
    assert_eq!(code.strip_prefix("UnexpectedEof: ").unwrap().chars().count(), 80);
    recv.db(|db| {
        let saved: String = db.connection().query_row("SELECT error_code FROM manual_media_task", [], |r| r.get(0))
            .map_err(io::Error::other)?;
        assert_eq!(saved, code);
        Ok(())
    }).unwrap();
}

/// 本机发送通道被占时报「忙」，不是「连接失败」。
#[test]
fn busy_send_channel_is_readable() {
    let error = io::Error::from(io::ErrorKind::WouldBlock);
    assert_eq!(classify_send_failure(&error), SendFailure::Busy);
}
