use super::*;

#[test]
fn image_scope_keeps_whole_cards_local_without_breaking_text_or_image_dependencies() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let a_path = dir.path().join("a.db");
    let b_path = dir.path().join("b.db");
    let mut a = crate::open_sync_test_db(&a_path).unwrap();
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    b.start_sync_journal().unwrap();
    let image =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"image")), 5, "image/png").unwrap();
    a.set_attachment_scope(false).unwrap();
    a.connection()
        .execute(
            "INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, created_at, updated_at)
        VALUES('picture-bytes', ?1, 1, 'local', 'image/png', 5, 1, 1)",
            [image.hex()],
        )
        .unwrap();
    a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('before-seed', 3, 1, 1);
        INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('before-seed', 'picture-bytes', 1);").unwrap();
    a.set_attachment_scope(true).unwrap();
    a.start_sync_journal().unwrap();
    assert!(Batch::read(&a, 0, SyncChunkSize::Mb8).unwrap().is_none());
    a.set_attachment_scope(false).unwrap();
    drop(a);
    let a = crate::open_sync_test_db(&a_path).unwrap();
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, ts, updated_at) VALUES('file', 4, 1, 1);
        INSERT INTO item_note(item_uid, body, updated_at) VALUES('file', 'private', 1);
        INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('file', 1, 1);
        UPDATE item SET pinned = 1, paste_count = 2 WHERE uid = 'file';
        INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'public', 2, 2);",
        )
        .unwrap();
    let first = receive(&a, &a_id, 0);
    assert_eq!(first.changes().len(), 1);
    b.apply_sync_batch(target, &a_id, &first).unwrap();
    assert_eq!(text(&b), "public");

    a.set_attachment_scope(true).unwrap();
    a.connection().execute_batch("UPDATE item SET paste_count = 3 WHERE uid = 'file';
        UPDATE item_note SET body = 'still local' WHERE item_uid = 'file';
        UPDATE item SET pinned = 1 WHERE uid = 'before-seed';
        INSERT INTO item(uid, kind, ts, updated_at) VALUES('new-picture', 3, 3, 3);
        INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('new-picture', 'picture-bytes', 3);").unwrap();
    let next = receive(&a, &a_id, first.cursor());
    assert_eq!(
        next.changes()
            .iter()
            .map(|c| c.entity.as_str())
            .collect::<Vec<_>>(),
        ["item", "asset", "image"]
    );
    b.apply_sync_batch_with_images(target, &a_id, &next, &BTreeSet::from([image]))
        .unwrap();
    assert_eq!(b.count_items(), 2);
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), next.cursor());
    assert_eq!(a.count_items(), 4);

    a.set_attachment_scope(false).unwrap();
    a.connection().execute_batch("UPDATE item SET pinned = 1, paste_count = 4 WHERE uid = 'new-picture';
        INSERT INTO item_note(item_uid, body, updated_at) VALUES('new-picture', 'private edit', 4);").unwrap();
    assert!(
        Batch::read(&a, next.cursor(), SyncChunkSize::Mb8)
            .unwrap()
            .is_none()
    );
    a.set_attachment_scope(true).unwrap();
    a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'cat', 'Public', 5, 5);
        UPDATE item SET category_id = 1 WHERE uid = 'new-picture';
        UPDATE item SET paste_count = 5 WHERE uid = 'new-picture';").unwrap();
    let edits = receive(&a, &a_id, next.cursor());
    b.apply_sync_batch(target, &a_id, &edits).unwrap();
    let state = b
        .connection()
        .query_row(
            "SELECT pinned, paste_count, category_id FROM item WHERE uid = 'new-picture'",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!((state.0, state.1), (0, 1));
    assert!(state.2.is_some());
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), edits.cursor());
}

#[test]
fn independent_picture_seeds_share_later_card_and_image_changes() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let b_path = dir.path().join("b.db");
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
    let original =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"same")), 4, "image/png").unwrap();
    let replacement =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"next")), 4, "image/png").unwrap();
    let add_asset = |db: &Db, uid: &str, object: &ImageObject, refs: i64| {
        db.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
            VALUES(?1, ?2, 1, ?3, 'image/png', 4, ?4, 1, 1)",
            params![uid, object.hex(), object.relative_path(), refs]).unwrap();
    };
    for (db, uid, asset) in [(&mut a, "a-card", "a-pic"), (&mut b, "b-card", "b-pic")] {
        add_asset(db, asset, &original, 1);
        db.connection()
            .execute(
                "INSERT INTO item(id, uid, kind, ts, updated_at) VALUES(42, ?1, 3, 1, 1)",
                [uid],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES(?1, ?2, 1)",
                params![uid, asset],
            )
            .unwrap();
        db.start_sync_journal().unwrap();
    }
    let from_a = receive(&a, &a_id, 0);
    let from_b = receive(&b, &b_id, 0);
    let objects = BTreeSet::from([original]);
    a.apply_sync_batch_with_images(in_a, &b_id, &from_b, &objects)
        .unwrap();
    let mut prefix = serde_json::to_value(&from_a).unwrap();
    let changes = prefix["changes"].as_array_mut().unwrap();
    assert_eq!(changes.pop().unwrap()["entity"], "image");
    let prefix: Batch = serde_json::from_value(prefix).unwrap();
    let prefix = authenticate(&a_id, &prefix);
    b.apply_sync_batch_with_images(in_b, &a_id, &prefix, &objects)
        .unwrap();
    let image_only = receive(&a, &a_id, prefix.cursor());
    b.apply_sync_batch_with_images(in_b, &a_id, &image_only, &objects)
        .unwrap();
    b = crate::open_sync_test_db(&b_path).unwrap();
    for (db, uid, asset) in [(&a, "a-card", "a-pic"), (&b, "b-card", "b-pic")] {
        assert_eq!(db.count_items(), 1);
        let card = &db.load_items()[0];
        assert_eq!(
            (card.id, card.uid.as_str(), card.image_uid.as_str()),
            (42, uid, asset)
        );
    }
    a.connection()
        .execute("UPDATE item SET pinned = 1 WHERE uid = 'a-card'", [])
        .unwrap();
    add_asset(&a, "next-pic", &replacement, 0);
    a.connection()
        .execute(
            "UPDATE item_image SET image_uid = 'next-pic' WHERE item_uid = 'a-card'",
            [],
        )
        .unwrap();
    let edited = receive(&a, &a_id, image_only.cursor());
    b.apply_sync_batch_with_images(in_b, &a_id, &edited, &BTreeSet::from([replacement]))
        .unwrap();
    let card = &b.load_items()[0];
    assert!(card.pinned);
    assert_eq!(
        (card.id, card.uid.as_str(), card.image_uid.as_str()),
        (42, "b-card", "next-pic")
    );
    b.delete_ids(&[42]);
    let deleted = receive(&b, &b_id, from_b.cursor());
    a.apply_sync_batch(in_a, &b_id, &deleted).unwrap();
    for db in [&a, &b] {
        assert_eq!(db.count_items(), 0);
        assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
    }
}

#[test]
fn reopening_merges_only_unambiguous_untouched_picture_imports() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("source.db")).unwrap();
    let a_id = sender(&a);
    let object =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"same")), 4, "image/png").unwrap();
    let insert = |db: &Db, uid: &str, asset: &str| {
        db.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
            VALUES(?1, ?2, 1, ?3, 'image/png', 4, 1, 1, 1)",
            params![asset, object.hex(), object.relative_path()]).unwrap();
        db.connection()
            .execute(
                "INSERT INTO item(uid, kind, ts, updated_at) VALUES(?1, 3, 1, 1)",
                [uid],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES(?1, ?2, 1)",
                params![uid, asset],
            )
            .unwrap();
    };
    insert(&a, "remote", "remote-original");
    a.start_sync_journal().unwrap();
    let batch = receive(&a, &a_id, 0);
    for (case, local_count, edited) in [
        ("plain", 1, false),
        ("ambiguous", 2, false),
        ("edited", 1, true),
    ] {
        let path = dir.path().join(format!("{case}.db"));
        let mut b = crate::open_sync_test_db(&path).unwrap();
        let in_b = add_peer(&b, &a_id);
        b.start_sync_journal().unwrap();
        b.apply_sync_batch_with_images(in_b, &a_id, &batch, &BTreeSet::from([object.clone()]))
            .unwrap();
        for n in 0..local_count {
            insert(&b, &format!("local-{n}"), &format!("local-original-{n}"));
        }
        if edited {
            b.connection().execute("INSERT INTO item_note(item_uid, body, updated_at) VALUES('remote', 'keep my note', 1)", []).unwrap();
        }
        assert_eq!(b.count_items(), local_count + 1);
        drop(b);
        let b = crate::open_sync_test_db(&path).unwrap();
        let merged = local_count == 1 && !edited;
        assert_eq!(b.count_items(), local_count + usize::from(!merged));
        assert_eq!(b.sync_pull_cursor(in_b, &a_id).unwrap(), batch.cursor());
        if merged {
            assert_eq!(b.load_items()[0].uid, "local-0");
            let refs: i64 = b
                .connection()
                .query_row(
                    "SELECT ref_count FROM asset WHERE uid = 'remote-original'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(refs, 0);
        }
        if edited {
            assert!(
                b.load_items().iter().any(
                    |card| card.uid == "remote" && card.note.as_deref() == Some("keep my note")
                )
            );
        }
    }
}

#[test]
fn image_snapshot_and_increment_require_verified_bytes_before_committing() {
    use sha2::{Digest, Sha256};
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    let first =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"first")), 5, "image/png").unwrap();
    a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, bytes, ref_count, created_at, updated_at) VALUES('original', ?1, 1, 'local-only', 5, 1, 1, 1)", [first.hex()]).unwrap();
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, ts, updated_at) VALUES('picture', 3, 1, 1);
        INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('picture', 'original', 1);",
        )
        .unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let batch = receive(&a, &a_id, 0);
    assert!(matches!(
        b.apply_sync_batch(target, &a_id, &batch),
        Err(Error::MissingDependency)
    ));
    assert_eq!(b.count_items(), 0);
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), 0);
    let dir = tempfile::tempdir().unwrap();
    let keys = Keys::expand(&[77; 32]).unwrap();
    let store = crate::sync_object::ObjectStore::new(dir.path(), &keys, SyncChunkSize::Mb8);
    let path = dir.path().join(first.relative_path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    store.stage(&b"first"[..], first.bytes, &first.sha).unwrap();
    store.restore(&path, first.bytes, &first.sha).unwrap();
    first.verify(std::fs::File::open(path).unwrap()).unwrap();
    b.apply_sync_batch_with_images(target, &a_id, &batch, &BTreeSet::from([first.clone()]))
        .unwrap();
    let image = |db: &Db| {
        db.connection().query_row("SELECT a.rel_path, a.ref_count FROM item_image i JOIN asset a ON i.image_uid = a.uid WHERE i.item_uid = 'picture'", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).unwrap()
    };
    assert_eq!(image(&b), (first.relative_path(), 1));
    let next =
        ImageObject::new(&format!("{:x}", Sha256::digest(b"second")), 6, "image/png").unwrap();
    a.connection()
        .execute(
            "UPDATE asset SET sha256 = ?1, bytes = 6 WHERE uid = 'original'",
            [next.hex()],
        )
        .unwrap();
    let increment = receive(&a, &a_id, batch.cursor());
    assert!(matches!(
        b.apply_sync_batch(target, &a_id, &increment),
        Err(Error::MissingDependency)
    ));
    assert_eq!(image(&b), (first.relative_path(), 1));
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), batch.cursor());
    assert!(matches!(
        next.verify(&b"first"[..]),
        Err(crate::sync_crypto::Error::Authentication)
    ));
    store.stage(&b"second"[..], next.bytes, &next.sha).unwrap();
    let path = dir.path().join(next.relative_path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    store.restore(&path, next.bytes, &next.sha).unwrap();
    b.apply_sync_batch_with_images(target, &a_id, &increment, &BTreeSet::from([next.clone()]))
        .unwrap();
    assert_eq!(image(&b), (next.relative_path(), 1));
    assert_eq!(
        b.sync_pull_cursor(target, &a_id).unwrap(),
        increment.cursor()
    );
}

#[test]
fn shared_asset_resolution_validates_bytes_and_updates_every_reference() {
    use sha2::{Digest, Sha256};
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&a_dir.path().join("a.db")).unwrap();
    let mut b = crate::open_sync_test_db(&b_dir.path().join("b.db")).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
    let png = |width| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, 1)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        let bytes = out.into_inner();
        let object = ImageObject::new(
            &format!("{:x}", Sha256::digest(&bytes)),
            bytes.len() as u64,
            "image/png",
        )
        .unwrap();
        (object, bytes)
    };
    let (base, _) = png(1);
    let (left, left_bytes) = png(2);
    let (right, right_bytes) = png(3);
    let install = |root: &std::path::Path, path: &str, bytes: &[u8]| {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    };
    a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
        VALUES('shared', ?1, 1, ?2, 'image/png', ?3, 2, 1, 1)", params![base.hex(), base.relative_path(), base.bytes as i64]).unwrap();
    a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('one', 3, 1, 1), ('two', 3, 2, 2);
        INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('one', 'shared', 1), ('two', 'shared', 2);").unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let initial = receive(&a, &a_id, 0);
    b.apply_sync_batch_with_images(in_b, &a_id, &initial, &BTreeSet::from([base]))
        .unwrap();
    let local_path = format!("data/images/{0}/{1}.png", &left.hex()[..2], left.hex());
    install(a_dir.path(), &local_path, &left_bytes);
    install(b_dir.path(), &right.relative_path(), &right_bytes);
    for (db, object, path, width) in [
        (&a, &left, local_path, 2),
        (&b, &right, right.relative_path(), 3),
    ] {
        db.connection().execute("UPDATE asset SET sha256 = ?1, rel_path = ?2, bytes = ?3, width = ?4 WHERE uid = 'shared'",
            params![object.hex(), path, object.bytes as i64, width]).unwrap();
    }
    let divergent = receive(&b, &b_id, 0);
    a.apply_sync_batch_with_images(in_a, &b_id, &divergent, &BTreeSet::from([right.clone()]))
        .unwrap();
    let pick = a.next_sync_conflict(0).unwrap().unwrap();
    assert!(pick.can_resolve && !pick.can_keep_both);
    assert_eq!(pick.remote.as_deref(), Some(right.hex().as_str()));
    assert!(a.blob_in_use(&right.hex()));
    // 对端版本没有业务行，也不能把它的同哈希图片误当成孤儿。
    let loose_path = format!("data/images/{0}/{1}.png", &right.hex()[..2], right.hex());
    install(a_dir.path(), &loose_path, &right_bytes);
    a.sweep_orphans(a_dir.path());
    assert!(a_dir.path().join(loose_path).is_file());
    assert!(
        a.load_items_in(a_dir.path())
            .iter()
            .all(|item| item.sync_conflict)
    );
    install(a_dir.path(), &right.relative_path(), b"damaged");
    assert!(matches!(
        a.resolve_sync_conflict(pick.id, ConflictChoice::Remote),
        Err(Error::MissingDependency)
    ));
    assert_eq!(a.pending_sync_conflicts().unwrap(), 1);
    install(a_dir.path(), &right.relative_path(), &right_bytes);
    a.resolve_sync_conflict(pick.id, ConflictChoice::Remote)
        .unwrap();
    let merged = receive(&a, &a_id, initial.cursor())
        .supported_prefix()
        .unwrap();
    let merged_change = merged.changes().last().unwrap();
    assert_eq!(image_object(merged_change).unwrap(), Some(right.clone()));
    // 对端收到裁决时也重验对象；缺件则连前面的冲突留档一起回滚。
    std::fs::remove_file(b_dir.path().join(right.relative_path())).unwrap();
    let objects = BTreeSet::from([left, right.clone()]);
    assert!(matches!(
        b.apply_sync_batch_with_images(in_b, &a_id, &merged, &objects),
        Err(Error::MissingDependency)
    ));
    assert_eq!(b.sync_pull_cursor(in_b, &a_id).unwrap(), initial.cursor());
    install(b_dir.path(), &right.relative_path(), &right_bytes);
    b.apply_sync_batch_with_images(in_b, &a_id, &merged, &objects)
        .unwrap();
    for (db, dir) in [(&a, &a_dir), (&b, &b_dir)] {
        let items = db.load_items_in(dir.path());
        assert_eq!(items.len(), 2);
        for item in items {
            assert!(!item.sync_conflict);
            assert_eq!(
                std::fs::read(item.image_path.unwrap()).unwrap(),
                right_bytes
            );
        }
        assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        assert_eq!(
            db.connection()
                .query_row(
                    "SELECT ref_count FROM asset WHERE uid = 'shared'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
    }
}

#[test]
fn image_reference_resolution_rejects_bad_bytes_and_converges() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let mut b = crate::open_sync_test_db(&dir.path().join("b.db")).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
    let mut objects = BTreeSet::new();
    let insert_image = |db: &Db, i: u32, uid: &str| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1 + i, 1)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let bytes = bytes.into_inner();
        let sha = format!("{:x}", Sha256::digest(&bytes));
        let object = ImageObject::new(&sha, bytes.len() as u64, "image/png").unwrap();
        let path = dir.path().join(object.relative_path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &bytes).unwrap();
        db.connection().execute(
            "INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at)
             VALUES(?1, ?2, 1, ?3, 'image/png', ?4, 0, 1, 1)",
            params![uid, sha, object.relative_path(), bytes.len() as i64],
        ).unwrap();
        object
    };
    objects.insert(insert_image(&a, 0, "base"));
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, ts, updated_at) VALUES('card', 3, 1, 1);
        INSERT INTO item_image(item_uid, image_uid, updated_at) VALUES('card', 'base', 1);
        UPDATE asset SET ref_count = 1 WHERE uid = 'base';",
        )
        .unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let base = receive(&a, &a_id, 0);
    b.apply_sync_batch_with_images(in_b, &a_id, &base, &objects)
        .unwrap();
    for (i, db, uid) in [(1, &a, "left"), (2, &b, "right")] {
        objects.insert(insert_image(db, i, uid));
        db.connection()
            .execute(
                "UPDATE item_image SET image_uid = ?1 WHERE item_uid = 'card'",
                [uid],
            )
            .unwrap();
        db.connection()
            .execute("UPDATE asset SET ref_count = (uid = ?1)", [uid])
            .unwrap();
    }
    let edit = receive(&a, &a_id, base.cursor());
    b.apply_sync_batch_with_images(in_b, &a_id, &edit, &objects)
        .unwrap();
    let pick = b.next_sync_conflict(0).unwrap().unwrap();
    assert!(pick.can_resolve && !pick.can_keep_both);
    let asset_path = |db: &Db, uid: &str| -> std::path::PathBuf {
        let path: String = db
            .connection()
            .query_row("SELECT rel_path FROM asset WHERE uid = ?1", [uid], |r| {
                r.get(0)
            })
            .unwrap();
        dir.path().join(path)
    };
    let left = asset_path(&a, "left");
    let bytes = std::fs::read(&left).unwrap();
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() ^= 1;
    std::fs::write(&left, bad).unwrap();
    assert!(matches!(
        b.resolve_sync_conflict(pick.id, ConflictChoice::Remote),
        Err(Error::MissingDependency)
    ));
    assert_eq!(
        b.load_items_in(dir.path())[0].image_path.as_ref(),
        Some(&asset_path(&b, "right"))
    );
    assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
    std::fs::write(&left, bytes).unwrap();
    b.resolve_sync_conflict(pick.id, ConflictChoice::Remote)
        .unwrap();
    let result = receive(&b, &b_id, 0).supported_prefix().unwrap();
    a.apply_sync_batch_with_images(in_a, &b_id, &result, &objects)
        .unwrap();
    for db in [&a, &b] {
        assert_eq!(
            db.load_items_in(dir.path())[0].image_path.as_ref(),
            Some(&left)
        );
        assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        let refs = |uid| {
            db.connection()
                .query_row("SELECT ref_count FROM asset WHERE uid = ?1", [uid], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!((refs("base"), refs("left"), refs("right")), (0, 1, 0));
    }
}

#[test]
fn image_card_deletion_keeps_original_and_thumbnail_until_card_is_resolved() {
    for (choice, replace_thumbnail) in [
        (ConflictChoice::Local, false),
        (ConflictChoice::Remote, false),
        (ConflictChoice::Local, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
        let mut b = crate::open_sync_test_db(&dir.path().join("b.db")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        let mut objects = BTreeSet::new();
        for (kind, uid) in [(1, "original"), (2, "thumb")] {
            use sha2::{Digest, Sha256};
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(kind, 1)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let png = png.into_inner();
            let sha = format!("{:x}", Sha256::digest(&png));
            let object = ImageObject::new(&sha, png.len() as u64, "image/png").unwrap();
            let path = dir.path().join(object.relative_path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &png).unwrap();
            a.connection().execute("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, ref_count, created_at, updated_at) VALUES(?1, ?2, ?3, ?4, 'image/png', ?5, 1, 1, 1)", params![uid, sha, kind, object.relative_path(), png.len() as i64]).unwrap();
            objects.insert(object);
        }
        a.connection().execute_batch("INSERT INTO item(uid, kind, ts, updated_at) VALUES('card', 3, 1, 1);
            INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at) VALUES('card', 'original', 'thumb', 1);").unwrap();
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        let base = receive(&a, &a_id, 0);
        b.apply_sync_batch_with_images(in_b, &a_id, &base, &objects)
            .unwrap();
        a.delete_ids(&[a.load_items_in(dir.path())[0].id]);
        b.connection()
            .execute("UPDATE item SET pinned = 1 WHERE uid = 'card'", [])
            .unwrap();
        if replace_thumbnail {
            b.connection()
                .execute_batch(
                    "UPDATE item_image SET thumb_uid = NULL WHERE item_uid = 'card';
                UPDATE asset SET ref_count = 0 WHERE uid = 'thumb';",
                )
                .unwrap();
        }
        let deletion = receive(&a, &a_id, base.cursor());
        // 即使先到的图片墓碑与删卡同批，也不能让待裁决卡失去图片。
        b.apply_sync_batch(in_b, &a_id, &deletion).unwrap();
        let expected_thumb = if replace_thumbnail { "" } else { "thumb" };
        let card = &b.load_items_in(dir.path())[0];
        assert_eq!(
            (&*card.image_uid, &*card.thumb_uid),
            ("original", expected_thumb)
        );
        if replace_thumbnail {
            let refs = b.next_sync_conflict(0).unwrap().unwrap();
            assert_eq!(refs.entity, "image");
            assert!(refs.can_resolve && refs.remote_deleted);
            let card_conflict = b.next_sync_conflict(refs.id).unwrap().unwrap();
            assert!(!card_conflict.can_resolve);
            assert!(matches!(
                b.resolve_sync_conflict(refs.id, ConflictChoice::Remote),
                Err(Error::Unsupported)
            ));
            b.resolve_sync_conflict(refs.id, ConflictChoice::Local)
                .unwrap();
        }
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.picture_card && pick.remote_deleted && pick.can_resolve);
        let keep = matches!(choice, ConflictChoice::Local);
        if keep && !replace_thumbnail {
            let thumb = card.thumb_path.as_ref().unwrap();
            let bytes = std::fs::read(thumb).unwrap();
            std::fs::write(thumb, b"invalid image").unwrap();
            assert!(matches!(
                b.resolve_sync_conflict(pick.id, choice),
                Err(Error::MissingDependency)
            ));
            assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
            std::fs::write(thumb, bytes).unwrap();
        }
        b.resolve_sync_conflict(pick.id, choice).unwrap();
        let result = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch(in_a, &b_id, &result).unwrap();
        for (db, received_delete) in [(&a, false), (&b, true)] {
            let cards = db.load_items_in(dir.path());
            assert_eq!(cards.len(), usize::from(keep));
            assert_eq!(db.trash_cards().unwrap().len(), usize::from(!keep && received_delete));
            if keep {
                assert!(cards[0].pinned);
                assert!(cards[0].image_path.as_ref().unwrap().is_file());
                assert_eq!(
                    cards[0]
                        .thumb_path
                        .as_ref()
                        .is_some_and(|path| path.is_file()),
                    !replace_thumbnail
                );
            }
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(
                db.connection()
                    .query_row("SELECT sum(ref_count) FROM asset", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                if keep || received_delete {
                    2 - i64::from(replace_thumbnail)
                } else {
                    0
                }
            );
        }
    }
}
