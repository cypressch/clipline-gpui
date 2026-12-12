use super::*;
use std::{fs, io::Write};

mod dedup;

fn key(offer: &str) -> store::Key {
    store::Key { device_row: 1, sha256:"manifest".into(), chunk_bytes: 1_048_576,
        direction:"receive".into(),transport:"lan".into(),offer_id:offer.into() }
}

fn task(db: &Db, key: &store::Key) {
    store::create(db.connection(), key, "card", b"manifest", &[store::Part {
        relative:"file.txt",sha256:Some("sha"),bytes:3,
    }]).unwrap();
}

#[test]
fn rejects_unsafe_paths_and_manifest_limits() {
    for path in ["", ".", "..", "/a", "a//b", "a/../b", "C:/a", "a\\b", "a:stream", "NUL.txt", "COM¹", "a.", "a ", "a\u{7f}"] {
        assert!(validate_relative(path).is_err(), "{path:?}");
    }
    assert!(validate_relative(&["a"; 32].join("/")).is_ok());
    assert!(validate_relative(&["a"; 33].join("/")).is_err());
    assert!(validate_relative(&"界".repeat(256)).is_err());
    let file = |idx, name: &str, bytes| Entry {entry_idx:idx, relative_path:name.into(),
        entry_kind:"file".into(),bytes,sha256:Some("a".repeat(64)),source_identity:[0;24]};
    assert!(validate_manifest(&[file(0,"a",0),file(1,"A",0)],0).is_err());
    assert!(validate_manifest(&[file(0,"a",0),file(1,"a/b",0)],0).is_err());
    assert!(validate_manifest(&[file(0,"a",1 << 34)],3_000_000).is_ok());
    assert!(validate_manifest(&[file(0,"a",(1 << 34)+1)],0).is_err());
    assert!(validate_manifest(&[],3_000_001).is_err());
    let entries = (0..2001).map(|i| file(i,&i.to_string(),0)).collect::<Vec<_>>();
    assert!(validate_manifest(&entries[..2000],0).is_ok());
    assert!(validate_manifest(&entries,0).is_err());
}

#[test]
fn source_manifest_reads_nested_files_with_extended_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = Directory::open(temp.path()).unwrap();
    let name = "a".repeat(150);
    let top = root.create_directory(&name).unwrap();
    let nested = top.create_directory(&"b".repeat(140)).unwrap();
    nested.create_file("data").unwrap().write_all(b"abc").unwrap();
    let manifest = enumerate(&[top.path()]).unwrap();
    assert_eq!(manifest.total_bytes, 3);
    assert_eq!(manifest.entries.len(), 3);
    assert_eq!(manifest.entries[2].sha256.as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
}

#[test]
fn cancel_rolls_back_reservations_and_preserves_same_name_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("test.db");
    let db = Db::open_at(&db_path).unwrap();
    let incoming = temp.path().join("incoming");
    fs::create_dir(&incoming).unwrap();
    let key = key("cancel");
    task(&db, &key);
    let root = Directory::open(&incoming).unwrap();
    let staging = root.create_directory(".clipline-private").unwrap();
    let conn = db.connection();
    assert!(store::accept(conn, &key, &store::Destination {root:incoming.to_str().unwrap().into(),
        identity:root.identity().unwrap().into(),staging:".clipline-private".into(),
        staging_identity:staging.identity().unwrap().into()}).unwrap());
    staging.create_file("file.txt").unwrap().write_all(b"abc").unwrap();
    staging.create_directory("nested").unwrap().create_file("unconfirmed").unwrap();
    fs::write(incoming.join("file.txt"), "original").unwrap();
    assert!(store::transition(conn, &key, "accepted", "running").unwrap());
    assert!(store::advance(conn, &key, 0, 0, 3).unwrap());
    assert!(store::transition(conn, &key, "running", "verifying").unwrap());
    assert!(store::verify_part(conn, &key, 0).unwrap());
    assert!(store::transition(conn, &key, "verifying", "publishing").unwrap());
    let item = root.publish(&staging, "file.txt", |item| {
        assert!(store::publish_intent(conn,&key,0,&item.name,&item.identity).unwrap());
        if item.name == "file (1).txt" { fs::write(incoming.join(&item.name), "racer")?; }
        Ok(())
    }).unwrap();
    assert_eq!(item.name, "file (2).txt");
    drop(staging);
    drop(root);
    // 模拟取消已提交而文件清理尚未开始，下次启动继续。
    assert!(store::start_cancel(conn,&key).unwrap());
    drop(db);
    let db = Db::open_at(&db_path).unwrap();
    assert_eq!(store::cleanup_tasks(db.connection(), "cancelling").unwrap().len(), 1);
    recover_cancellations(&db);
    for table in ["manual_media_task", "manual_media_part"] {
        let rows: i64 = db.connection().query_row(&format!("SELECT count(*) FROM {table} WHERE offer_id='cancel'"), [], |row| row.get(0)).unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    assert!(!incoming.join(".clipline-private").exists());
    assert!(!incoming.join(&item.name).exists());
    assert_eq!(fs::read_to_string(incoming.join("file.txt")).unwrap(), "original");
    assert_eq!(fs::read_to_string(incoming.join("file (1).txt")).unwrap(), "racer");
}

#[test]
fn held_root_pins_its_ancestors_against_rename() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("parent");
    let root = parent.join("incoming");
    fs::create_dir_all(&root).unwrap();
    let pinned = Directory::open(&root).unwrap();
    let moved = temp.path().join("moved");
    std::thread::scope(|scope| {
        let attempt = scope.spawn(|| fs::rename(&parent, &moved));
        assert!(attempt.join().unwrap().is_err());
    });
    drop(pinned);
    fs::rename(&parent, &moved).unwrap();
}

#[test]
fn cancellation_preserves_replacement_at_recorded_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = Directory::open(temp.path()).unwrap();
    let stage = root.create_directory("stage").unwrap();
    stage.create_file("data").unwrap();
    let item = root.publish(&stage,"data", |_| Ok(())).unwrap();
    fs::rename(root.path().join("data"), root.path().join("original")).unwrap();
    root.create_file("data").unwrap().write_all(b"replacement").unwrap();
    root.remove_owned(&item.name,&item.identity).unwrap();
    assert_eq!(fs::read(root.path().join("data")).unwrap(), b"replacement");
}

/// 句柄仍用扩展路径，卡面与库里只留普通盘符路径。
#[test]
fn display_path_drops_the_extended_prefix() {
    use std::path::Path;
    assert_eq!(display_path(Path::new(r"\\?\C:\Users\me\received")), Path::new(r"C:\Users\me\received"));
    assert_eq!(display_path(Path::new(r"\\?\UNC\host\share\dir")), Path::new(r"\\host\share\dir"));
    // 已经是普通路径就原样返回。
    assert_eq!(display_path(Path::new(r"D:\clip\out")), Path::new(r"D:\clip\out"));
    // 打开时 Directory 会自己补前缀，去前缀后的路径仍可用。
    let temp = tempfile::tempdir().unwrap();
    let dir = Directory::open(temp.path()).unwrap();
    let plain = display_path(dir.path());
    assert!(!plain.to_string_lossy().starts_with(r"\\?\"), "{}", plain.display());
    assert!(Directory::open(&plain).is_ok());
}
