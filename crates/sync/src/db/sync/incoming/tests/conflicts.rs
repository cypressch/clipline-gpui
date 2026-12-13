use super::*;

#[test]
fn settings_sync_merges_independent_fields_and_resolves_same_field_conflict() {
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
    let mut left = defaults.clone();
    left.theme = "linen".into();
    left.hotkey_clip = "Ctrl+F8".into();
    a.journal_settings(&defaults, &left, true).unwrap();
    a.journal_settings(&defaults, &left, true).unwrap();
    let first = receive(&a, &a_id, 0);
    assert_eq!(first.changes().len(), 1);
    b.apply_sync_batch(b_target, &a_id, &first).unwrap();
    let mut right = defaults.clone();
    right.hotkey_clip = "Ctrl+F9".into();
    // 保存本机其他偏好时，不覆盖尚未生效的同步主题。
    let mut unrelated = right.clone();
    unrelated.radius_scale = 120;
    b.journal_settings(&right, &unrelated, false).unwrap();
    b.overlay_sync_settings(&mut right).unwrap();
    assert_eq!((right.theme.as_str(), right.radius_scale), ("linen", 120));
    assert_eq!(right.hotkey_clip, "Ctrl+F9");
    let mut a_edit = left.clone();
    a_edit.theme = "graphite".into();
    let mut b_edit = right.clone();
    b_edit.theme = "silver".into();
    a.journal_settings(&left, &a_edit, false).unwrap();
    b.journal_settings(&right, &b_edit, false).unwrap();
    let b_changes = receive(&b, &b_id, 0);
    assert_eq!(
        a.apply_sync_batch(a_target, &b_id, &b_changes)
            .unwrap()
            .conflicts,
        1
    );
    let entry = a.next_sync_conflict(0).unwrap().unwrap();
    assert!(entry.can_resolve);
    assert_eq!(entry.local.as_deref(), Some("theme: \"graphite\""));
    assert_eq!(entry.remote.as_deref(), Some("theme: \"silver\""));
    a.resolve_sync_conflict(entry.id, ConflictChoice::Remote)
        .unwrap();
    let resolved = receive(&a, &a_id, first.cursor());
    assert_eq!(
        b.apply_sync_batch(b_target, &a_id, &resolved)
            .unwrap()
            .conflicts,
        1
    );
    drop(b);
    let b = crate::open_sync_test_db(&b_path).unwrap();
    for (db, mut local, hotkey) in [(&a, left, "Ctrl+F8"), (&b, right, "Ctrl+F9")] {
        db.overlay_sync_settings(&mut local).unwrap();
        assert_eq!((local.theme.as_str(), local.radius_scale), ("silver", 120));
        assert_eq!(local.hotkey_clip, hotkey);
        assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
    }
}

#[test]
fn two_databases_apply_snapshot_increment_conflict_and_forwarded_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = crate::open_sync_test_db(&dir.path().join("a.db")).unwrap();
    let b_path = dir.path().join("b.db");
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let a_target = add_peer(&a, &b_id);
    let b_target = add_peer(&b, &a_id);
    a.connection().execute_batch("INSERT INTO category(uid, name, created_at, updated_at) VALUES('cat', 'work', 1, 1);
        INSERT INTO item(uid, kind, text, ts, pinned, category_id, updated_at) VALUES('card', 0, 'first', 1, 1, 1, 1);
        INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'note', 1);
        INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);").unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let first = receive(&a, &a_id, 0);
    assert!(matches!(
        b.apply_sync_batch(b_target, &b_id, &first),
        Err(Error::Invalid)
    ));
    a.connection()
        .execute(
            "UPDATE item SET text = 'second', paste_count = 4 WHERE uid = 'card'",
            [],
        )
        .unwrap();
    let next = receive(&a, &a_id, first.cursor());
    let interrupted = walk_logs(
        0,
        next.cursor(),
        |cursor| {
            if cursor == 0 {
                Ok(authenticate(&a_id, &first))
            } else {
                Err(LogError::Dav(DavError::Transport))
            }
        },
        |batch| {
            assert_eq!(
                b.apply_sync_batch(b_target, &a_id, batch)
                    .map_err(LogError::Apply)?,
                Applied {
                    changed: 4,
                    conflicts: 0
                }
            );
            Ok(())
        },
    );
    assert!(matches!(
        interrupted,
        Err(LogError::Dav(DavError::Transport))
    ));
    assert_eq!(text(&b), "first");
    assert_eq!(b.connection().query_row("SELECT c.uid, n.body, t.topped_at, i.pinned FROM item i JOIN category c ON c.id = i.category_id JOIN item_note n ON i.uid = n.item_uid JOIN item_top t ON i.uid = t.item_uid", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))).unwrap(), ("cat".into(), "note".into(), 1, 1));
    let forwarded = receive(&b, &b_id, 0);
    assert_eq!(
        forwarded
            .changes()
            .iter()
            .map(|c| &c.change_id)
            .collect::<Vec<_>>(),
        first
            .changes()
            .iter()
            .map(|c| &c.change_id)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        a.apply_sync_batch(a_target, &b_id, &forwarded).unwrap(),
        Applied::default()
    );
    drop(b);
    let mut b = crate::open_sync_test_db(&b_path).unwrap();
    let after = b.sync_pull_cursor(b_target, &a_id).unwrap();
    assert_eq!(after, first.cursor());
    assert!(matches!(
        b.apply_sync_batch(b_target, &a_id, &first),
        Err(Error::Stale)
    ));
    assert_eq!(
        walk_logs(
            after,
            next.cursor(),
            |cursor| {
                assert_eq!(cursor, first.cursor());
                Ok(receive(&a, &a_id, cursor))
            },
            |batch| {
                assert_eq!(
                    b.apply_sync_batch(b_target, &a_id, batch)
                        .map_err(LogError::Apply)?
                        .changed,
                    1
                );
                Ok(())
            }
        )
        .unwrap(),
        next.cursor()
    );
    assert_eq!(text(&b), "second");
    // 先应用一个无分叉的删除，确认只留墓碑，不牵动其它卡片。
    a.connection()
        .execute("DELETE FROM item_top WHERE item_uid = 'card'", [])
        .unwrap();
    let untop = receive(&a, &a_id, next.cursor());
    assert_eq!(
        b.apply_sync_batch(b_target, &a_id, &untop).unwrap().changed,
        1
    );
    let tombstone: bool = b
        .connection()
        .query_row(
            "SELECT deleted_at IS NOT NULL FROM item_top WHERE item_uid = 'card'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(tombstone);
    assert_eq!(text(&b), "second");
    b.connection()
        .execute("UPDATE item SET text = 'local' WHERE uid = 'card'", [])
        .unwrap();
    a.connection()
        .execute("DELETE FROM item WHERE uid = 'card'", [])
        .unwrap();
    let deletion = receive(&a, &a_id, untop.cursor());
    assert_eq!(
        b.apply_sync_batch(b_target, &a_id, &deletion).unwrap(),
        Applied {
            changed: 0,
            conflicts: 1
        }
    );
    assert_eq!(text(&b), "local");
    let preview = b.next_sync_conflict(0).unwrap().unwrap();
    assert_eq!(preview.local.as_deref(), Some("local"));
    assert!(!preview.local_deleted);
    assert!(preview.remote_deleted);
    assert!(b.next_sync_conflict(preview.id).unwrap().is_none());
    assert_eq!(b.conflict_rows(None).unwrap(), vec![(preview.id, "item".into())]);
    assert_eq!(b.conflict_rows(Some("card")).unwrap(), b.conflict_rows(None).unwrap());
    assert!(b.conflict_rows(Some("unrelated")).unwrap().is_empty());
    assert!(b.conflict_review(preview.id + 1).unwrap().is_none());
    assert_eq!(b.conflict_review(preview.id).unwrap().unwrap().local, preview.local);
    assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
    assert_eq!(
        b.sync_pull_cursor(b_target, &a_id).unwrap(),
        deletion.cursor()
    );
}

#[test]
fn conflict_review_reads_bounded_remote_text_without_resolving() {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let a_id = sender(&a);
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    let target = add_peer(&b, &a_id);
    a.connection()
        .execute(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)",
            [],
        )
        .unwrap();
    let batch = receive(&a, &a_id, 0);
    b.apply_sync_batch(target, &a_id, &batch).unwrap();
    b.connection()
        .execute("UPDATE item SET text = 'local' WHERE uid = 'card'", [])
        .unwrap();
    a.connection()
        .execute(
            "UPDATE item SET text = ?1 WHERE uid = 'card'",
            ["对".repeat(600)],
        )
        .unwrap();
    let next = receive(&a, &a_id, batch.cursor());
    b.apply_sync_batch(target, &a_id, &next).unwrap();
    let preview = b.next_sync_conflict(0).unwrap().unwrap();
    assert_eq!(preview.entity, "item");
    assert_eq!(preview.local.as_deref(), Some("local"));
    assert_eq!(preview.remote.unwrap(), "对".repeat(321));
    assert!(!preview.remote_deleted);
    assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
    assert_eq!(b.next_sync_conflict(0).unwrap().unwrap().id, preview.id);
}

fn conflicting_text() -> (Db, Db, String, String, i64, i64, Batch) {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection()
        .execute(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)",
            [],
        )
        .unwrap();
    let base = receive(&a, &a_id, 0);
    b.apply_sync_batch(in_b, &a_id, &base).unwrap();
    a.connection()
        .execute("UPDATE item SET text = 'left' WHERE uid = 'card'", [])
        .unwrap();
    b.connection()
        .execute("UPDATE item SET text = 'right' WHERE uid = 'card'", [])
        .unwrap();
    let left = receive(&a, &a_id, base.cursor());
    b.apply_sync_batch(in_b, &a_id, &left).unwrap();
    (a, b, a_id, b_id, in_a, in_b, left)
}

#[test]
fn stale_conflict_review_cannot_overwrite_a_newer_edit() {
    let (_, mut b, _, _, _, _, _) = conflicting_text();
    let pick = b.next_sync_conflict(0).unwrap().unwrap();
    assert!(pick.can_resolve);
    b.connection()
        .execute("UPDATE item SET text = 'newer' WHERE uid = 'card'", [])
        .unwrap();
    assert!(matches!(
        b.resolve_sync_conflict(pick.id, ConflictChoice::Local),
        Err(Error::Stale)
    ));
    assert_eq!(text(&b), "newer");
    assert_eq!(b.pending_sync_conflicts().unwrap(), 1);
    assert!(!b.next_sync_conflict(0).unwrap().unwrap().can_resolve);
}

#[test]
fn card_deletion_and_edit_can_converge_to_either_version() {
    for choice in [ConflictChoice::Local, ConflictChoice::Remote] {
        let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection()
            .execute(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1)",
                [],
            )
            .unwrap();
        let base = receive(&a, &a_id, 0);
        b.apply_sync_batch(in_b, &a_id, &base).unwrap();
        a.connection()
            .execute("DELETE FROM item WHERE uid = 'card'", [])
            .unwrap();
        b.connection()
            .execute("UPDATE item SET text = 'kept' WHERE uid = 'card'", [])
            .unwrap();
        let deletion = receive(&a, &a_id, base.cursor());
        b.apply_sync_batch(in_b, &a_id, &deletion).unwrap();
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.remote_deleted && pick.can_resolve && !pick.can_keep_both);
        if matches!(choice, ConflictChoice::Remote) {
            b.connection().execute("INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at) VALUES ('note', 'card', 1, 2, '{}', '{}', 1)", []).unwrap();
            assert!(b.next_sync_conflict(0).unwrap().unwrap().child_conflict);
            assert!(matches!(
                b.resolve_sync_conflict(pick.id, choice),
                Err(Error::Stale)
            ));
            assert_eq!(text(&b), "kept");
            b.connection()
                .execute(
                    "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
                    [],
                )
                .unwrap();
        }
        b.resolve_sync_conflict(pick.id, choice).unwrap();
        let resolved = receive(&b, &b_id, 0);
        let keep = matches!(choice, ConflictChoice::Local);
        if !keep {
            a.connection().execute("INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at) VALUES ('note', 'card', 1, 2, '{}', '{}', 1)", []).unwrap();
            assert!(matches!(
                a.apply_sync_batch(in_a, &b_id, &resolved),
                Err(Error::MissingDependency)
            ));
            assert_eq!(a.sync_pull_cursor(in_a, &b_id).unwrap(), 0);
            a.connection()
                .execute(
                    "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
                    [],
                )
                .unwrap();
        }
        a.apply_sync_batch(in_a, &b_id, &resolved).unwrap();
        for db in [&a, &b] {
            assert_eq!(db.count_items(), usize::from(keep));
            if keep {
                assert_eq!(text(db), "kept");
            }
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        }
    }
}

#[test]
fn text_resolution_round_trip() {
    for (choice, expected) in [
        (ConflictChoice::Local, "right"),
        (ConflictChoice::Remote, "left"),
    ] {
        let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
        let preview = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(b.load_items()[0].sync_conflict);
        b.resolve_sync_conflict(preview.id, choice).unwrap();
        assert!(!b.load_items()[0].sync_conflict);
        assert_eq!(text(&b), expected);
        assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
        assert!(matches!(
            b.resolve_sync_conflict(preview.id, choice),
            Err(Error::Stale)
        ));
        // B 的日志先带自己的分支，再带裁决；A 无须预先见过 B 的分支。
        let resolution = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
        assert!(!a.load_items()[0].sync_conflict);
        assert_eq!(text(&a), expected);
        assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
        // 转发回裁决者不重开冲突，后续普通编辑仍沿着裁决后的版本推进。
        let echo = receive(&a, &a_id, left.cursor());
        assert_eq!(
            b.apply_sync_batch(in_b, &a_id, &echo).unwrap(),
            Applied::default()
        );
        a.connection()
            .execute("UPDATE item SET text = 'after' WHERE uid = 'card'", [])
            .unwrap();
        let next = receive(&a, &a_id, echo.cursor());
        b.apply_sync_batch(in_b, &a_id, &next).unwrap();
        assert_eq!(text(&b), "after");
        assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
    }
}

#[test]
fn concurrent_resolutions_of_the_same_pair_converge() {
    for choice in [ConflictChoice::Remote, ConflictChoice::Local] {
        let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
        let right = receive(&b, &b_id, 0);
        a.apply_sync_batch(in_a, &b_id, &right).unwrap();
        for (db, choice) in [(&mut a, ConflictChoice::Local), (&mut b, choice)] {
            let pick = db.next_sync_conflict(0).unwrap().unwrap();
            db.resolve_sync_conflict(pick.id, choice).unwrap();
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
        }
        let from_a = receive(&a, &a_id, left.cursor());
        let from_b = receive(&b, &b_id, right.cursor());
        let local = from_b.changes().last().unwrap();
        let remote = from_a.changes().last().unwrap();
        let expected =
            if remote.change_id > local.change_id || matches!(choice, ConflictChoice::Remote) {
                "left"
            } else {
                "right"
            };

        // 模拟旧版已经把两条裁决记成冲突，并推进了拉取游标。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        b.connection()
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        let legacy = crate::open_sync_test_db(&path).unwrap();
        legacy.connection().execute(
            "INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
             VALUES ('item', 'card', ?1, ?2, json_object('change_id', ?3), ?4, 1)",
            params![local.rev, remote.rev, local.change_id, serde_json::to_string(remote).unwrap()],
        ).unwrap();
        legacy
            .connection()
            .execute(
                "UPDATE sync_cursor SET pull_seq = ?1, remote_change_id = ?2 WHERE device_row = ?3",
                params![from_a.cursor(), remote.change_id, in_b],
            )
            .unwrap();
        drop(legacy);
        let mut legacy = crate::open_sync_test_db(&path).unwrap();
        assert_eq!(legacy.pending_sync_conflicts().unwrap(), 0);
        assert_eq!(text(&legacy), expected);
        assert_eq!(
            legacy.sync_pull_cursor(in_b, &a_id).unwrap(),
            from_a.cursor()
        );

        a.apply_sync_batch(in_a, &b_id, &from_b).unwrap();
        b.apply_sync_batch(in_b, &a_id, &from_a).unwrap();
        for db in [&a, &b] {
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(text(db), expected);
        }
        a.connection()
            .execute(
                "UPDATE item SET text = 'edited on A' WHERE uid = 'card'",
                [],
            )
            .unwrap();
        let next = receive(&a, &a_id, from_a.cursor());
        for receiver in [&mut b, &mut legacy] {
            receiver.apply_sync_batch(in_b, &a_id, &next).unwrap();
            assert_eq!(text(receiver), "edited on A");
            assert_eq!(receiver.pending_sync_conflicts().unwrap(), 0);
            assert!(!receiver.load_items()[0].sync_conflict);
        }
        b.connection()
            .execute(
                "UPDATE item SET text = 'edited on B' WHERE uid = 'card'",
                [],
            )
            .unwrap();
        let next = receive(&b, &b_id, from_b.cursor());
        a.apply_sync_batch(in_a, &b_id, &next).unwrap();
        assert_eq!(text(&a), "edited on B");
        assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
    }
}

#[test]
fn delayed_card_resolution_keeps_edits_made_after_local_choice() {
    let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
    let right = receive(&b, &b_id, 0);
    a.apply_sync_batch(in_a, &b_id, &right).unwrap();
    for db in [&mut a, &mut b] {
        let pick = db.next_sync_conflict(0).unwrap().unwrap();
        db.resolve_sync_conflict(pick.id, ConflictChoice::Local)
            .unwrap();
    }
    let from_a = receive(&a, &a_id, left.cursor());
    let from_b = receive(&b, &b_id, right.cursor());
    let (edited, receiver, edited_target, target, earlier, delayed) = if from_a
        .changes()
        .last()
        .unwrap()
        .change_id
        < from_b.changes().last().unwrap().change_id
    {
        (&mut a, &mut b, in_a, in_b, &from_a, &from_b)
    } else {
        (&mut b, &mut a, in_b, in_a, &from_b, &from_a)
    };
    let sender = earlier.sender().unwrap();
    edited
        .connection()
        .execute("UPDATE item SET text = 'newer' WHERE uid = 'card'", [])
        .unwrap();
    receiver.apply_sync_batch(target, sender, earlier).unwrap();
    edited
        .apply_sync_batch(edited_target, delayed.sender().unwrap(), delayed)
        .unwrap();
    assert_eq!(text(edited), "newer");
    let next = receive(edited, sender, earlier.cursor());
    receiver.apply_sync_batch(target, sender, &next).unwrap();
    assert_eq!(text(receiver), "newer");
    assert_eq!(edited.pending_sync_conflicts().unwrap(), 0);
    assert_eq!(receiver.pending_sync_conflicts().unwrap(), 0);
}

#[test]
fn card_marker_remains_until_last_related_conflict_closes() {
    let (_, mut db, _, _, _, _, _) = conflicting_text();
    let card = db.next_sync_conflict(0).unwrap().unwrap();
    // 分类与卡片可能碰巧同名，不应点亮卡片的冲突标记。
    for entity in ["note", "category"] {
        db.connection().execute(
            "INSERT INTO sync_conflict(entity, uid, local_rev, remote_rev, local_json, remote_json, created_at)
             VALUES (?1, 'card', 1, 2, '{}', '{}', 1)",
            [entity],
        ).unwrap();
    }
    db.resolve_sync_conflict(card.id, ConflictChoice::Local)
        .unwrap();
    assert!(db.load_items()[0].sync_conflict);
    db.connection()
        .execute(
            "UPDATE sync_conflict SET resolved_at = 2 WHERE entity = 'note'",
            [],
        )
        .unwrap();
    assert_eq!(db.pending_sync_conflicts().unwrap(), 1);
    assert!(!db.load_items()[0].sync_conflict);
}

#[test]
fn keep_both_creates_one_shared_copy_even_after_retry() {
    let (mut a, mut b, a_id, b_id, in_a, in_b, left) = conflicting_text();
    let pick = b.next_sync_conflict(0).unwrap().unwrap();
    b.resolve_sync_conflict(pick.id, ConflictChoice::Both)
        .unwrap();
    let cards = |db: &Db| {
        let mut q = db
            .connection()
            .prepare("SELECT uid, text FROM item WHERE deleted_at IS NULL ORDER BY uid")
            .unwrap();
        q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .collect::<Result<BTreeMap<_, _>, _>>()
            .unwrap()
    };
    let expected = cards(&b);
    assert_eq!(expected.len(), 2);
    assert_eq!(expected["card"], "right");
    assert!(
        expected
            .iter()
            .any(|(uid, text)| uid != "card" && text == "left")
    );
    let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
    a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
    let echo = receive(&a, &a_id, left.cursor());
    b.apply_sync_batch(in_b, &a_id, &echo).unwrap();
    assert_eq!(cards(&a), expected);
    assert_eq!(cards(&b), expected);
    assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
    assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
}

#[test]
fn incoming_resolution_does_not_overwrite_a_third_version() {
    let (mut a, mut b, _, b_id, in_a, _, _) = conflicting_text();
    let pick = b.next_sync_conflict(0).unwrap().unwrap();
    b.resolve_sync_conflict(pick.id, ConflictChoice::Local)
        .unwrap();
    a.connection()
        .execute("UPDATE item SET text = 'third' WHERE uid = 'card'", [])
        .unwrap();
    let resolution = receive(&b, &b_id, 0);
    a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
    assert_eq!(text(&a), "third");
    assert_eq!(a.pending_sync_conflicts().unwrap(), 2);
    let first = a.next_sync_conflict(0).unwrap().unwrap();
    let second = a.next_sync_conflict(first.id).unwrap().unwrap();
    assert_eq!(second.local.as_deref(), Some("third"));
    assert_eq!(second.remote.as_deref(), Some("right"));
}

#[test]
fn conflicting_pin_and_unpin_can_converge_to_either_version() {
    for choice in [ConflictChoice::Local, ConflictChoice::Remote] {
        let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let (a_id, b_id) = (sender(&a), sender(&b));
        let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
        a.start_sync_journal().unwrap();
        b.start_sync_journal().unwrap();
        a.connection()
            .execute_batch(
                "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1);
            INSERT INTO item_top(item_uid, topped_at, updated_at) VALUES('card', 1, 1);",
            )
            .unwrap();
        let first = receive(&a, &a_id, 0);
        b.apply_sync_batch(in_b, &a_id, &first).unwrap();
        b.connection()
            .execute("UPDATE item_top SET topped_at = 2", [])
            .unwrap();
        a.connection().execute("DELETE FROM item_top", []).unwrap();
        let change = receive(&a, &a_id, first.cursor());
        b.apply_sync_batch(in_b, &a_id, &change).unwrap();
        let entry = b.next_sync_conflict(0).unwrap().unwrap();
        assert_eq!(entry.entity, "top");
        assert!(entry.can_resolve && entry.remote_deleted);
        b.set_pins_scope(false).unwrap();
        assert!(matches!(
            b.resolve_sync_conflict(entry.id, choice),
            Err(Error::Unsupported)
        ));
        b.set_pins_scope(true).unwrap();
        b.resolve_sync_conflict(entry.id, choice).unwrap();
        let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
        for db in [&a, &b] {
            let pinned: bool = db
                .connection()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM item_top WHERE deleted_at IS NULL)",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(pinned, matches!(choice, ConflictChoice::Local));
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(text(db), "base");
        }
    }
}

fn conflicting_notes(delete_remote: bool) -> (Db, Db, String, i64) {
    let mut a = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let mut b = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    let (a_id, b_id) = (sender(&a), sender(&b));
    let (in_a, in_b) = (add_peer(&a, &b_id), add_peer(&b, &a_id));
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();
    a.connection()
        .execute_batch(
            "INSERT INTO item(uid, kind, text, ts, updated_at) VALUES('card', 0, 'base', 1, 1);
        INSERT INTO item_note(item_uid, body, updated_at) VALUES('card', 'base note', 1);",
        )
        .unwrap();
    let base = receive(&a, &a_id, 0);
    b.apply_sync_batch(in_b, &a_id, &base).unwrap();
    b.connection()
        .execute("UPDATE item_note SET body = 'local'", [])
        .unwrap();
    let edit = if delete_remote {
        "DELETE FROM item_note"
    } else {
        "UPDATE item_note SET body = 'remote'"
    };
    a.connection().execute(edit, []).unwrap();
    let left = receive(&a, &a_id, base.cursor());
    b.apply_sync_batch(in_b, &a_id, &left).unwrap();
    (a, b, b_id, in_a)
}

#[test]
fn note_delete_conflict_can_keep_either_version() {
    for (choice, body) in [
        (ConflictChoice::Local, Some("local")),
        (ConflictChoice::Remote, None),
    ] {
        let (mut a, mut b, b_id, in_a) = conflicting_notes(true);
        let pick = b.next_sync_conflict(0).unwrap().unwrap();
        assert!(pick.remote_deleted && pick.can_resolve);
        b.resolve_sync_conflict(pick.id, choice).unwrap();
        let batch = receive(&b, &b_id, 0).supported_prefix().unwrap();
        a.apply_sync_batch(in_a, &b_id, &batch).unwrap();
        for db in [&a, &b] {
            let actual: Option<String> = db
                .connection()
                .query_row(
                    "SELECT body FROM item_note WHERE item_uid = 'card' AND deleted_at IS NULL",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .unwrap();
            assert_eq!(actual.as_deref(), body);
            assert_eq!(db.pending_sync_conflicts().unwrap(), 0);
            assert_eq!(text(db), "base");
        }
    }
}

#[test]
fn note_resolution_merges_current_pair_on_both_devices() {
    let (mut a, mut b, b_id, in_a) = conflicting_notes(false);
    let pick = b.next_sync_conflict(0).unwrap().unwrap();
    let note = |db: &Db| {
        db.connection()
            .query_row(
                "SELECT body FROM item_note WHERE item_uid = 'card'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
    };
    b.resolve_sync_conflict(pick.id, ConflictChoice::MergeNotes)
        .unwrap();
    let resolution = receive(&b, &b_id, 0);
    a.apply_sync_batch(in_a, &b_id, &resolution).unwrap();
    assert_eq!(note(&a), "local\n\nremote");
    assert_eq!(note(&a), note(&b));
    assert_eq!(a.pending_sync_conflicts().unwrap(), 0);
    assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
}
