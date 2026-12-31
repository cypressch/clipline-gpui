use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use super::*;
use crate::{
    sync_dav::{LogError, field::FieldDav},
    sync_v2::{ChangeBatchV2, baseline::FrozenBaseline},
};

type Objects = BTreeMap<String, Vec<u8>>;
type Visibility = BTreeMap<String, Option<Vec<u8>>>;

struct DavFixture {
    endpoint: Endpoint,
    records: Arc<Mutex<Objects>>,
    reads: Arc<Mutex<Visibility>>,
    deny_delete: Arc<Mutex<Option<String>>>,
    requests: Arc<Mutex<Vec<(String, String)>>>,
    stop: mpsc::Sender<()>,
    server: std::thread::JoinHandle<Vec<(String, Vec<u8>)>>,
}

impl DavFixture {
    fn start(initial: Objects) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::loopback_fixture(listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (stop, done) = mpsc::channel();
        let reads = Arc::new(Mutex::new(Visibility::new()));
        let records = Arc::new(Mutex::new(initial));
        let deny_delete = Arc::new(Mutex::new(None::<String>));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server_requests = requests.clone();
        let server_reads = reads.clone();
        let server_records = records.clone();
        let server_deny = deny_delete.clone();
        let server = std::thread::spawn(move || {
            let mut writes = Vec::new();
            while matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut request = BufReader::new(&mut stream);
                let mut line = String::new();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap().to_owned();
                let path = parts.next().unwrap().to_owned();
                server_requests.lock().unwrap().push((method.clone(), path.clone()));
                let mut size = 0;
                loop {
                    line.clear();
                    assert_ne!(request.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" { break }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            size = value.trim().parse().unwrap();
                        }
                    }
                }
                let mut body = vec![0; size];
                request.read_exact(&mut body).unwrap();
                let mut overrides = server_reads.lock().unwrap();
                let mut records = server_records.lock().unwrap();
                let generated = if method == "PROPFIND"
                    && (path.starts_with("/dav/field/") || path.starts_with("/dav/objects/"))
                    && !overrides.contains_key(&path)
                {
                    let names = records.keys().filter(|name| name.strip_prefix(&path)
                        .is_some_and(|tail| !tail.is_empty() && !tail.contains('/'))).collect::<Vec<_>>();
                    (!names.is_empty()).then(|| listing(names))
                } else { None };
                let (status, body): (_, &[u8]) = match method.as_str() {
                    "MKCOL" => ("405 Exists", &[]),
                    "PROPFIND" => match overrides.get(&path).and_then(Option::as_ref).or(generated.as_ref()) {
                        Some(xml) => ("207 Multi-Status", xml.as_slice()),
                        None => ("404 Not Found", &[]),
                    },
                    "GET" => match overrides.get(&path).map_or_else(|| records.get(&path), Option::as_ref) {
                        Some(bytes) => ("200 OK", bytes.as_slice()),
                        None => ("404 Not Found", &[]),
                    },
                    "DELETE" if server_deny.lock().unwrap().as_deref() == Some(&path) => ("403 Forbidden", &[]),
                    "DELETE" => {
                        if matches!(path.as_str(), "/dav/field/" | "/dav/v2/" | "/dav/v2-compat/") {
                            records.retain(|name, _| !name.starts_with(&path));
                            overrides.retain(|name, _| !name.starts_with(&path));
                        } else {
                            records.remove(&path);
                        }
                        ("204 No Content", &[])
                    }
                    "PUT" => {
                        writes.push((path.clone(), body.clone()));
                        records.insert(path, body);
                        ("204 No Content", &[])
                    }
                    _ => panic!("unexpected request {method} {path}"),
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(body).unwrap();
            }
            writes
        });
        Self { endpoint, records, reads, deny_delete, requests, stop, server }
    }

    fn finish(self) -> Vec<(String, Vec<u8>)> {
        self.stop.send(()).unwrap();
        self.server.join().unwrap()
    }
}

fn listing(paths: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<u8> {
    let mut xml = String::from("<D:multistatus xmlns:D=\"DAV:\">");
    for path in paths {
        let path = path.as_ref();
        xml.push_str(&format!("<D:response><D:href>{path}</D:href><D:propstat><D:prop><D:resourcetype/></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"));
    }
    xml.push_str("</D:multistatus>");
    xml.into_bytes()
}

#[test]
fn compact_base_resumes_without_rewriting_confirmed_blocks() {
    let directory = tempfile::tempdir().unwrap();
    let db = crate::open_sync_test_db(&directory.path().join("field.sqlite")).unwrap();
    let conn = db.connection();
    conn.execute_batch(
        "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n < 2000)
         INSERT INTO item(uid,kind,text,ts,updated_at)
         SELECT 'compact-' || n,0,'compact card',n,n FROM numbers;",
    )
    .unwrap();
    let capture = FrozenBaseline::capture(conn, directory.path(), &Default::default()).unwrap();
    let records = capture.shared();
    let device = records.first().unwrap().head.origin_device.as_str();
    let keys = Keys::expand(&[79; 32]).unwrap();
    let dav = DavFixture::start(Objects::new());
    let credentials = ("fixture", "synthetic");
    let mut initial = FieldDav::new(&dav.endpoint, credentials, &keys);
    let seed = initial.elect(device).unwrap().unwrap();
    let progress = std::cell::Cell::new(0);
    let interrupted = initial.publish_base(
        device,
        &seed,
        records.to_vec(),
        || progress.get() == 1,
        |done, _| progress.set(done),
    );
    assert!(matches!(interrupted, Err(LogError::Paused)));
    assert!(initial.read_base(&seed).unwrap().is_none());

    let mut resumed = FieldDav::new(&dav.endpoint, credentials, &keys);
    resumed
        .publish_base(
            device,
            &seed,
            records.to_vec(),
            || false,
            |_, _| {},
        )
        .unwrap();
    let mut joiner = FieldDav::new(&dav.endpoint, credentials, &keys);
    assert_eq!(joiner.elect("second-device").unwrap().as_ref(), Some(&seed));
    assert_eq!(joiner.read_base(&seed).unwrap().as_deref(), Some(records));
    let requests = dav.requests.lock().unwrap().clone();
    assert_eq!(
        requests.iter().filter(|(method, _)| method == "GET").count(),
        27
    );
    assert_eq!(
        requests.iter().filter(|(method, _)| method == "PUT").count(),
        5
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(method, path)| method == "PUT" && path.ends_with("/0.log.enc"))
            .count(),
        1
    );
    assert_eq!(
        dav.records
            .lock()
            .unwrap()
            .keys()
            .filter(|path| path.ends_with(".log.enc"))
            .count(),
        2
    );
    assert!(
        dav.records
            .lock()
            .unwrap()
            .keys()
            .all(|path| path.starts_with("/dav/field/"))
    );

    let other = DavFixture::start(Objects::new());
    let mut replacement = FieldDav::new(&other.endpoint, credentials, &keys);
    let new_seed = replacement.elect("new-seed").unwrap().unwrap();
    let seed_wire = other.records.lock().unwrap()["/dav/field/seed.enc"].clone();
    dav.records
        .lock()
        .unwrap()
        .insert("/dav/field/seed.enc".into(), seed_wire);
    assert!(matches!(joiner.read_base(&seed), Err(LogError::Paused)));
    assert!(joiner.read_base(&new_seed).unwrap().is_none());
    other.finish();
    dav.finish();
}

#[test]
fn field_devices_keep_one_head_and_can_leave_independently() {
    let directory = tempfile::tempdir().unwrap();
    let db = crate::open_sync_test_db(&directory.path().join("field.sqlite")).unwrap();
    let conn = db.connection();
    conn.execute_batch(
        "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n < 8)
         INSERT INTO item(uid,kind,text,ts,updated_at) SELECT 'card-' || n,0,'card',n,n FROM numbers;"
    ).unwrap();
    let capture = FrozenBaseline::capture(conn, directory.path(), &Default::default()).unwrap();
    let changes = capture.shared();
    let dav = DavFixture::start(Objects::new());
    let keys = Keys::expand(&[83; 32]).unwrap();
    let mut field = FieldDav::new(&dav.endpoint, ("fixture", "synthetic"), &keys);
    let seed = field.elect("west").unwrap().unwrap();
    field.register_head(&seed, "west").unwrap();
    field.register_head(&seed, "east").unwrap();
    assert_eq!(field.active_devices(&seed).unwrap(), ["east", "west"]);

    for (index, change) in changes.iter().take(8).enumerate() {
        let after = index as i64;
        let batch = ChangeBatchV2::new(after, vec![change.clone()]).unwrap();
        field.publish_log(&seed, "west", &batch, |_| Ok(())).unwrap();
        field
            .publish_log(&seed, "west", &batch, |_| {
                panic!("confirmed batch must not resend objects")
            })
            .unwrap();
        assert_eq!(
            field.read_log(&seed, "west", after, after + 1).unwrap(),
            batch
        );
    }
    assert_eq!(field.head(&seed, "west").unwrap(), Some(8));
    assert_eq!(field.head(&seed, "east").unwrap(), Some(0));
    field.mark_left(&seed, "east").unwrap();
    assert_eq!(field.active_devices(&seed).unwrap(), ["west"]);
    let activity = crate::sync_activity::Round::begin(crate::sync_activity::Transport::Dav);
    let mut budget = crate::sync_dav::merge::Budget::default();
    field
        .compact_logs(&seed, "west", 8, &activity, &mut budget)
        .unwrap();
    for (index, change) in changes.iter().take(8).enumerate() {
        let batch = field.read_log(&seed, "west", index as i64, 8).unwrap();
        assert_eq!(batch.changes(), std::slice::from_ref(change));
    }
    activity.complete();
    assert_eq!(
        dav.records
            .lock()
            .unwrap()
            .keys()
            .filter(|path| path.starts_with("/dav/field/heads/"))
            .count(),
        2
    );
    assert_eq!(
        dav.records
            .lock()
            .unwrap()
            .keys()
            .filter(|path| path.starts_with("/dav/field/logs/"))
            .count(),
        1
    );
    dav.finish();
}

#[test]
fn compact_field_session_joins_then_leaves_without_falling_back() {
    use crate::{
        db::sync::SyncDbExt as _,
        sync_activity::{Round, Transport},
        sync_dav::FieldOutcome,
        sync_worker::Transfer,
    };
    use clip_store::{db, settings::SyncChunkSize};
    use sha2::{Digest, Sha256};

    const ROLE: &str = "CLIPLINE_COMPACT_FIELD_TEST_ROLE";
    const TARGET: &str = "CLIPLINE_COMPACT_FIELD_TEST_TARGET";
    const TEST: &str = "sync_dav::field::tests::compact_field_session_joins_then_leaves_without_falling_back";
    let role = std::env::var(ROLE).ok();
    let run = |role: &str, address: Option<String>| {
        let sandbox = tempfile::tempdir().unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", TEST, "--nocapture"])
            .env(ROLE, role)
            .env("CLIPLINE_DATA_DIR", sandbox.path());
        if let Some(address) = address {
            command.env(TARGET, address);
        }
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    };
    if role.is_none() {
        run("seed", None);
        return;
    }
    let keys = Keys::expand(&[97; 32]).unwrap();
    let credentials = ("fixture", "synthetic");
    let path = clip_store::paths::data_dir();
    let registering = |endpoint: &Endpoint, sql: &str| {
        let namespace = endpoint.namespace(&keys, credentials.0);
        db::with(|db| {
            db.select_dav_root(&namespace, || Ok(())).unwrap();
            db.connection().execute_batch(sql).unwrap();
            db.dav_sync_state(&namespace).unwrap()
        })
        .unwrap()
    };
    let round = |endpoint: &Endpoint, state: (i64, i64, String, String)| {
        let activity = Round::begin(Transport::Dav);
        let result = endpoint
            .sync_once(
                credentials,
                &keys,
                SyncChunkSize::Mb20,
                Transfer::Both,
                state,
                &activity,
                (None, &mut Vec::new(), None),
            )
            .unwrap();
        assert!(!result.needs_retry(), "{:?} {:?}", result.pushed, result.pulled);
        activity.complete();
    };
    if role.as_deref() == Some("join") {
        let endpoint = Endpoint::loopback_fixture(std::env::var(TARGET).unwrap().parse().unwrap());
        let state = registering(
            &endpoint,
            "INSERT INTO item(uid,kind,text,ts,updated_at)
                    VALUES('unique-join',0,'local',1,1);",
        );
        assert_eq!(
            endpoint.enable_compact_field(credentials, &keys, &state.2, &path),
            Ok(FieldOutcome::Active)
        );
        round(&endpoint, state.clone());
        let receipt = crate::sync_activity::dav_pull_rows(state.0);
        let received = receipt.rows.iter().find(|row| row.uid == "receipt-test").unwrap();
        assert!(received.changes.iter().any(|change| change.field == "item.core"
            && change.action == "add" && change.device.as_deref().is_some_and(|id| id != state.2)));
        let pending_key = format!("sync_v2_field_missing:{}:*", endpoint.namespace(&keys, credentials.0));
        let pending_count = || db::with(|db| {
            db.connection().query_row("SELECT count(*) FROM meta WHERE key GLOB ?1", [&pending_key], |row| row.get::<_, i64>(0)).unwrap()
        }).unwrap();
        assert_eq!(pending_count(), 1);
        db::with(|db| {
            let imported: String = db
                .connection()
                .query_row("SELECT text FROM item WHERE uid='first-seed'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(imported, "baseline");
            let id = db.connection().query_row("SELECT id FROM item WHERE uid='first-seed'", [], |row| row.get::<_, i64>(0)).unwrap();
            assert_eq!(db.code_language(id as u64).unwrap().as_deref(), Some("rust"));
            let kind: i64 = db
                .connection()
                .query_row("SELECT kind FROM item WHERE uid='seed-photo'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(kind, 3);
        })
        .unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1, 1).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let bytes = png.into_inner();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let object = crate::sync_object::ImageObject::new(&hash, bytes.len() as u64, "image/png").unwrap();
        let photo = path.join(object.relative_path());
        assert!(!photo.exists());
        let upload = Round::begin(Transport::Dav);
        endpoint.push_object(
            credentials, &keys, &path, state.0, &object.sha, object.bytes,
            SyncChunkSize::Kib(1024), &upload, false,
            |store| store.stage(bytes.as_slice(), object.bytes, &object.sha).map(|_| ()),
        ).unwrap();
        upload.complete();
        round(&endpoint, state.clone());
        assert_eq!(std::fs::read(&photo).unwrap(), bytes);
        assert_eq!(pending_count(), 0);
        assert_eq!(
            endpoint.exit_compact_field(credentials, &keys, &state.2),
            Ok(FieldOutcome::Detached)
        );
        let activity = Round::begin(Transport::Dav);
        assert!(matches!(
            endpoint.sync_once(
                credentials,
                &keys,
                SyncChunkSize::Mb20,
                Transfer::Push,
                state,
                &activity,
                (None, &mut Vec::new(), None)
            ),
            Err(LogError::Paused)
        ));
        activity.complete();
        return;
    }
    let dav = DavFixture::start(Objects::new());
    let state = registering(
        &dav.endpoint,
        "INSERT INTO item(uid,kind,text,ts,updated_at)
            VALUES('first-seed',0,'baseline',1,1),('second-seed',0,'second',1,1),('third-seed',0,'third',1,1);",
    );
    use clip_store::db::code_marks::CodeChoice;
    db::with(|db| db.set_code_choice(1, "baseline", CodeChoice::Code(Some("rust".into()))).unwrap()).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    let sha: [u8; 32] = Sha256::digest(&bytes).into();
    let hash = sha.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let object =
        crate::sync_object::ImageObject::new(&hash, bytes.len() as u64, "image/png").unwrap();
    let photo = path.join(object.relative_path());
    std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
    std::fs::write(&photo, &bytes).unwrap();
    db::with(|db| {
        let conn = db.connection();
        conn.execute(
            "INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
             VALUES('shared-photo',?1,1,?2,'image/png',?3,1,1)",
            rusqlite::params![hash, object.relative_path(), bytes.len() as i64],
        ).unwrap();
        conn.execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('seed-photo',3,'picture.png',2,2);
             INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES('seed-photo','shared-photo',2);"
        ).unwrap();
    }).unwrap();
    let object_requests = || {
        dav.requests.lock().unwrap().iter()
            .filter(|(_, path)| path.starts_with("/dav/objects")).count()
    };
    let before_seed = object_requests();
    assert_eq!(
        dav.endpoint
            .enable_compact_field(credentials, &keys, &state.2, &path),
        Ok(FieldOutcome::Active)
    );
    assert_eq!(object_requests(), before_seed);
    assert_eq!(before_seed, 0);
    round(&dav.endpoint, state.clone());
    assert!(dav.records.lock().unwrap().keys().any(|path| path.starts_with("/dav/objects/")));
    // 模拟升级前只有事件水位。回读初始包和本机增量，不探测媒体。
    let namespace=dav.endpoint.namespace(&keys,credentials.0);
    db::with(|db|{
        db.connection().execute("INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('receipt-test',0,'additional',2,2)",[]).unwrap();
    }).unwrap();
    round(&dav.endpoint,state.clone());
    let before_repair=object_requests();
    let expected=db::with(|db|{
        let conn=db.connection();
        let n=conn.query_row("SELECT count(*) FROM sync_dav_confirmed",[],|r|r.get::<_,i64>(0)).unwrap();
        assert!(n>1);
        conn.execute("DELETE FROM sync_dav_confirmed",[]).unwrap();
        conn.execute("INSERT OR REPLACE INTO meta VALUES('sync_v2_receipts:'||?1,'base',0)",[&namespace]).unwrap();
        assert_eq!(conn.execute("INSERT OR REPLACE INTO meta SELECT 'sync_v2_replay:'||lane,json_array(0,cursor),0 FROM sync_field_cursor WHERE lane LIKE 'dav:field:wire:%' AND cursor>0",[]).unwrap(),1);
        n
    }).unwrap();
    round(&dav.endpoint,state.clone());
    assert_eq!(object_requests(),before_repair);
    assert_eq!(db::with(|db| db.connection().query_row("SELECT count(*) FROM sync_dav_confirmed",[],|r|r.get::<_,i64>(0)).unwrap()).unwrap(),expected);
    let address = dav.endpoint.0.socket_addrs(|| None).unwrap()[0].to_string();
    // 模拟首发成功后共享原图丢失，初始包和设备水位仍然可读。
    dav.records.lock().unwrap().retain(|name, _| !name.starts_with("/dav/objects/"));
    let before_join = dav.requests.lock().unwrap().len();
    run("join", Some(address));
    {
        let requests = dav.requests.lock().unwrap();
        let during_join = &requests[before_join..];
        let head = during_join.iter().position(|(method, path)| {
            method == "PUT" && path.starts_with("/dav/field/heads/")
        }).unwrap();
        assert!(during_join[..head].iter().all(|(_, path)| !path.starts_with("/dav/objects")));
    }
    assert!(db::with(|db| db::sync_v2::log::active(db.connection()).unwrap()).unwrap());
    db::with(|db| {
        for (id, body) in [(1, "baseline"), (2, "second"), (3, "third")] {
            db.set_code_choice(id, body, CodeChoice::Code(Some("python".into()))).unwrap();
        }
        db.connection().execute(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('unrelated',0,'pending',4,4)", [],
        ).unwrap();
        assert!(db::sync_v2::log::code_only_selection(db.connection(), &[1, 2, 3]).unwrap());
    }).unwrap();
    let lane = db::sync_v2::log::dav_push_lane(&namespace, &state.2);
    let cursor = db::with(|db| db::sync_v2::log::cursor(db.connection(), &lane).unwrap()).unwrap();
    let send_marks = |ids: &[u64]| {
        let activity = Round::begin(Transport::Dav);
        let result = dav.endpoint.sync_once(
            credentials, &keys, SyncChunkSize::Mb20, Transfer::Push, state.clone(),
            &activity, (Some(cursor), &mut Vec::new(), Some((ids, true))),
        ).unwrap();
        assert!(result.pushed.unwrap());
        assert!(!db::with(|db| db::sync_v2::log::pending_selection(db.connection(), ids).unwrap()).unwrap().iter().any(|id| ids.contains(id)));
        activity.complete();
    };
    send_marks(&[1]);
    assert_eq!(db::with(|db| db::sync_v2::log::pending_selection(db.connection(), &[1,2,3]).unwrap()).unwrap(), [2,3]);
    send_marks(&[2,3]);
    db::with(|db| {
        assert_eq!(db::sync_v2::log::cursor(db.connection(), &lane).unwrap(), cursor);
        let remaining = db::sync_v2::log::pending_dav_cards(db.connection(), &namespace, &state.2, 10).unwrap();
        assert_eq!(remaining, (1, vec!["unrelated".into()]));
    }).unwrap();

    // 模拟一个有历史水位、升级后只执行拉取的设备。
    let mut io = FieldDav::new(&dav.endpoint, credentials, &keys);
    let seed = io.seed().unwrap().unwrap();
    let peer = "pull-only";
    io.register_head(&seed, peer).unwrap();
    db::with(|db| db.set_code_choice(1, "baseline", CodeChoice::Text).unwrap()).unwrap();
    let transfer_once = |operation, state| {
        let activity = Round::begin(Transport::Dav);
        let round = dav.endpoint.sync_once(
            credentials, &keys, SyncChunkSize::Mb20, operation, state,
            &activity, (None, &mut Vec::new(), None),
        ).unwrap();
        activity.complete();
        round
    };
    let pending = || db::with(|db| {
        db::sync_v2::log::pending_dav_cards(db.connection(), &namespace, &state.2, 10).unwrap()
    }).unwrap();
    assert!(matches!(
        transfer_once(Transfer::Push, state.clone()).pushed,
        Err(LogError::CodeMarksWaiting),
    ));
    assert_eq!(pending(), (1, vec!["first-seed".into()]));
    let mut receiver = state.clone();
    receiver.2 = peer.into();
    receiver.3 = "pull".into();
    let before = dav.requests.lock().unwrap().len();
    transfer_once(Transfer::Pull, receiver);
    assert!(io.code_marks_supported(&seed, peer).unwrap());
    assert_eq!(io.head(&seed, peer).unwrap(), Some(0));
    assert!(dav.requests.lock().unwrap()[before..].iter().filter(|(method, _)| method == "PUT")
        .all(|(_, path)| path == "/dav/field/heads/pull-only.code.enc"));
    assert!(transfer_once(Transfer::Push, state.clone()).pushed.unwrap());
    assert_eq!(pending(), (0, Vec::new()));
    assert!(
        dav.finish()
            .iter()
            .all(|(path, _)| path.starts_with("/dav/field/") || path.starts_with("/dav/objects/"))
    );
}

#[test]
fn cleanup_counts_only_field_and_v2_subtrees_and_uses_dedicated_delete() {
    let kept = ["/dav/keyfile.json", "/dav/heads/old.head", "/dav/logs/old/1",
        "/dav/objects/1", "/dav/files/1", "/dav/code-meta-v1/1", "/dav/v2-extra/keep",
        "/dav/field-extra/keep"];
    let deleted = ["/dav/v2/migration/probe.enc", "/dav/v2-compat/claim.enc", "/dav/field/seed.enc"];
    let dav = DavFixture::start(kept.iter().chain(&deleted)
        .map(|path| (path.to_string(), vec![1])).collect());
    let directory_xml = |paths: &[(&str, bool)]| {
        let mut xml = String::from("<D:multistatus xmlns:D=\"DAV:\">");
        for (path, directory) in paths {
            let kind = if *directory { "<D:collection/>" } else { "" };
            xml.push_str(&format!("<D:response><D:href>{path}</D:href><D:propstat><D:prop><D:resourcetype>{kind}</D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"));
        }
        xml.push_str("</D:multistatus>");
        Some(xml.into_bytes())
    };
    dav.reads.lock().unwrap().extend([
        ("/dav/v2/".into(), directory_xml(&[("/dav/v2/", true), ("/dav/v2/migration/", true)])),
        ("/dav/v2/migration/".into(), directory_xml(&[(deleted[0], false)])),
        ("/dav/v2-compat/".into(), directory_xml(&[(deleted[1], false)])),
        ("/dav/field/".into(), directory_xml(&[(deleted[2], false)])),
    ]);
    let credentials = ("fixture", "synthetic");
    let standard = dav.endpoint.count_cleanup_root(credentials, "v2").unwrap();
    let compat = dav.endpoint.count_cleanup_root(credentials, "v2-compat").unwrap();
    let field = dav.endpoint.count_cleanup_root(credentials, "field").unwrap();
    assert_eq!((standard.files, standard.directories), (1, 2));
    assert_eq!((compat.files, compat.directories), (1, 1));
    assert_eq!((field.files, field.directories), (1, 1));
    assert_eq!(dav.records.lock().unwrap().len(), kept.len() + deleted.len());
    assert!(dav.endpoint.delete_cleanup_root(credentials, "heads").is_err());
    assert!(dav.endpoint.delete_cleanup_root(credentials, "field-extra").is_err());
    assert!(dav.endpoint.request_bounded(Method::Delete, &["v2"], credentials, &[], 1024).is_err());
    assert!(dav.endpoint.request_bounded(Method::Delete, &["field"], credentials, &[], 1024).is_err());
    for root in ["field", "v2", "v2-compat"] {
        dav.endpoint.delete_cleanup_root(credentials, root).unwrap();
        assert_eq!(dav.endpoint.count_cleanup_root(credentials, root).unwrap().files, 0);
    }
    assert_eq!(dav.records.lock().unwrap().keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(),
        kept.into_iter().collect());
    let deletes = dav.requests.lock().unwrap().iter().filter(|(method, _)| method == "DELETE")
        .map(|(_, path)| path.clone()).collect::<Vec<_>>();
    assert_eq!(deletes, ["/dav/field/", "/dav/v2/", "/dav/v2-compat/"]);
    dav.finish();
}

#[test]
fn cleanup_reports_a_denied_directory_delete() {
    let path = "/dav/v2-compat/claim.enc";
    let dav = DavFixture::start(Objects::from([(path.into(), vec![1])]));
    dav.reads.lock().unwrap().insert("/dav/v2-compat/".into(), Some(listing([path])));
    *dav.deny_delete.lock().unwrap() = Some("/dav/v2-compat/".into());
    let credentials = ("fixture", "synthetic");
    assert!(matches!(dav.endpoint.delete_cleanup_root(credentials, "v2-compat"),
        Err(crate::sync_dav::Error::Http(403))));
    assert!(dav.records.lock().unwrap().contains_key(path));
    assert_eq!(dav.endpoint.count_cleanup_root(credentials, "v2-compat").unwrap().files, 1);
    dav.finish();
}

#[test]
fn legacy_v1_object_chunks_are_reused_without_reupload() {
    use crate::{
        db::sync::SyncDbExt as _,
        sync_activity::{Round, Transport},
    };
    use clip_store::{db, settings::SyncChunkSize};
    use sha2::{Digest, Sha256};

    const ROLE: &str = "CLIPLINE_LEGACY_OBJECT_TEST";
    const TEST: &str = "sync_dav::field::tests::legacy_v1_object_chunks_are_reused_without_reupload";
    if std::env::var_os(ROLE).is_none() {
        let sandbox = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(ROLE, "1")
            .env("CLIPLINE_DATA_DIR", sandbox.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }

    let root = clip_store::paths::data_dir();
    let state = db::with(|db| {
        db.select_dav_root("legacy-root", || Ok(())).unwrap();
        db.dav_sync_state("legacy-root").unwrap()
    })
    .unwrap();
    let bytes = b"legacy-v1-image-bytes";
    let sha: [u8; 32] = Sha256::digest(bytes).into();
    let hash = sha.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let object = crate::sync_object::ImageObject::new(&hash, bytes.len() as u64, "image/png").unwrap();
    let path = root.join(object.relative_path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();

    let dav = DavFixture::start(Objects::new());
    let keys = Keys::expand(&[91; 32]).unwrap();
    let credentials = ("fixture", "synthetic");
    let activity = Round::begin(Transport::Dav);
    let push = |size| {
        dav.endpoint
            .push_object(
                credentials,
                &keys,
                &root,
                state.0,
                &sha,
                bytes.len() as u64,
                size,
                &activity,
                true,
                |store| store.stage(bytes.as_slice(), bytes.len() as u64, &sha).map(|_| ()),
            )
            .unwrap();
    };
    let object_puts = || {
        dav.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, path)| method == "PUT" && path.starts_with("/dav/objects/"))
            .count()
    };

    // v1 旧对象使用十进制 MB 档，云端没有布局文件。
    push(SyncChunkSize::Mb8);
    let writes_after_v1 = object_puts();
    assert!(writes_after_v1 > 0);
    assert!(dav.records.lock().unwrap().keys().any(|path| path.ends_with("-8-0.bin")));
    assert!(!dav.records.lock().unwrap().keys().any(|path| path.ends_with(".layout.enc")));

    // 字段级初始包使用当前 KiB 档，仍应复用本机记录里的旧档位。
    push(SyncChunkSize::Kib(1024));
    assert_eq!(object_puts(), writes_after_v1);

    // 换到没有本地分块记录的设备时，目录中的旧分块也应被识别并复用。
    db::with(|db| {
        db.connection()
            .execute_batch("DELETE FROM sync_chunk; DELETE FROM sync_object;")
            .unwrap()
    })
    .unwrap();
    push(SyncChunkSize::Kib(1024));
    assert_eq!(object_puts(), writes_after_v1);
    assert!(dav.records.lock().unwrap().keys().any(|path| path.ends_with("-8-0.bin")));
    assert!(!dav.records.lock().unwrap().keys().any(|path| path.contains("-k1024-")));
    activity.complete();
    dav.finish();
}

#[test]
fn dav_code_mark_waits_for_root_capability_then_reaches_a_second_database() {
    use crate::sync_v2::{outgoing::outgoing, receive};
    use clip_store::{db::code_marks::CodeChoice, settings::SyncChunkSize};
    let directory = tempfile::tempdir().unwrap();
    let mut source = crate::open_sync_test_db(&directory.path().join("source.db")).unwrap();
    let target = crate::open_sync_test_db(&directory.path().join("target.db")).unwrap();
    for conn in [source.connection(), target.connection()] {
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'test','active','seed',zeroblob(32));",
        ).unwrap();
    }
    source.connection().execute_batch(
        "INSERT INTO item(id,uid,kind,text,ts,updated_at) VALUES(1,'card',0,'sample',1,1);",
    ).unwrap();
    source.set_code_choice(1, "sample", CodeChoice::Code(Some("rust".into()))).unwrap();
    let keys = Keys::expand(&[31; 32]).unwrap();
    let fixture = DavFixture::start(Objects::new());
    let mut io = FieldDav::new(&fixture.endpoint, ("fixture", "synthetic"), &keys);
    let seed = io.elect("writer").unwrap().unwrap();
    io.register_head(&seed, "writer").unwrap();
    io.register_head(&seed, "reader").unwrap();
    io.advertise_code_marks(&seed, "writer").unwrap();
    let batch = |after, through| outgoing(
        source.connection(), after, clip_store::db::device_scope::Groups::ALL,
        SyncChunkSize::Mb20, Some(through), true, true,
    ).unwrap().unwrap();
    io.publish_log(&seed, "writer", &batch(0, 1), |_| Ok(())).unwrap();
    let mark = batch(1, 2);
    assert_eq!(mark.changes()[0].fields.len(), 1);
    assert!(mark.changes()[0].fields.contains_key(&crate::sync_v2::Field::CodeMark));
    assert!(io.publish_log(&seed, "writer", &mark, |_| Ok(())).is_err());
    assert_eq!(io.head(&seed, "writer").unwrap(), Some(1));
    io.advertise_code_marks(&seed, "reader").unwrap();
    io.publish_log(&seed, "writer", &mark, |_| Ok(())).unwrap();
    let guarded = io.seed().unwrap().unwrap();
    assert_eq!(seed.version, 1);
    assert_eq!(guarded.version, 2);
    assert!(guarded.same_epoch(&seed));
    // 旧端 elect 首先打开 seed，并要求版本恰为 1。
    let count = fixture.requests.lock().unwrap().len();
    let rejected = io.read_record::<Seed>(&["field", "seed.enc"], "clipline/field/seed", HEAD_LIMIT)
        .unwrap().is_some_and(|seed| seed.version != 1);
    assert!(rejected);
    assert!(fixture.requests.lock().unwrap()[count..].iter().all(|(_, path)| path == "/dav/field/seed.enc"));
    assert_eq!(io.elect("new-reader").unwrap(), Some(guarded));
    #[derive(serde::Deserialize)]
    enum LegacyField {
        #[serde(rename = "item.core")]
        Core,
    }
    assert!(serde_json::from_value::<Vec<LegacyField>>(
        serde_json::to_value(&mark.changes()[0].head.fields_present).unwrap()
    ).is_err());
    for after in [0, 1] {
        let batch = io.read_log(&seed, "writer", after, 2).unwrap();
        let (plans, images) = receive::prepare_business(
            target.connection(), "dav", &batch, clip_store::db::device_scope::Groups::ALL,
        ).unwrap();
        receive::commit_business(target.connection(), directory.path(), "dav", &batch, plans, &images).unwrap();
    }
    assert_eq!(target.code_language(1).unwrap().as_deref(), Some("rust"));
    assert_eq!(target.text_of(1).as_deref(), Some("sample"));
    assert!(fixture.requests.lock().unwrap().iter().all(|(_, path)| !path.contains("code-meta-v1")));
    fixture.finish();
}
