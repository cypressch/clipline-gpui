use super::SyncDbExt as _;
use clip_store::db::Db;
use clip_store::db::SCHEMA_VERSION;
use std::path::Path;

fn memory() -> Db {
    let db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
    db.connection()
        .execute("INSERT INTO meta VALUES('sync_journal_active', '1', 0)", [])
        .unwrap();
    db
}

#[test]
fn cleanup_and_exit_keep_business_registration_and_v1_history() {
    use clip_store::db::sync_v2::{cleanup, log};
    let db = memory();
    let conn = db.connection();
    conn.execute_batch(
        "INSERT INTO item(id,uid,kind,text,ts,updated_at) VALUES(1,'current',0,'original',1,1),
           (2,'gone',0,'remove later',1,1);
         INSERT INTO meta VALUES('sync_dav_field_level:registered','1',0),
           ('sync_v2_dav_archive:registered','{}',0), ('dav_bundle_v2/head','1',0),
           ('dav_bundle_v1/head','2',0);
         INSERT INTO sync_conflict(entity,uid,local_rev,remote_rev,local_json,remote_json,created_at,resolved_at)
           VALUES('item','current',1,2,'{}','{}',1,NULL),('item','gone',1,2,'{}','{}',1,2);
         INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
           VALUES(1,'field','active','registered',zeroblob(32));
         INSERT INTO sync_field_cursor VALUES('lane',21);
         UPDATE item SET text='field edit' WHERE id=1;
         UPDATE item SET deleted_at=3 WHERE id=2;"
    ).unwrap();
    let last = |sql| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    let old = last("SELECT max(seq) FROM sync_change");
    let scan = cleanup::count(conn).unwrap();
    assert_eq!(scan.unresolved_v1, 1);
    assert!(scan.v2_rows >= 5);
    let tx = conn.unchecked_transaction().unwrap();
    assert_eq!(cleanup::clear(&tx, true).unwrap(), scan);
    tx.rollback().unwrap();
    assert_eq!(cleanup::count(conn).unwrap(), scan);
    assert!(log::active(conn).unwrap());

    let tx = conn.unchecked_transaction().unwrap();
    assert_eq!(cleanup::clear(&tx, true).unwrap(), scan);
    super::reseed_v1(&tx, &Default::default()).unwrap();
    tx.commit().unwrap();
    assert!(!log::active(conn).unwrap());
    assert_eq!(cleanup::count(conn).unwrap(), cleanup::Counts::default());
    assert_eq!(last("SELECT count(*) FROM item"), 2);
    assert_eq!(last("SELECT count(*) FROM sync_conflict WHERE resolved_at=2"), 1);
    assert_eq!(last("SELECT count(*) FROM meta WHERE key='dav_bundle_v1/head'"), 1);
    assert_eq!(last("SELECT count(*) FROM sync_change WHERE entity='item' AND uid='current' AND payload LIKE '%field edit%' AND parent_change_id IS NOT NULL"), 1);
    assert_eq!(last("SELECT count(*) FROM sync_change WHERE entity='item' AND uid='gone' AND op='del'"), 1);
    assert!(last("SELECT max(seq) FROM sync_change") > old);
}

#[test]
fn dav_chunk_progress_survives_reopen_before_batch_confirmation() {
    use clip_store::settings::SyncChunkSize;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite3");
    let size = SyncChunkSize::Kib(8);
    {
        let mut db = crate::open_sync_test_db(&path).unwrap();
        db.begin_dav_round(1, "both").unwrap();
        db.plan_dav_object(1, "id", "hash", 20_000, size).unwrap();
        let pending: i64 = db
            .connection()
            .query_row(
                "SELECT count(*) FROM sync_chunk WHERE state='todo'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, 3);
        db.dav_chunk_state(1, "hash", 8192, 0, "verified", None)
            .unwrap();
        db.dav_chunk_state(1, "hash", 8192, 1, "failed", Some("HTTP 413"))
            .unwrap();
        db.dav_chunk_state(1, "hash", 8192, 2, "uploading", None)
            .unwrap();
    }
    let mut db = crate::open_sync_test_db(&path).unwrap();
    db.plan_dav_object(1, "id", "hash", 20_000, size).unwrap();
    db.plan_dav_object(2, "id", "hash", 20_000, size).unwrap();
    let states: String = db.connection().query_row("SELECT group_concat(state, ',') FROM (SELECT state FROM sync_chunk WHERE device_row=1 ORDER BY idx)", [], |r| r.get(0)).unwrap();
    assert_eq!(states, "verified,failed,interrupted");
    assert!(
        db.verified_dav_chunk(1, "hash", "id", 8192, 0, 8192)
            .unwrap()
    );
    for (target, id, size, index, length) in [
        (2, "id", 8192, 0, 8192),
        (1, "different", 8192, 0, 8192),
        (1, "id", 1024 * 1024, 0, 8192),
        (1, "id", 8192, 0, 8191),
        (1, "id", 8192, 1, 8192),
    ] {
        assert!(
            !db.verified_dav_chunk(target, "hash", id, size, index, length)
                .unwrap()
        );
    }
    let after: i64 = db
        .connection()
        .query_row(
            "SELECT count(*) FROM sync_cursor WHERE device_row=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(after, 0);
}

#[test]
fn legacy_dav_diagnostics_migrate_without_losing_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite3");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE sync_object(sha256 TEXT PRIMARY KEY, bytes INTEGER, chunks INTEGER, state TEXT, remote_id TEXT, updated_at INTEGER);
            CREATE TABLE sync_chunk(sha256 TEXT, idx INTEGER, bytes INTEGER, state TEXT, etag TEXT, PRIMARY KEY(sha256, idx));
            INSERT INTO sync_object VALUES('hash', 12, 1, 'local', NULL, 10);
            INSERT INTO sync_chunk VALUES('hash', 0, 52, 'todo', NULL);").unwrap();
    }
    for _ in 0..2 {
        let db = crate::open_sync_test_db(&path).unwrap();
        let bytes: i64 = db.connection().query_row("SELECT bytes FROM sync_chunk WHERE device_row=0 AND chunk_bytes=0 AND sha256='hash'", [], |r| r.get(0)).unwrap();
        assert_eq!(bytes, 52);
    }
}

#[test]
fn field_schema_reopens_without_a_legacy_journal() {
    for old in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("field.db");
        if old { drop(Db::open_legacy_fixture(&path, None).unwrap()); }
        for _ in 0..2 {
            let mut db = Db::open_at(&path).unwrap();
            db.register_lan_peer("peer", "Laptop", "192.168.31.2:47821", "peer-key", "stream-peer").unwrap();
            let conn = db.connection();
            assert_eq!(conn.query_row("SELECT count(*) FROM main.sqlite_schema WHERE type='table'
                AND name IN ('sync_change','sync_cursor','sync_conflict','sync_card_alias',
                    'sync_card_equivalent','lan_scope_state','lan_scope_skip')", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
            crate::sync_v2::field_join::ensure_lan(conn).unwrap();
            assert!(clip_store::db::sync_v2::log::active(conn).unwrap());
            let peers = db.lan_peers().unwrap();
            assert_eq!(peers.len(), 1);
            assert_eq!(peers[0].uid, "peer");
            assert!(peers[0].enabled);
            assert_eq!((peers[0].scope_waiting, peers[0].scope_skipped), (0, 0));
        }
        if old {
            assert!(std::fs::read_dir(root.path()).unwrap().flatten()
                .any(|f| f.file_name().to_string_lossy().contains(".bak-")));
        }
    }
}

#[test]
fn dav_card_badge_tracks_confirmed_version_and_selected_root() {
    let root = tempfile::tempdir().unwrap();
    let mut db = crate::open_sync_test_db(&root.path().join("test.db")).unwrap();
    db.start_sync_journal().unwrap();
    let mut card = clip_core::model::ClipItem::fresh(
        1,
        clip_core::model::Kind::Text,
        "first".into(),
        None,
        Vec::new(),
        1,
        None,
        None,
    );
    db.insert_item(&mut card, "first").unwrap();
    let synced = |db: &Db| db.load_items_in(root.path())[0].dav_synced;
    assert!(!synced(&db));
    db.select_dav_root("first", || Ok(())).unwrap();
    use clip_store::db::sync_v2::log;
    crate::sync_v2::field_join::ensure_lan(db.connection()).unwrap();
    db.connection().execute_batch("INSERT INTO meta(key,value,updated_at)
        VALUES('sync_dav_field_level:first','field',0),('sync_dav_field_level:other','field',0);
        INSERT INTO sync_field_dav_seen SELECT 'first',change_id FROM sync_field_change;").unwrap();
    assert!(!synced(&db));
    let confirm = |db: &Db| {
        db.connection().execute_batch("INSERT OR IGNORE INTO sync_dav_confirmed
            SELECT 'first',change_id,family FROM sync_field").unwrap();
        assert!(log::pending_selection(db.connection(), &[1]).unwrap().is_empty());
    };
    confirm(&db);
    assert!(synced(&db));
    db.select_dav_root("other", || Ok(())).unwrap();
    assert!(!synced(&db));
    db.select_dav_root("first", || Ok(())).unwrap();
    assert!(synced(&db));
    db.update_text(1, "second").unwrap();
    assert!(!synced(&db));
    assert_eq!(log::pending_selection(db.connection(), &[1]).unwrap(), vec![1]);
    confirm(&db);
    assert!(synced(&db));
}

#[test]
fn journal_is_opt_in() {
    let db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
    db.connection()
        .execute("INSERT INTO item_top VALUES('card', 1, 1, 1, NULL)", [])
        .unwrap();
    let count: i64 = db
        .connection()
        .query_row("SELECT count(*) FROM sync_change", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn first_enable_indexes_existing_records_once_and_captures_followup() {
    let mut db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
    db.connection()
        .execute_batch(
            "INSERT INTO item_top VALUES('card', 1, 1, 1, NULL), ('deleted', 1, 1, 1, 9);
         INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', '备注', 1);",
        )
        .unwrap();
    db.start_sync_journal().unwrap();
    db.start_sync_journal().unwrap();
    db.connection()
        .execute("DELETE FROM item_top WHERE item_uid = 'card'", [])
        .unwrap();
    let changes = db
        .connection()
        .prepare(
            "SELECT uid, entity, op, parent_change_id IS NOT NULL FROM sync_change ORDER BY seq",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|(uid, entity, op, parent)| (uid.as_str(), entity.as_str(), op.as_str(), *parent))
            .collect::<Vec<_>>(),
        [
            ("card", "note", "put", false),
            ("card", "top", "put", false),
            ("card", "top", "del", true)
        ]
    );
}

#[test]
fn snapshots_preserve_versions_and_exclude_local_paths() {
    let mut db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
    db.connection().execute_batch(
        "INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(7, 'cat-uid', '分类', 1, 1);
         INSERT INTO item(id, uid, kind, text, ts, updated_at, category_id) VALUES
             (1, 'card', 0, '初版', 1, 1, 7), (2, 'files', 4, 'C:/private/secret.txt', 1, 1, NULL);
         INSERT INTO item_file(item_uid, pos, path, path_key) VALUES('files', 0, 'C:/private/secret.txt', 'c:/private/secret.txt');",
    ).unwrap();
    db.start_sync_journal().unwrap();
    db.connection()
        .execute_batch(
            "UPDATE item SET text = '新版' WHERE uid = 'card';
                           UPDATE item SET deleted_at = 2 WHERE uid = 'card';",
        )
        .unwrap();
    let mut rows = db.connection().prepare("SELECT change_id, parent_change_id, payload FROM sync_change WHERE uid = 'card' ORDER BY seq").unwrap();
    let versions = rows
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(versions.len(), 3);
    assert_eq!(versions[1].1.as_deref(), Some(versions[0].0.as_str()));
    assert_eq!(versions[2].1.as_deref(), Some(versions[1].0.as_str()));
    let first: serde_json::Value = serde_json::from_str(&versions[0].2).unwrap();
    assert_eq!(first["text"], "初版");
    assert_eq!(first["category_uid"], "cat-uid");
    let second: serde_json::Value = serde_json::from_str(&versions[1].2).unwrap();
    assert_eq!(second["text"], "新版");
    assert_eq!(versions[2].2, "null");
    let paths: i64 = db
        .connection()
        .query_row(
            "SELECT count(*) FROM sync_change WHERE payload LIKE '%secret.txt%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(paths, 0);
}

#[test]
fn encrypted_log_retry_confirms_only_the_previous_batch_after_restart() {
    use crate::sync_batch::Batch;
    use crate::sync_crypto::Keys;
    use crate::sync_dav::Error;
    use crate::sync_dav::LogError;
    use crate::sync_dav::Method;
    use crate::sync_dav::publish_log_with;
    use clip_store::settings::SyncChunkSize::Mb8;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sender.sqlite");
    let keys = Keys::expand(&[92; 32]).unwrap();
    let mut saved = None;
    let device = "test-sender";
    {
        let mut db = crate::open_sync_test_db(&path).unwrap();
        db.connection().execute_batch(
            "INSERT INTO sync_device(id, kind, device_uid, name, enabled, created_at, updated_at)
                 VALUES(1, 'webdav', 'dav', 'test', 1, 0, 0);
             INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'before restart', 1);",
        ).unwrap();
        db.start_sync_journal().unwrap();
        let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
        let wire = batch.seal(&keys, device, Mb8).unwrap();
        let result = publish_log_with(&keys, device, &batch, &wire, |method, data| match method {
            Method::CreateFile => {
                saved = Some(data.to_vec());
                Err(Error::Transport)
            }
            Method::Get => Err(Error::Transport),
            _ => unreachable!(),
        });
        assert!(matches!(result, Err(LogError::Dav(Error::Transport))));
    }
    let db = crate::open_sync_test_db(&path).unwrap();
    db.connection()
        .execute(
            "UPDATE item_note SET body = 'after restart' WHERE item_uid = 'card'",
            [],
        )
        .unwrap();
    let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
    let wire = batch.seal(&keys, device, Mb8).unwrap();
    let saved = saved.unwrap();
    let confirmed = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
        Method::CreateFile => Err(Error::Http(412)),
        Method::Get => Ok(saved.clone()),
        _ => unreachable!(),
    })
    .unwrap();
    assert_eq!(confirmed, 1);
    assert!(db.confirm_sync_push(1, confirmed).unwrap());
    let incremental = Batch::read(&db, confirmed, Mb8).unwrap().unwrap();
    assert_eq!(incremental.cursor(), 2);
    assert_eq!(incremental.changes().len(), 1);
    let wire = incremental.seal(&keys, device, Mb8).unwrap();
    assert!(Batch::open(&keys, device, 0, Mb8, &wire).is_err());
    assert!(Batch::open(&keys, "other-device", 1, Mb8, &wire).is_err());
    let opened = Batch::open(&keys, device, 1, Mb8, &wire).unwrap();
    assert_eq!(opened.sender(), Some(device));
    assert_eq!(opened.after(), incremental.after());
    assert_eq!(opened.changes(), incremental.changes());
    let other = memory();
    other.connection().execute("INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'different history', 1)", []).unwrap();
    let other = Batch::read(&other, 0, Mb8).unwrap().unwrap();
    let alternate = other.seal(&keys, device, Mb8).unwrap();
    let result = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
        Method::CreateFile => Err(Error::Http(412)),
        Method::Get => Ok(alternate.clone()),
        _ => unreachable!(),
    });
    assert!(matches!(result, Err(LogError::Diverged)));
    let mut corrupted = saved;
    corrupted[40] ^= 1;
    let result = publish_log_with(&keys, device, &batch, &wire, |method, _| match method {
        Method::CreateFile => Err(Error::Http(412)),
        Method::Get => Ok(corrupted.clone()),
        _ => unreachable!(),
    });
    assert!(matches!(result, Err(LogError::Batch(_))));
}

#[test]
fn oversized_change_does_not_hide_the_ready_prefix_or_advance_past_it() {
    use crate::sync_batch::Batch;
    use crate::sync_batch::Error;
    use clip_store::settings::SyncChunkSize::Mb8;
    let db = memory();
    db.connection().execute_batch(
        "INSERT INTO item_note(item_uid, body, updated_at) VALUES('small', 'short', 1);
         INSERT INTO item_note(item_uid, body, updated_at) VALUES('large', hex(zeroblob(4000001)), 1);
         INSERT INTO item_note(item_uid, body, updated_at) VALUES('later', 'short', 1);",
    ).unwrap();
    let batch = Batch::read(&db, 0, Mb8).unwrap().unwrap();
    assert_eq!(batch.cursor(), 1);
    assert!(matches!(
        Batch::read(&db, batch.cursor(), Mb8),
        Err(Error::Limit)
    ));
}

#[test]
fn confirmed_checkpoint_survives_reopen_and_never_regresses() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("test.sqlite");
    {
        let mut db = crate::open_sync_test_db(&path).unwrap();
        db.start_sync_journal().unwrap();
        db.connection().execute_batch(
            "INSERT INTO sync_device(id, kind, device_uid, name, enabled, created_at, updated_at)
                VALUES(1, 'webdav', 'dav', 'test', 1, 0, 0);
             INSERT INTO item_top VALUES('one', 1, 1, 1, NULL), ('two', 1, 1, 1, NULL);",
        ).unwrap();
        assert!(db.confirm_sync_push(1, 2).unwrap());
    }
    let db = crate::open_sync_test_db(&path).unwrap();
    assert!(!db.confirm_sync_push(1, 1).unwrap());
    assert!(!db.confirm_sync_push(1, 999).unwrap());
    let seq: i64 = db
        .connection()
        .query_row(
            "SELECT push_seq FROM sync_cursor WHERE device_row = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seq, 2);
}

#[test]
fn interrupted_dav_round_reopens_on_the_same_task_and_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("test.sqlite");
    let task;
    {
        let mut db = crate::open_sync_test_db(&path).unwrap();
        db.select_dav_root("first", || Ok(())).unwrap();
        let (target, _, _, direction) = db.dav_sync_state("first").unwrap();
        task = db.begin_dav_round(target, &direction).unwrap();
        db.start_sync_journal().unwrap();
        db.connection()
            .execute("INSERT INTO item_top VALUES('one', 1, 1, 1, NULL)", [])
            .unwrap();
        assert!(db.confirm_sync_push(target, 1).unwrap());
    }
    let mut db = crate::open_sync_test_db(&path).unwrap();
    let (target, after, _, direction) = db.dav_sync_state("first").unwrap();
    assert_eq!(after, 1);
    assert_eq!(db.begin_dav_round(target, &direction).unwrap(), task);
    db.finish_dav_round(task, true).unwrap();
    assert_eq!(db.last_dav_round(target).unwrap().as_deref(), Some("todo"));
    assert_eq!(db.begin_dav_round(target, &direction).unwrap(), task);
    db.finish_dav_round(task, false).unwrap();
    assert_eq!(db.last_dav_round(target).unwrap().as_deref(), Some("done"));
    assert!(
        db.select_dav_root("other", || Err(std::io::Error::other("write failed")))
            .is_err()
    );
    assert!(db.dav_sync_state("other").is_err());
    assert_eq!(db.dav_sync_state("first").unwrap().1, 1);
    db.select_dav_root("other", || Ok(())).unwrap();
    assert!(db.dav_sync_state("first").is_err());
    let (other, after, _, _) = db.dav_sync_state("other").unwrap();
    assert_eq!(after, 0);
    assert_eq!(db.last_dav_round(other).unwrap(), None);
    db.select_dav_root("first", || Ok(())).unwrap();
    assert_eq!(db.dav_sync_state("first").unwrap().1, 1);
}

#[test]
fn dav_badge_remembers_success_after_retry_and_reopen_but_not_for_another_root() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("badge.sqlite");
    let mut db = crate::open_sync_test_db(&path).unwrap();
    db.select_dav_root("first", || Ok(())).unwrap();
    let (target, _, _, direction) = db.dav_sync_state("first").unwrap();
    let task = db.begin_dav_round(target, &direction).unwrap();
    db.finish_dav_round(task, true).unwrap();
    assert_eq!(db.dav_badge(target).unwrap(), None);
    db.begin_dav_round(target, &direction).unwrap();
    db.finish_dav_round(task, false).unwrap();
    // 模拟升级之前：成功时间只在 done 任务里。
    db.connection()
        .execute(
            "UPDATE sync_device SET last_sync = NULL WHERE id = ?1",
            [target],
        )
        .unwrap();
    let success = db.dav_badge(target).unwrap().unwrap();
    assert!(!success.retry);
    db.begin_dav_round(target, &direction).unwrap();
    db.finish_dav_round(task, true).unwrap();
    drop(db);
    let mut db = crate::open_sync_test_db(&path).unwrap();
    let retried = db.dav_badge(target).unwrap().unwrap();
    assert!(retried.retry);
    assert_eq!(retried.last_sync, success.last_sync);
    db.select_dav_root("second", || Ok(())).unwrap();
    let (second, _, _, _) = db.dav_sync_state("second").unwrap();
    assert_eq!(db.dav_badge(second).unwrap(), None);
    assert_eq!(db.dav_badge(target).unwrap(), None);
}

#[test]
fn all_sync_tables_and_resume_cursor_exist() {
    let db = memory();
    assert_eq!(db.schema_version(), SCHEMA_VERSION);
    let mut tables = db.connection().prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name GLOB 'sync_*' ORDER BY name",
    ).unwrap();
    let names = tables.query_map([], |row| row.get::<_, String>(0)).unwrap()
        .collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(names, [
        "sync_card_alias", "sync_card_equivalent", "sync_change", "sync_chunk",
        "sync_conflict", "sync_cursor", "sync_cutover", "sync_dav_confirmed",
        "sync_device", "sync_entity_head", "sync_field", "sync_field_change",
        "sync_field_conflict", "sync_field_cursor", "sync_field_dav_seen", "sync_log",
        "sync_manual_dav_change", "sync_manual_publish", "sync_object", "sync_scope_skip",
        "sync_setting_applied", "sync_task",
    ]);
    db.connection().execute("INSERT INTO sync_cursor(device_row, remote_change_id, updated_at) VALUES(1, 'remote:12', 1)", []).unwrap();
    let cursor: String = db
        .connection()
        .query_row("SELECT remote_change_id FROM sync_cursor", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cursor, "remote:12");
}

#[test]
fn journals_changed_content_and_deletions() {
    let db = memory();
    db.connection().execute_batch(
        "INSERT INTO item(id, uid, kind, text, ts, updated_at) VALUES(1, 'card', 0, '正文', 1, 1);
         INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'cat', 'Book', 1, 1);
         UPDATE category SET name = 'book' WHERE id = 1;
         INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', '备注', 1);
         UPDATE item_note SET deleted_at = 2 WHERE item_uid = 'card';
         DELETE FROM item_note WHERE item_uid = 'card';
         INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);
         DELETE FROM item_top WHERE item_uid = 'card';
         INSERT INTO asset(uid, sha256, kind, rel_path, created_at, updated_at) VALUES('pic', 'sha', 1, 'path', 1, 1);
         UPDATE asset SET ref_count = 2 WHERE uid = 'pic';
         INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('card', 'pic', 1);
         UPDATE item SET pinned = 1, rev = rev + 1 WHERE id = 1;
         DELETE FROM item WHERE id = 1;",
    ).unwrap();
    let mut statement = db
        .connection()
        .prepare("SELECT entity || ':' || op FROM sync_change ORDER BY seq")
        .unwrap();
    let events = statement
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        events,
        [
            "item:put",
            "category:put",
            "category:put",
            "note:put",
            "note:del",
            "top:put",
            "top:del",
            "asset:put",
            "image:put",
            "item:put",
            "item:del"
        ]
    );
    let (id, parent, origin_seq): (String, String, i64) = db.connection().query_row(
        "SELECT change_id, parent_change_id, origin_seq FROM sync_change ORDER BY seq DESC LIMIT 1", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(origin_seq, 11);
    assert!(id.ends_with(":11"));
    assert_eq!(parent, format!("{}:10", id.rsplit_once(':').unwrap().0));
}

#[test]
fn local_file_existence_checks_do_not_change_the_journal() {
    let db = memory();
    db.connection().execute_batch(
        "INSERT INTO item_file(item_uid, pos, path, path_key) VALUES('card', 0, 'local', 'local');
         UPDATE item_file SET exists_flag = 0;
         DELETE FROM item_file;",
    ).unwrap();
    assert!(db.next_sync_change(0, 4096).unwrap().is_none());
}

#[test]
fn bulk_mutations_get_distinct_sequences() {
    let db = memory();
    db.connection().execute_batch(
        "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('one', 1, 1), ('two', 1, 1);
         DELETE FROM item_top;",
    ).unwrap();
    let (count, seq): (i64, i64) = db
        .connection()
        .query_row(
            "SELECT count(*), max(origin_seq) FROM sync_change",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((count, seq), (4, 4));
}

#[test]
fn rollback_and_log_cleanup_preserve_identity_rules() {
    let db = memory();
    db.connection()
        .execute_batch(
            "INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);
         BEGIN;
         DELETE FROM item_top WHERE item_uid = 'card';
         ROLLBACK;",
        )
        .unwrap();
    let (rows, op): (i64, String) = db
        .connection()
        .query_row("SELECT count(*), min(op) FROM sync_change", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((rows, op.as_str()), (1, "put"));
    db.connection()
        .execute_batch("DELETE FROM sync_change; DELETE FROM item_top;")
        .unwrap();
    let (seq, parent): (i64, Option<String>) = db
        .connection()
        .query_row(
            "SELECT origin_seq, parent_change_id FROM sync_change",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((seq, parent), (2, None));
}
