#[test]
fn remote_delete_only_marks_existing_card_and_can_restore_from_trash() {
    use super::*;
    let path = std::path::Path::new(":memory:");
    let mut a = crate::open_sync_test_db(path).unwrap();
    let mut b = crate::open_sync_test_db(path).unwrap();
    let sender_id = sender(&a);
    let target = add_peer(&b, &sender_id);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection().execute(
        "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'first', 1, 1)",
        [],
    ).unwrap();
    let first = receive(&a, &sender_id, 0);
    b.apply_sync_batch(target, &sender_id, &first).unwrap();
    a.connection().execute("DELETE FROM item WHERE uid = 'card'", []).unwrap();
    // A standalone tombstone has no matching local item.
    a.connection().execute(
        "INSERT INTO sync_change(change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
         SELECT ?1 || ':' || (MAX(seq) + 1), ?1, MAX(seq) + 1, 'item', 'unknown', 'del', 1, 1, 'null'
         FROM sync_change",
        [&sender_id],
    ).unwrap();
    let deletion = receive(&a, &sender_id, first.cursor());
    b.apply_sync_batch(target, &sender_id, &deletion).unwrap();
    let count: i64 = b.connection().query_row("SELECT COUNT(*) FROM item", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
    let cards = b.trash_cards().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "first");
    assert!(b.finish_trash_items(&[(cards[0].id, cards[0].revision)], true).unwrap());
    assert_eq!(text(&b), "first");
}

use super::*;
use clip_core::model::{Kind, content_hash};

fn direct_card_db() -> Db {
    let mut db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let hash = content_hash(Kind::Text, "original") as i64;
    db.connection().execute("INSERT INTO item(uid,kind,text,content_hash,ts,updated_at) VALUES('card',0,'original',?1,1,1)", [hash]).unwrap();
    db.start_sync_journal().unwrap();
    db
}

fn direct_card(uid: &str, body: &str, rev: i64) -> SentCard {
    SentCard {
        uid: uid.into(),
        kind: 0,
        text: body.into(),
        content_hash: Some(content_hash(Kind::Text, body) as i64),
        rev: Some(rev),
        source: Some("Test editor".into()),
        paste_count: Some(3),
    }
}

#[test]
fn manual_card_same_uid_and_revision_does_not_replace_text() {
    let mut db = direct_card_db();
    assert_eq!(
        db.receive_sent_cards("peer", vec![direct_card("card", "unexpected", 1)])
            .unwrap()
            .uids,
        Vec::<String>::new()
    );
    assert_eq!(text(&db), "original");
    assert_eq!(db.count_items(), 1);
}

#[test]
fn manual_card_newer_conflict_preserves_both_texts_until_resolution() {
    let mut db = direct_card_db();
    for first in [true, false] {
        let received = db
            .receive_sent_cards("peer", vec![direct_card("card", "remote edit", 2)])
            .unwrap();
        assert!(received.uids.is_empty());
        assert_eq!(received.refresh, first);
    }
    assert_eq!(text(&db), "original");
    assert_eq!(db.count_items(), 1);
    let (id, count): (i64, i64) = db
        .connection()
        .query_row("SELECT min(id), count(*) FROM sync_conflict", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(count, 1);
    db.resolve_sync_conflict(id, ConflictChoice::Remote)
        .unwrap();
    assert_eq!(text(&db), "remote edit");
}

#[test]
fn manual_card_ticket_candidates_follow_committed_dedup_outcomes() {
    let mut db = direct_card_db();
    let alias = || {
        let mut card = direct_card("other-card", "original", 1);
        card.source = None;
        card.paste_count = None;
        card
    };
    // 旧版跳过，首次登记别名即使不改元数据也要出票。
    let received = db
        .receive_sent_cards("peer", vec![direct_card("card", "unexpected", 1), alias()])
        .unwrap();
    assert_eq!(received.uids, ["card"]);
    assert!(db.receive_sent_cards("peer", vec![alias()]).unwrap().uids.is_empty());

    let received = db
        .receive_sent_cards("peer", vec![direct_card("card", "original", 2)])
        .unwrap();
    assert_eq!(received.uids, ["card"]);
    let (_, rev, _, _) = records::text_card_revision(db.connection(), "card")
        .unwrap()
        .unwrap();
    assert_eq!(rev, 2);
    assert!(db.receive_sent_cards("peer", vec![direct_card("card", "original", 2)])
        .unwrap().uids.is_empty());
}

#[test]
fn manual_card_rollback_leaves_no_ticket_candidates_or_alias() {
    let mut db = direct_card_db();
    let mut invalid = direct_card("invalid-card", "other", 1);
    invalid.kind = 3;
    assert!(matches!(
        db.receive_sent_cards("peer", vec![direct_card("other-card", "original", 1), invalid]),
        Err(Error::Invalid)
    ));
    // 重试仍是第一次提交，回传可查到的本地 UID。
    let received = db
        .receive_sent_cards("peer", vec![direct_card("other-card", "original", 1)])
        .unwrap();
    assert_eq!(received.uids, ["card"]);
}

#[test]
fn manual_card_equal_content_merges_alias_and_paste_count() {
    let mut db = direct_card_db();
    db.receive_sent_cards("peer", vec![direct_card("other-card", "original", 1)])
        .unwrap();
    assert_eq!(db.count_items(), 1);
    let alias: String = db
        .connection()
        .query_row(
            "SELECT local_uid FROM sync_card_alias WHERE remote_uid='other-card'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(alias, "card");
    let (count, source): (i64, String) = db
        .connection()
        .query_row(
            "SELECT i.paste_count, s.name FROM item i JOIN source_app s ON s.id=i.source_app_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((count, source.as_str()), (3, "Test editor"));
}

#[test]
fn same_picture_label_with_different_asset_sha_stays_separate() {
    use sha2::{Digest, Sha256};
    let mut a = direct_card_db();
    let mut b = direct_card_db();
    let mut images = BTreeSet::new();
    for (db, uid, bytes) in [
        (&mut a, "remote-photo", b"one"),
        (&mut b, "local-photo", b"two"),
    ] {
        let asset = format!("{uid}-asset");
        let object =
            ImageObject::new(&format!("{:x}", Sha256::digest(bytes)), 3, "image/png").unwrap();
        db.connection().execute("INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,ref_count,created_at,updated_at)
            VALUES(?1,?2,1,?3,'image/png',3,1,1,1)", params![asset, object.hex(), object.relative_path()]).unwrap();
        db.connection()
            .execute(
                "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES(?1,3,'photo',1,1)",
                [uid],
            )
            .unwrap();
        db.connection()
            .execute(
                "INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES(?1,?2,1)",
                params![uid, asset],
            )
            .unwrap();
        images.insert(object);
    }
    let peer = sender(&a);
    let target = add_peer(&b, &peer);
    b.apply_sync_batch_with_images(target, &peer, &receive(&a, &peer, 0), &images)
        .unwrap();
    let pictures: i64 = b
        .connection()
        .query_row(
            "SELECT count(*) FROM item WHERE kind = 3 AND deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pictures, 2);
}

#[test]
fn independent_text_cards_keep_local_ids_and_share_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let b_path = dir.path().join("b.db");
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let a_id = sender(&a);
    let b_id = sender(&b);
    let at_a = add_peer(&a, &b_id);
    let at_b = add_peer(&b, &a_id);
    for (db, uid) in [(&mut a, "a-card"), (&mut b, "b-card")] {
        db.connection()
            .execute(
                "INSERT INTO item(id, uid, kind, text, ts, updated_at)
            VALUES(42, ?1, 0, 'original', 1, 1)",
                [uid],
            )
            .unwrap();
        db.start_sync_journal().unwrap();
    }
    let first_a = receive(&a, &a_id, 0);
    let first_b = receive(&b, &b_id, 0);
    // A 先编辑，B 仍可通过已发布首版找到 A 原来对应的那张卡。
    a.connection()
        .execute(
            "UPDATE item SET text='edited by A', rev=rev+1 WHERE id=42",
            [],
        )
        .unwrap();
    assert_eq!(
        a.apply_sync_batch(at_a, &b_id, &first_b).unwrap().conflicts,
        0
    );
    assert_eq!(
        b.apply_sync_batch(at_b, &a_id, &first_a).unwrap().conflicts,
        0
    );
    drop(b);
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let after_a = first_a.changes().last().unwrap().seq;
    let after_b = first_b.changes().last().unwrap().seq;
    let edit_a = receive(&a, &a_id, after_a);
    assert_eq!(
        b.apply_sync_batch(at_b, &a_id, &edit_a).unwrap().conflicts,
        0
    );
    let card = |db: &Db| {
        db.connection()
            .query_row(
                "SELECT count(*), id, uid, text FROM item WHERE deleted_at IS NULL",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .unwrap()
    };
    assert_eq!(card(&b), (1, 42, "b-card".into(), "edited by A".into()));
    b.connection()
        .execute(
            "UPDATE item SET text='edited by B', rev=rev+1 WHERE id=42",
            [],
        )
        .unwrap();
    let edit_b = receive(&b, &b_id, after_b);
    assert_eq!(
        a.apply_sync_batch(at_a, &b_id, &edit_b).unwrap().conflicts,
        0
    );
    assert_eq!(card(&a), (1, 42, "a-card".into(), "edited by B".into()));

    a.connection()
        .execute(
            "UPDATE item SET text='A concurrent', rev=rev+1 WHERE id=42",
            [],
        )
        .unwrap();
    b.connection()
        .execute(
            "UPDATE item SET text='B concurrent', rev=rev+1 WHERE id=42",
            [],
        )
        .unwrap();
    let edit_a_second = receive(&a, &a_id, edit_a.changes().last().unwrap().seq);
    let edit_b_second = receive(&b, &b_id, edit_b.changes().last().unwrap().seq);
    assert_eq!(
        a.apply_sync_batch(at_a, &b_id, &edit_b_second)
            .unwrap()
            .conflicts,
        1
    );
    assert_eq!(
        b.apply_sync_batch(at_b, &a_id, &edit_a_second)
            .unwrap()
            .conflicts,
        1
    );
    let conflict = a.next_sync_conflict(0).unwrap().unwrap();
    assert!(conflict.can_resolve);
    a.resolve_sync_conflict(conflict.id, ConflictChoice::Remote)
        .unwrap();
    let resolution = receive(&a, &a_id, edit_a_second.changes().last().unwrap().seq);
    b.apply_sync_batch(at_b, &a_id, &resolution).unwrap();
    assert_eq!(card(&a).3, "B concurrent");
    assert_eq!(card(&b).3, "B concurrent");
    assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
}

#[test]
fn notes_scope_keeps_local_metadata_out_of_text_batches_and_resumes_new_edits() {
    let dir = tempfile::tempdir().unwrap();
    let a_path = dir.path().join("a.db");
    let mut a = crate::open_sync_test_db(&a_path).unwrap();
    let mut b = crate::open_sync_test_db(&dir.path().join("b.db")).unwrap();
    let a_id = sender(&a);
    let b_target = add_peer(&b, &a_id);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'public-cat', 'Public', 1, 1);
        INSERT INTO item(id, uid, kind, text, ts, category_id, updated_at) VALUES(1, 'card', 0, 'first', 1, 1, 1);") .unwrap();
    a.set_note("card", "public note");
    let first = receive(&a, &a_id, 0);
    b.apply_sync_batch(b_target, &a_id, &first).unwrap();

    a.set_notes_scope(false).unwrap();
    b.set_notes_scope(false).unwrap();
    drop(a);
    let mut a = crate::open_sync_test_db(&a_path).unwrap();
    a.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(2, 'private-cat', 'Private', 2, 2);
        UPDATE category SET name = 'Private rename' WHERE id = 1;
        UPDATE item SET category_id = 2 WHERE uid = 'card';") .unwrap();
    assert!(
        Batch::read(&a, first.cursor(), SyncChunkSize::Mb20)
            .unwrap()
            .is_none()
    );
    a.set_note("card", "private note");
    a.connection()
        .execute("UPDATE item SET text = 'second' WHERE uid = 'card'", [])
        .unwrap();
    let off = receive(&a, &a_id, first.cursor());
    assert_eq!(off.changes().len(), 1);
    assert_eq!(off.changes()[0].entity, "item");
    assert!(!off.changes()[0].payload.contains("private-cat"));
    b.apply_sync_batch(b_target, &a_id, &off).unwrap();
    assert_eq!(text(&b), "second");
    assert_eq!(
        b.connection()
            .query_row(
                "SELECT body FROM item_note WHERE item_uid = 'card'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "public note"
    );
    assert_eq!(b.sync_pull_cursor(b_target, &a_id).unwrap(), off.cursor());

    a.set_notes_scope(true).unwrap();
    assert!(
        Batch::read(&a, off.cursor(), SyncChunkSize::Mb20)
            .unwrap()
            .is_none()
    );
    a.connection()
        .execute_batch(
            "UPDATE category SET color = 3 WHERE id = 1;
        UPDATE item SET text = 'third' WHERE uid = 'card';",
        )
        .unwrap();
    a.set_note("card", "new note");
    let on = receive(&a, &a_id, off.cursor());
    b.apply_sync_batch(b_target, &a_id, &on).unwrap();
    let view = |db: &Db| {
        db.connection()
            .query_row(
                "SELECT c.name, n.body FROM item i JOIN category c ON c.id = i.category_id
            JOIN item_note n ON n.item_uid = i.uid WHERE i.uid = 'card'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(view(&b), ("Public".into(), "new note".into()));
    assert_eq!(view(&a), ("Private".into(), "new note".into()));
    a.set_category(&[1], Some(1));
    a.set_category(&[1], None);
    let unassigned = receive(&a, &a_id, on.cursor());
    b.apply_sync_batch(b_target, &a_id, &unassigned).unwrap();
    assert!(
        b.connection()
            .query_row(
                "SELECT category_id IS NULL FROM item WHERE uid = 'card'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
    );
}

#[test]
fn notes_scope_does_not_publish_private_metadata_in_first_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    for reopen_before_seed in [false, true] {
        let mut db =
            crate::open_sync_test_db(&dir.path().join(format!("{reopen_before_seed}.db"))).unwrap();
        db.set_notes_scope(false).unwrap();
        db.connection().execute_batch("INSERT INTO category(id, uid, name, created_at, updated_at) VALUES(1, 'private-cat', 'Private', 1, 1);
            INSERT INTO item(uid, kind, text, ts, category_id, updated_at) VALUES('card', 0, 'body', 1, 1, 1);").unwrap();
        db.set_note("card", "private note");
        if reopen_before_seed {
            db.set_notes_scope(true).unwrap();
        }
        db.start_sync_journal().unwrap();
        let first = receive(&db, &sender(&db), 0);
        assert_eq!(first.changes().len(), 1);
        let payload: serde_json::Value = serde_json::from_str(&first.changes()[0].payload).unwrap();
        assert_eq!(payload["text"], "body");
        assert!(payload["category_uid"].is_null());
    }
}

#[test]
fn concurrent_paste_counts_converge_without_a_card_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let mut b = crate::open_sync_test_db(&dir.path().join("b.db")).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let a_target = add_peer(&a, &b_id);
    let b_target = add_peer(&b, &a_id);
    a.connection().execute("INSERT INTO item(uid, kind, text, preview, text_len, content_hash, ts, updated_at) VALUES('card',0,'text','text',4,42,1,1)", []).unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let initial = receive(&a, &a_id, 0);
    b.apply_sync_batch(b_target, &a_id, &initial).unwrap();
    a.connection()
        .execute(
            "UPDATE item SET paste_count = 3, last_pasted_at = 10 WHERE uid = 'card'",
            [],
        )
        .unwrap();
    let card_id: i64 = b
        .connection()
        .query_row("SELECT id FROM item WHERE uid = 'card'", [], |r| r.get(0))
        .unwrap();
    for _ in 0..7 {
        b.bump_paste(card_id as u64, true, 20).unwrap();
    }
    let a_update = receive(&a, &a_id, initial.changes().last().unwrap().seq);
    let b_update = receive(&b, &b_id, 0);
    assert_eq!(a_update.changes().len(), 1);
    assert_eq!(a_update.changes()[0].entity, "paste");
    assert_eq!(
        b_update
            .changes()
            .iter()
            .filter(|change| change.entity == "item")
            .count(),
        1,
        "only the forwarded original card, not local promotions"
    );
    assert_eq!(
        b.apply_sync_batch(b_target, &a_id, &a_update)
            .unwrap()
            .conflicts,
        0
    );
    assert_eq!(
        a.apply_sync_batch(a_target, &b_id, &b_update)
            .unwrap()
            .conflicts,
        0
    );
    for (db, when) in [(&a, 10), (&b, 20)] {
        let stats = db
            .connection()
            .query_row(
                "SELECT paste_count, last_pasted_at, text FROM item WHERE uid = 'card'",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(stats, (7, when, "text".into()));
    }
}

#[test]
fn pins_scope_omits_private_snapshot_and_resumes_only_new_changes() {
    let dir = tempfile::tempdir().unwrap();
    let a_path = dir.path().join("a.db");
    let mut a = crate::open_sync_test_db(&a_path).unwrap();
    let mut b = crate::open_sync_test_db(&dir.path().join("b.db")).unwrap();
    let a_id = sender(&a);
    let target = add_peer(&b, &a_id);
    a.set_pins_scope(false).unwrap();
    a.connection().execute_batch("INSERT INTO item(id, uid, kind, text, ts, updated_at, pinned) VALUES(1, 'card', 0, 'base', 1, 1, 1);
        INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);").unwrap();
    drop(a);
    a = crate::open_sync_test_db(&a_path).unwrap();
    a.set_pins_scope(true).unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    b.set_pins_scope(false).unwrap();
    let state = |db: &Db| {
        db.connection().query_row("SELECT pinned, EXISTS(SELECT 1 FROM item_top WHERE item_uid = 'card' AND deleted_at IS NULL) FROM item WHERE uid = 'card'", [], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))).unwrap()
    };
    let first = receive(&a, &a_id, 0);
    assert_eq!(first.changes().len(), 1);
    b.apply_sync_batch(target, &a_id, &first).unwrap();
    assert_eq!(state(&a), (true, true));
    assert_eq!(state(&b), (false, false));
    a.set_pins_scope(false).unwrap();
    a.connection()
        .execute_batch(
            "UPDATE item SET pinned = 0; DELETE FROM item_top;
        UPDATE item SET pinned = 1;
        INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 2, 2);",
        )
        .unwrap();
    assert!(
        Batch::read(&a, first.cursor(), SyncChunkSize::Mb20)
            .unwrap()
            .is_none()
    );
    b.connection()
        .execute("UPDATE item SET pinned = 1", [])
        .unwrap();
    a.connection()
        .execute("UPDATE item SET text = 'off'", [])
        .unwrap();
    let off = receive(&a, &a_id, first.cursor());
    b.apply_sync_batch(target, &a_id, &off).unwrap();
    assert_eq!(state(&b), (true, false));
    assert_eq!(text(&b), "off");
    a.set_pins_scope(true).unwrap();
    a.connection()
        .execute_batch("DELETE FROM item_top; UPDATE item SET text = 'on';")
        .unwrap();
    let on = receive(&a, &a_id, off.cursor());
    assert_eq!(on.changes().len(), 1);
    b.apply_sync_batch(target, &a_id, &on).unwrap();
    assert_eq!(state(&b), (true, false));
    b.connection()
        .execute("UPDATE item SET pinned = 0", [])
        .unwrap();
    a.connection()
        .execute_batch(
            "UPDATE item SET pinned = 0; UPDATE item SET pinned = 1;
        INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 3, 3);",
        )
        .unwrap();
    let next = receive(&a, &a_id, on.cursor());
    b.apply_sync_batch(target, &a_id, &next).unwrap();
    assert_eq!(state(&b), (true, true));
    assert_eq!(b.sync_pull_cursor(target, &a_id).unwrap(), next.cursor());
}
