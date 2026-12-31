use super::*;

#[test]
fn disabled_settings_do_not_publish_or_apply_and_restart_from_new_edits() {
    use clip_store::settings::Settings;
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let b_path = dir.path().join("b.db");
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let a_target = add_peer(&a, &b_id);
    let b_target = add_peer(&b, &a_id);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let defaults = Settings::default();
    let mut off = defaults.clone();
    off.sync.sync_allowed_settings = false;
    let mut private = off.clone();
    private.theme = "graphite".into();
    b.mark_settings_scope_boundary().unwrap();
    b.journal_settings(&off, &private, false).unwrap();

    let mut remote = defaults.clone();
    remote.theme = "linen".into();
    a.journal_settings(&defaults, &remote, false).unwrap();
    a.connection()
        .execute(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card',0,'first',1,1)",
            [],
        )
        .unwrap();
    let first = receive(&a, &a_id, 0);
    b.apply_sync_batch(b_target, &a_id, &first).unwrap();
    b.overlay_sync_settings(&mut private).unwrap();
    assert_eq!(private.theme, "graphite");
    assert_eq!(text(&b), "first");
    assert_eq!(b.sync_pull_cursor(b_target, &a_id).unwrap(), first.cursor());
    assert!(
        Batch::read(&b, 0, SyncChunkSize::Mb20)
            .unwrap()
            .unwrap()
            .changes()
            .iter()
            .all(|c| c.origin_device == a_id)
    );

    b.mark_settings_scope_boundary().unwrap();
    private.sync.sync_allowed_settings = true;
    b.journal_settings(&defaults, &private, true).unwrap();
    drop(b);
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    b.overlay_sync_settings(&mut private).unwrap();
    assert_eq!(private.theme, "graphite");
    let mut edit = private.clone();
    edit.theme = "silver".into();
    b.journal_settings(&private, &edit, false).unwrap();
    let resumed = receive(&b, &b_id, 0);
    a.apply_sync_batch(a_target, &b_id, &resumed).unwrap();
    a.overlay_sync_settings(&mut remote).unwrap();
    assert_eq!(remote.theme, "silver");
    assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
}

#[test]
fn webdav_pull_watermarks_are_scoped_to_the_root_and_sender() {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let a_id = sender(&a);
    a.start_sync_journal().unwrap();
    a.connection()
        .execute(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'first', 1, 1)",
            [],
        )
        .unwrap();
    b.start_sync_journal().unwrap();
    let root_a = add_peer(&b, "root-a");
    add_peer(&b, "root-b");
    let stream_a = b.dav_pull_target("root-a", &a_id).unwrap();
    let stream_b = b.dav_pull_target("root-b", &a_id).unwrap();
    assert_ne!(stream_a, stream_b);
    assert_eq!(b.dav_pull_target("root-a", &a_id).unwrap(), stream_a);
    let batch = receive(&a, &a_id, 0);
    assert_eq!(
        b.apply_sync_batch(stream_a, &a_id, &batch).unwrap().changed,
        1
    );
    assert_eq!(b.sync_pull_cursor(stream_a, &a_id).unwrap(), batch.cursor());
    assert_eq!(b.sync_pull_cursor(stream_b, &a_id).unwrap(), 0);
    assert_eq!(
        b.apply_sync_batch(stream_b, &a_id, &batch).unwrap(),
        Applied::default()
    );
    b.connection()
        .execute("UPDATE sync_device SET enabled = 0 WHERE id = ?1", [root_a])
        .unwrap();
    assert!(b.dav_pull_target("root-a", &a_id).is_err());
    assert!(matches!(
        b.sync_pull_cursor(stream_a, &a_id),
        Err(Error::Stale)
    ));
    assert_eq!(b.sync_pull_cursor(stream_b, &a_id).unwrap(), batch.cursor());
}

#[test]
fn card_names_and_sources_follow_scope_and_survive_pull() {
    use clip_store::db::asset::AssetKind;
    use clip_store::db::asset::NewAsset;
    use clip_store::settings::SyncSettings;
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a/a.db")).unwrap();
    let mut b = crate::open_sync_test_db(&dir.path().join("b/b.db")).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    let pixels = image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([5, 7, 9, x as u8 * 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let icon = Db::store_asset_at(
        a.connection(),
        a.root(),
        NewAsset {
            kind: AssetKind::Icon,
            bucket: "data/icons",
            bytes: png.get_ref(),
            width: 0,
            height: 0,
            ext: "png",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "",
        },
    )
    .unwrap();
    let source = a.source_app_upsert("Editor", &icon.uid).unwrap();
    let add = |db: &Db, kind: i64, uid: &str, text: &str| {
        db.connection()
            .execute(
                "INSERT INTO item(uid, kind, text, ts, updated_at, source_app_id)
            VALUES(?1, ?2, ?3, 1, 1, ?4)",
                params![uid, kind, text, source],
            )
            .unwrap();
    };
    let mut scope = SyncSettings {
        publish_source_icons: true,
        ..SyncSettings::default()
    };
    a.set_source_scope(&scope).unwrap();
    add(&a, 0, "private", "private text");
    a.start_sync_journal().unwrap();
    scope.publish_source = true;
    scope.publish_source_icons = false;
    a.set_source_scope(&scope).unwrap();
    add(&a, 1, "link", "https://example.test");
    scope.publish_source_icons = true;
    a.set_source_scope(&scope).unwrap();
    add(&a, 2, "color", "#112233");
    add(&a, 3, "picture", r"C:\Users\Local\原图.png");
    let batch = receive(&a, &a_id, 0);
    let payloads: BTreeMap<_, serde_json::Value> = batch
        .changes()
        .iter()
        .map(|ch| (ch.uid.as_str(), serde_json::from_str(&ch.payload).unwrap()))
        .collect();
    assert!(payloads["private"].get("source").is_none());
    assert_eq!(payloads["link"]["source"]["name"], "Editor");
    assert!(payloads["link"]["source"]["icon"].is_null());
    assert!(payloads["color"]["source"]["icon"].is_string());
    assert_eq!(payloads["picture"]["text"], "原图.png");
    b.start_sync_journal().unwrap();
    b.apply_sync_batch(target, &a_id, &batch).unwrap();
    let cards = b.load_items_in(b.root());
    assert!(
        cards
            .iter()
            .find(|card| card.uid == "private")
            .unwrap()
            .source
            .is_none()
    );
    for uid in ["link", "color", "picture"] {
        let card = cards.iter().find(|card| card.uid == uid).unwrap();
        assert_eq!(card.source.as_deref(), Some("Editor"));
        let path = card.source_icon.as_ref().unwrap();
        assert!(path.starts_with(b.root().join("data/icons")));
        assert_eq!(image::open(path).unwrap().to_rgba8(), pixels);
        if uid == "picture" {
            assert_eq!(card.text, "原图.png");
        }
    }
    let refs: i64 = b
        .connection()
        .query_row("SELECT ref_count FROM asset WHERE kind = 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(refs, 1);
}

#[test]
fn legacy_file_changes_are_skipped_without_rewriting_either_cursor() {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, text, ts, updated_at)
          VALUES('files', 4, 'C:/private', 1, 1), ('old-card', 0, 'old', 1, 1);
        UPDATE sync_change SET uid = 'files', payload = json_set(payload, '$.kind', 4, '$.text', '')
          WHERE uid = 'old-card';
        INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'public', 2, 2);",
        )
        .unwrap();
    let legacy = receive(&a, &a_id, 0);
    let outgoing = Batch::read_outgoing(&a, 0, SyncChunkSize::Mb8)
        .unwrap()
        .unwrap();
    assert_eq!(outgoing.changes().len(), 1);
    assert_eq!(outgoing.cursor(), legacy.cursor());
    assert!(a.matches_sync_history(legacy.changes()).unwrap());
    let keys = Keys::expand(&[81; 32]).unwrap();
    let size = SyncChunkSize::Mb8;
    let legacy_wire = legacy.seal(&keys, &a_id, size).unwrap();
    let outgoing_wire = outgoing.seal(&keys, &a_id, size).unwrap();
    let confirmed = crate::sync_dav::publish_log_checked(
        &keys,
        &a_id,
        &outgoing,
        &outgoing_wire,
        |previous| {
            a.matches_sync_history(previous.changes())
                .map_err(crate::sync_dav::LogError::Database)
        },
        |method, _| match method {
            crate::sync_dav::Method::CreateFile => Err(crate::sync_dav::Error::Http(412)),
            crate::sync_dav::Method::Get => Ok(legacy_wire.clone()),
            _ => unreachable!(),
        },
    )
    .unwrap();
    assert_eq!(confirmed, legacy.cursor());
    assert_eq!(
        b.apply_sync_batch(target, &a_id, &legacy).unwrap().changed,
        1
    );
    assert_eq!(text(&b), "public");
    let next_seq = legacy.cursor() + 1;
    a.connection().execute("INSERT INTO sync_change(change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
        VALUES(?1, ?2, ?3, 'note', 'files', 'put', 1, 3, json_object('body', 'private'))",
        params![format!("{a_id}:{next_seq}"), a_id, next_seq]).unwrap();
    let later = receive(&a, &a_id, legacy.cursor());
    assert!(
        Batch::read_outgoing(&a, legacy.cursor(), SyncChunkSize::Mb8)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        b.apply_sync_batch(target, &a_id, &later).unwrap(),
        Applied::default()
    );
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), later.cursor());
}

#[test]
fn separate_code_metadata_does_not_block_legacy_body_cursor() {
    use crate::sync_crypto::Kind;
    let mut source = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut receiver = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let stream = sender(&source);
    let target = add_peer(&receiver, &stream);
    let keys = Keys::expand(&[41; 32]).unwrap();
    let size = SyncChunkSize::Mb20;
    source.start_sync_journal().unwrap();
    receiver.start_sync_journal().unwrap();
    source
        .connection()
        .execute(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('card',0,?1,1,1)",
            ["\t中文🧪\r\n"],
        )
        .unwrap();
    let original = receive(&source, &stream, 0);
    receiver
        .apply_sync_batch(target, &stream, &original)
        .unwrap();
    let context = format!("clipline/code-meta/v1/{stream}/0");
    let metadata = br#"{"v":1,"card":"card","clock":1,"mark":{"code":"rust"}}"#;
    let wire = keys
        .seal(Kind::Manifest, context.as_bytes(), metadata, 4096)
        .unwrap();
    assert_eq!(
        keys.open(Kind::Manifest, context.as_bytes(), &wire, 4096)
            .unwrap(),
        metadata
    );
    assert!(Batch::open(&keys, &stream, 0, size, &wire).is_err());
    assert!(
        keys.open(
            Kind::Manifest,
            b"clipline/code-meta/v1/other/0",
            &wire,
            4096
        )
        .is_err()
    );
    let original_wire = original.seal(&keys, &stream, size).unwrap();
    assert!(
        keys.open(Kind::Manifest, context.as_bytes(), &original_wire, 4096)
            .is_err()
    );
    let edited = "\t下一条🧪\r\n";
    source
        .connection()
        .execute(
            "UPDATE item SET text=?1, rev=rev+1, updated_at=2 WHERE uid='card'",
            [edited],
        )
        .unwrap();
    let next = receive(&source, &stream, original.cursor());
    assert_eq!(next.changes().len(), 1);
    receiver.apply_sync_batch(target, &stream, &next).unwrap();
    assert_eq!(
        receiver.sync_pull_cursor(target, &stream).unwrap(),
        next.cursor()
    );
    assert_eq!(text(&receiver), edited);
}

#[test]
fn failed_batch_rolls_back_writes_and_cursor_and_keeps_journaling() {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'first', 1, 1);
        INSERT INTO item(uid, kind, ts, updated_at) VALUES('unsupported', 0, 1, 1);
        UPDATE sync_change SET entity = 'unknown' WHERE uid = 'unsupported';",
        )
        .unwrap();
    let batch = receive(&a, &a_id, 0);
    assert!(matches!(
        b.apply_sync_batch(target, &a_id, &batch),
        Err(Error::Unsupported)
    ));
    assert_eq!(b.count_items(), 0);
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), 0);
    let size = SyncChunkSize::Mb20;
    assert!(matches!(
        upgrade::accept(&b, target, &a_id, &batch),
        Err(Error::Unsupported)
    ));
    assert_eq!(b.count_items(), 0);
    assert!(records::pending_archive(b.connection()).unwrap().is_none());
    assert_eq!(
        upgrade::pull_cursor(b.connection(), target, &a_id).unwrap(),
        0
    );
    let prefix = Batch::read(&a, 0, size)
        .unwrap()
        .unwrap()
        .supported_prefix()
        .unwrap();
    assert_eq!(prefix.changes().len(), 1);
    let blocked = Batch::read(&a, prefix.cursor(), size).unwrap().unwrap();
    assert!(matches!(
        blocked.supported_prefix(),
        Err(Error::Unsupported)
    ));
    assert!(b.next_sync_change(0, 4096).unwrap().is_none());
    b.connection()
        .execute(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'local', 1, 1)",
            [],
        )
        .unwrap();
    assert!(b.next_sync_change(0, 4096).unwrap().is_some());
}

#[test]
fn upgrade_import_is_atomic_and_scoped_to_one_root() {
    let mut source = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let dest = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let peer = sender(&source);
    source.start_sync_journal().unwrap();
    source
        .connection()
        .execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('card',0,'first',1,1);",
        )
        .unwrap();
    for root in ["a", "b"] {
        add_peer(&dest, root);
    }
    let a = dest.dav_pull_target("a", &peer).unwrap();
    let b = dest.dav_pull_target("b", &peer).unwrap();
    let batch = receive(&source, &peer, 0);
    upgrade::accept(&dest, a, &peer, &batch).unwrap();
    assert_eq!(text(&dest), "first");
    assert_eq!(dest.sync_pull_cursor(a, &peer).unwrap(), batch.cursor());
    assert_eq!(dest.sync_pull_cursor(b, &peer).unwrap(), 0);
    assert!(upgrade::accept(&dest, a, &peer, &batch).is_err());
    upgrade::accept(&dest, b, &peer, &batch).unwrap();
    source
        .connection()
        .execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('extra',0,'extra',2,2);
         UPDATE item SET text='changed',rev=rev+1 WHERE uid='card';",
        )
        .unwrap();
    let next = receive(&source, &peer, batch.cursor());
    upgrade::accept(&dest, a, &peer, &next).unwrap();
    assert_eq!(dest.sync_pull_cursor(a, &peer).unwrap(), next.cursor());
    assert_eq!(
        dest.connection()
            .query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );

    let (edit, _, _, _) = records::pending_archive(dest.connection())
        .unwrap()
        .unwrap();
    assert!(upgrade::adopt(&dest, "a", &edit).is_err());
    dest.connection()
        .execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
        VALUES(1,'trial','active','seed',zeroblob(32));
        INSERT INTO meta VALUES('sync_dav_field_level:a','field',0);",
        )
        .unwrap();
    upgrade::adopt(&dest, "a", &edit).unwrap();
    assert_eq!(
        dest.connection()
            .query_row("SELECT text FROM item WHERE uid='card'", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "changed"
    );
    let dest = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    for root in ["a", "b"] {
        add_peer(&dest, root);
    }
    let a = dest.dav_pull_target("a", &peer).unwrap();
    let b = dest.dav_pull_target("b", &peer).unwrap();
    for id in [a, b] {
        upgrade::accept(&dest, id, &peer, &batch).unwrap();
    }
    let conn = dest.connection();
    conn.execute_batch(
        "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
        VALUES(1,'trial','active','seed',zeroblob(32));",
    )
    .unwrap();
    for target in [b, a] {
        upgrade::accept(&dest, target, &peer, &next).unwrap();
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM sync_field_change WHERE uid='extra'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_review_pending:*'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT text FROM item WHERE uid='card'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "first"
        );
    }
    let clean = clip_store::db::Db::open_at(std::path::Path::new(":memory:")).unwrap();
    add_peer(&clean, "c");
    clean
        .connection()
        .execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
        VALUES(1,'trial','active','seed',zeroblob(32));",
        )
        .unwrap();
    let c = clean.dav_pull_target("c", &peer).unwrap();
    upgrade::accept(&clean, c, &peer, &batch).unwrap();
    upgrade::accept(&clean, c, &peer, &next).unwrap();
    assert_eq!(
        upgrade::pull_cursor(clean.connection(), c, &peer).unwrap(),
        next.cursor()
    );
    source
        .connection()
        .execute_batch("UPDATE item SET deleted_at=9,rev=rev+1 WHERE uid='extra'")
        .unwrap();
    let deletion = receive(&source, &peer, next.cursor());
    upgrade::accept(&clean, c, &peer, &deletion).unwrap();
    assert_eq!(
        clean
            .connection()
            .query_row(
                "SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_review_pending:*'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
    assert!(
        clean
            .connection()
            .query_row(
                "SELECT deleted_at IS NULL FROM item WHERE uid='extra'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
    );
    let (key, _, _, _) = records::pending_archive(conn).unwrap().unwrap();
    assert!(records::preserve_archive(conn, &key).unwrap());
    assert!(!records::preserve_archive(conn, &key).unwrap());
    assert!(records::pending_archive(conn).unwrap().is_none());
}

#[test]
fn first_picture_upgrade_resumes_and_retires_after_review() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("first.db");
    let mut src = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let peer = sender(&src);
    src.connection()
        .execute_batch(
            "INSERT INTO asset(uid,sha256,kind,rel_path,bytes,ref_count,created_at,updated_at)
        VALUES('original',printf('%064d',1),1,'local-only',5,1,1,1);
        INSERT INTO item(uid,kind,ts,updated_at) VALUES('picture',3,1,1);
        INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES('picture','original',1);",
        )
        .unwrap();
    src.start_sync_journal().unwrap();
    let batch = receive(&src, &peer, 0);
    let db = crate::open_sync_test_db(&path).unwrap();
    add_peer(&db, "r");
    let target = db.dav_pull_target("r", &peer).unwrap();
    upgrade::accept(&db, target, &peer, &batch).unwrap();
    assert_eq!(db.count_items(), 0);
    drop(db);
    let db = Db::open_at(&path).unwrap();
    let conn = db.connection();
    assert_eq!(
        upgrade::pull_cursor(conn, target, &peer).unwrap(),
        batch.cursor()
    );
    assert!(upgrade::accept(&db, target, &peer, &batch).is_err());
    conn.execute_batch(
        "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
        VALUES(1,'trial','active','seed',zeroblob(32));
        INSERT INTO meta VALUES('sync_dav_field_level:r','field',0);",
    )
    .unwrap();
    records::write_dav_bundle_state(
        conn,
        "sync_v2_dav_archive:r",
        &serde_json::json!({(peer.clone()):batch.cursor()}).to_string(),
    )
    .unwrap();
    drop(db);
    let db = Db::open_at(&path).unwrap();
    let conn = db.connection();
    assert!(records::has_legacy(conn).unwrap());
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_field_missing:*'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    for expected in ["asset", "item", "image"] {
        let (key, entity, _, _) = records::pending_archive(conn).unwrap().unwrap();
        assert_eq!(entity, expected);
        assert!(upgrade::adopt(&db, "other", &key).is_err());
        if expected == "asset" {
            conn.execute(
                "UPDATE sync_device SET direction='push' WHERE device_uid='r'",
                [],
            )
            .unwrap();
            assert!(upgrade::adopt(&db, "r", &key).is_err());
            conn.execute(
                "UPDATE sync_device SET direction='both' WHERE device_uid='r'",
                [],
            )
            .unwrap();
            let mut scope =
                clip_store::db::device_scope::CustomScope::from_publish(&Default::default());
            scope.receive.attachments = false;
            conn.execute("INSERT INTO sync_device(kind,device_uid,name,path,direction,scope,enabled,created_at,updated_at)
                 VALUES('lan','limited','limited',?1,'pull',?2,1,0,0)",params![peer,serde_json::to_string(&scope).unwrap()]).unwrap();
            assert!(upgrade::adopt(&db, "r", &key).is_err());
            conn.execute(
                "UPDATE sync_device SET scope='{}' WHERE device_uid='limited'",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sync_field_cursor VALUES('lan:pull:limited:'||?1,0)",
                [&peer],
            )
            .unwrap();
        }
        upgrade::adopt(&db, "r", &key).unwrap();
    }
    assert!(records::pending_archive(conn).unwrap().is_none());
    drop(db);
    let db = Db::open_at(&path).unwrap();
    let conn = db.connection();
    assert!(!records::has_legacy(conn).unwrap());
    assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN
        ('sync_change','sync_cursor','sync_conflict','sync_card_alias','sync_card_equivalent','lan_scope_skip','lan_scope_state')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM meta WHERE key GLOB 'sync_v2_field_missing:r:*'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT image_uid FROM item_image WHERE item_uid='picture'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "original"
    );
}
