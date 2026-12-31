use super::*;
use clip_core::model::{ClipItem, Kind};
use clip_store::db::asset::{AssetKind, NewAsset, make_thumbnail_at, sha256_hex};
use rusqlite::params;

fn enable_journal(db: &Db) {
    let tx = db.connection().unchecked_transaction().unwrap();
    clip_store::db::sync_v2::log::activate_field(&tx, "lan").unwrap();
    tx.commit().unwrap();
}

fn normal_card(db: &mut Db, uid: &str, kind: Kind) -> i64 {
    let id = crate::clipboard::next_id();
    let mut card = ClipItem::fresh(id, kind, uid.into(), None, Vec::new(), 0, None, None);
    card.uid = uid.into();
    db.insert_item(&mut card, uid).unwrap();
    id as i64
}

fn count(db: &Db, sql: &str, arg: impl rusqlite::Params) -> i64 {
    db.connection().query_row(sql, arg, |row| row.get(0)).unwrap()
}

fn journal_count(db: &Db) -> i64 {
    count(db, "SELECT count(*) FROM sync_field_change", [])
}

fn cards(db: &Db, kind: i64) -> i64 {
    count(db, "SELECT count(*) FROM item WHERE kind=?1 AND deleted_at IS NULL", [kind])
}

fn create_task(db: &Db, offer: &str, uid: &str, name: &str, bytes: &[u8]) -> store::Key {
    let mut key = key(offer);
    let manifest = format!("{name}:{}", sha256_hex(bytes));
    key.sha256 = sha256_hex(manifest.as_bytes());
    let conn = db.connection();
    store::create(conn, &key, uid, manifest.as_bytes(), &[store::Part {
        relative: name, sha256: Some(&sha256_hex(bytes)), bytes: bytes.len() as i64,
    }]).unwrap();
    key
}

fn ready(db: &Db, key: &store::Key, from: &str, name: &str, bytes: &[u8], identity: &[u8]) {
    let conn = db.connection();
    assert!(store::transition(conn, key, from, "running").unwrap());
    assert!(store::advance(conn, key, 0, 0, bytes.len() as i64).unwrap());
    assert!(store::transition(conn, key, "running", "verifying").unwrap());
    assert!(store::verify_part(conn, key, 0).unwrap());
    assert!(store::transition(conn, key, "verifying", "publishing").unwrap());
    assert!(store::publish_intent(conn, key, 0, name, identity).unwrap());
    assert!(store::mark_published(conn, key, 0).unwrap());
}

fn assert_link(db: &Db, offer: &str, id: i64) {
    let linked: i64 = db.connection().query_row(
        "SELECT local_card_id FROM manual_media_task WHERE offer_id=?1 AND state='complete'", [offer],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(linked, id);
}

fn webp() -> Vec<u8> {
    let image = image::DynamicImage::new_rgba8(2, 2);
    let mut out = io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::WebP).unwrap();
    out.into_inner()
}

fn receive_image(db: &Db, data: &Path, offer: &str, uid: &str, bytes: &[u8]) -> i64 {
    let key = create_task(db, offer, uid, "image.webp", bytes);
    ready(db, &key, "waiting", "image.webp", bytes, &[0; 24]);
    import_image(db, &key, "image.webp", bytes, data).unwrap()
}

fn receive_file(db: &Db, data: &Path, offer: &str, uid: &str, bytes: &[u8]) -> i64 {
    let key = create_task(db, offer, uid, "file.txt", bytes);
    let root = Directory::open(data).unwrap();
    let staging = root.create_directory(offer).unwrap();
    let conn = db.connection();
    assert!(store::accept(conn, &key, &store::Destination {
        root: data.to_string_lossy().into_owned(), identity: root.identity().unwrap().into(),
        staging: offer.into(), staging_identity: staging.identity().unwrap().into(),
    }).unwrap());
    let final_name = format!("{offer}.txt");
    let mut file = root.create_file(&final_name).unwrap();
    file.write_all(bytes).unwrap();
    drop(file);
    ready(db, &key, "accepted", &final_name, bytes, &root.file_identity(&final_name).unwrap());
    drop(staging);
    drop(root);
    let id = link_published(db, &key).unwrap();
    assert_eq!(fs::read(data.join(final_name)).unwrap(), bytes);
    assert!(!data.join(offer).exists());
    id
}

#[test]
fn receive_image_reuses_uid_then_alias_without_journaling() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = Db::open_legacy_fixture(&temp.path().join("test.db"), None).unwrap();
    enable_journal(&db);
    let id = normal_card(&mut db, "cloud-image", Kind::Image);
    let alias_target = normal_card(&mut db, "alias-image", Kind::Image);
    db.connection().execute("INSERT INTO sync_card_alias VALUES (?1, ?2)",
        params!["cloud-image", "alias-image"]).unwrap();
    db.connection().execute("INSERT INTO sync_card_alias VALUES (?1, ?2)",
        params!["remote-image", "cloud-image"]).unwrap();
    let before = journal_count(&db);
    assert!(before > 0);
    let bytes = webp();
    let received = receive_image(&db, temp.path(), "by-uid", "cloud-image", &bytes);
    assert_eq!(cards(&db, 3), 2, "同 UID 收图不新增图片卡");
    assert_eq!(received, id);
    assert_link(&db, "by-uid", id);
    assert_eq!(receive_image(&db, temp.path(), "by-alias", "remote-image", &bytes), id);
    assert_link(&db, "by-alias", id);
    assert_eq!(cards(&db, 3), 2);
    assert_eq!(journal_count(&db), before);
    assert_ne!(id, alias_target);
}

#[test]
fn receive_image_keeps_manual_card_and_assets_out_of_journal() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = Db::open_at(&temp.path().join("test.db")).unwrap();
    enable_journal(&db);
    let bytes = webp();
    let id = receive_image(&db, temp.path(), "first", "first-uid", &bytes);
    assert_link(&db, "first", id);
    assert_eq!(cards(&db, 3), 1);
    assert_eq!(journal_count(&db), 0, "手动收图不发布卡片或资源");
    println!("手动收图不发布卡片或资源: sync_field_change == {}", journal_count(&db));
    assert_eq!(receive_image(&db, temp.path(), "same-picture", "other-uid", &bytes), id);
    assert_link(&db, "same-picture", id);
    assert_eq!(cards(&db, 3), 1);
    assert_eq!(journal_count(&db), 0);
    normal_card(&mut db, "ordinary-after-image", Kind::Text);
    assert_eq!(count(&db, "SELECT count(*) FROM sync_field_change WHERE entity='item' AND uid=?1",
        ["ordinary-after-image"]), 1);
}

#[test]
fn receive_image_preserves_asset_log_for_shared_thumbnail() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = Db::open_at(&temp.path().join("test.db")).unwrap();
    enable_journal(&db);
    let bytes = webp();
    // PNG 原图和 WebP 原图不同，但像素相同，生成的 PNG 缩略图相同。
    let mut png = io::Cursor::new(Vec::new());
    image::load_from_memory(&bytes).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
    let asset = db.store_asset(temp.path(), NewAsset {
        kind: AssetKind::Image, bucket: "data/images", bytes: png.get_ref(), width: 2, height: 2,
        ext: "png", codec: "kept", orig_bytes: 0, orig_ext: "", tier: "",
    }).unwrap();
    let (thumb, _) = make_thumbnail_at(db.connection(), temp.path(), &asset.uid).unwrap();
    let mut ordinary = ClipItem::fresh(crate::clipboard::next_id(), Kind::Image, "ordinary.png".into(),
        None, Vec::new(), 0, None, None);
    ordinary.image_uid = asset.uid;
    ordinary.thumb_uid = thumb.clone();
    db.insert_item(&mut ordinary, "ordinary.png").unwrap();
    let before = journal_count(&db);
    let manual = receive_image(&db, temp.path(), "shared-thumb", "remote-uid", &bytes);
    let entries: Vec<(String, String)> = db.connection().prepare("SELECT entity, uid FROM sync_field_change WHERE entity='asset' AND uid=?1")
        .unwrap().query_map([&thumb], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
        .collect::<rusqlite::Result<_>>().unwrap();
    assert_eq!(journal_count(&db), before);
    assert_eq!(entries, vec![("asset".into(), thumb)]);
    assert_link(&db, "shared-thumb", manual);
    assert_eq!(cards(&db, 3), 2);
}

#[test]
fn receive_file_reuses_uid_or_manifest_and_keeps_published_files() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = Db::open_at(&temp.path().join("test.db")).unwrap();
    enable_journal(&db);
    let original = normal_card(&mut db, "cloud-file", Kind::File);
    normal_card(&mut db, "ordinary-before-file", Kind::Text);
    let before = journal_count(&db);
    assert!(before > 0);
    let received = receive_file(&db, temp.path(), "file-by-uid", "cloud-file", b"abc");
    assert_eq!(cards(&db, 4), 1, "同 UID 收文件不新增文件卡");
    assert_eq!(received, original);
    assert_link(&db, "file-by-uid", original);
    let new = receive_file(&db, temp.path(), "file-new", "new-file", b"def");
    assert_link(&db, "file-new", new);
    assert_eq!(receive_file(&db, temp.path(), "file-by-manifest", "other-file", b"def"), new);
    assert_link(&db, "file-by-manifest", new);
    assert_eq!(cards(&db, 4), 2);
    assert_eq!(journal_count(&db), before);
    normal_card(&mut db, "ordinary-after-file", Kind::Text);
    assert_eq!(count(&db, "SELECT count(*) FROM sync_field_change WHERE entity='item' AND uid=?1",
        ["ordinary-after-file"]), 1);
}
