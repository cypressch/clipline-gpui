//! 卡片读写与迁移的回归测试。

use std::path::PathBuf;

use clip_core::model::{ClipItem, Kind};

use crate::db::asset::AssetKind;
use crate::db::asset::NewAsset;
use crate::db::{Db, now_ms};

/// 每个用例一个临时目录，库文件与图片都落在里面。
fn temp_db(name: &str) -> (PathBuf, Db) {
    let root = std::env::temp_dir().join(format!("clipline-db-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let db = Db::open_at(&root.join("t.sqlite3")).unwrap();
    (root, db)
}

/// 造一条文字卡。
fn text_item(id: u64, text: &str, ts: i64) -> ClipItem {
    ClipItem::fresh(
        id,
        Kind::Text,
        text.to_string(),
        None,
        Vec::new(),
        ts,
        None,
        None,
    )
}

#[test]
fn sensitive_mark_uses_full_body_without_changing_search_or_original() {
    let (root, mut db) = temp_db("privacy-history");
    let secret = format!("ghp_{}", "a".repeat(36));
    let text = format!("{}\n{}", "context ".repeat(80), secret);
    let mut item = text_item(6000, &text, 1_700_000_000_000);
    db.insert_item(&mut item, &text).unwrap();
    let loaded = db.load_items();
    assert!(loaded[0].sensitive);
    assert!(!loaded[0].text.contains(&secret));
    assert_eq!(db.search_ids(&secret, 10), [item.id]);
    assert_eq!(db.text_of(item.id).as_deref(), Some(text.as_str()));
    drop(db);
    let _ = std::fs::remove_dir_all(root);
}

/// 插入后能原样读回来（含 id / uid / 正文 / 时间）。
#[test]
fn insert_then_load_roundtrip() {
    let (root, mut db) = temp_db("roundtrip");
    let mut first = text_item(1000, "hello 世界", 1_700_000_000_000);
    let mut second = text_item(2000, "第二条", 1_700_000_100_000);
    db.insert_item(&mut first, "hello 世界").unwrap();
    db.insert_item(&mut second, "第二条").unwrap();
    assert!(!first.uid.is_empty(), "插入后应补上同步标识");
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded.len(), 2);
    // 新的在前
    assert_eq!(loaded[0].id, 2000);
    assert_eq!(loaded[0].text, "第二条");
    assert_eq!(loaded[1].text, "hello 世界");
    assert_eq!(loaded[1].uid, first.uid);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn top_order_is_independent_of_favorites_and_copy_time() {
    let (root, mut db) = temp_db("top-order");
    for (id, ts) in [(1, 100), (2, 200), (3, 300), (4, 400)] {
        db.insert_item(&mut text_item(id, "clip", ts), "clip")
            .unwrap();
    }
    db.set_pinned(&[4], true);
    db.set_topped(&[2], true).unwrap();
    db.set_topped(&[1], true).unwrap();
    let ids = |db: &Db| {
        db.load_items_in(&root)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&db), [2, 1, 4, 3]);
    db.bump_paste(3, false, 500).unwrap();
    assert_eq!(ids(&db), [2, 1, 4, 3]);
    db.bump_paste(3, true, 501).unwrap();
    db.bump_paste(2, true, 501).unwrap();
    assert_eq!(ids(&db), [2, 1, 3, 4]);
    db.set_topped(&[2], false).unwrap();
    db.set_topped(&[2], true).unwrap();
    assert_eq!(ids(&db), [1, 2, 3, 4]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn top_survives_duplicate_replacement_and_rebuild() {
    let (root, mut db) = temp_db("top-rebuild");
    db.insert_item(&mut text_item(1, "clip", 100), "clip")
        .unwrap();
    db.insert_item(&mut text_item(2, "other", 200), "other")
        .unwrap();
    let at = db.set_topped(&[1], true).unwrap();
    assert_eq!(db.find_duplicate(Kind::Text, "clip"), Some((1, false, at)));
    let mut replacement = text_item(2, "clip", 300);
    replacement.topped_at = at;
    assert!(db.replace_duplicate(1, &mut replacement, "clip").is_err());
    assert_eq!(db.find_duplicate(Kind::Text, "clip"), Some((1, false, at)));
    replacement.id = 3;
    db.replace_duplicate(1, &mut replacement, "clip").unwrap();
    let loaded = db.load_items_in(&root);
    db.replace_all(&loaded);
    let first = db.load_items_in(&root).remove(0);
    assert_eq!(
        (first.id, first.uid, first.topped_at),
        (3, replacement.uid, at)
    );
    let count = |db: &Db| {
        db.conn
            .query_row("SELECT COUNT(*) FROM item_top", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(count(&db), 1);
    db.delete_ids(&[3]);
    assert_eq!(count(&db), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn top_survives_retention_and_limit() {
    let (root, mut db) = temp_db("top-retention");
    for id in 1..=3 {
        db.insert_item(&mut text_item(id, "clip", id as i64), "clip")
            .unwrap();
    }
    db.set_topped(&[1], true).unwrap();
    assert_eq!(db.trim(2), [2]);
    assert_eq!(db.prune(1), [3]);
    assert_eq!(db.load_items_in(&root)[0].id, 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// 文件卡的路径要按顺序存回来，目录标记也要对。
#[test]
fn file_paths_roundtrip() {
    let (root, mut db) = temp_db("files");
    let dir = root.join("sub");
    std::fs::create_dir_all(&dir).unwrap();
    let mut item = ClipItem::fresh(
        10,
        Kind::File,
        "a\nb".to_string(),
        None,
        vec![PathBuf::from("C:\\a.txt"), dir.clone()],
        1_700_000_000_000,
        None,
        None,
    );
    let full = item.text.clone();
    db.insert_item(&mut item, &full).unwrap();
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded[0].files, vec![PathBuf::from("C:\\a.txt"), dir]);
    // is_dir 必须读回内存：渲染层靠它分文件夹与普通文件，不能每帧 stat。
    assert_eq!(loaded[0].dir_flags, vec![false, true]);
    assert_eq!(loaded[0].dir_count(), 1);
    assert!(loaded[0].first_is_dir() == false);
    let is_dir: i64 = db
        .conn
        .query_row(
            "SELECT is_dir FROM item_file WHERE item_uid = ?1 AND pos = 1",
            [&item.uid],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(is_dir, 1, "目录要标出来，渲染时不再 stat");
    let _ = std::fs::remove_dir_all(&root);
}

/// 去重靠 (kind, content_hash)，不同类型同正文不算重复。
#[test]
fn duplicate_lookup_matches_kind_and_text() {
    let (root, mut db) = temp_db("dedupe");
    let mut item = text_item(1, "同一个内容", 1_700_000_000_000);
    let full = item.text.clone();
    db.insert_item(&mut item, &full).unwrap();
    assert_eq!(
        db.find_duplicate(Kind::Text, "同一个内容"),
        Some((1, false, None))
    );
    assert_eq!(db.find_duplicate(Kind::Text, "别的内容"), None);
    assert_eq!(db.find_duplicate(Kind::Link, "同一个内容"), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn duplicate_text_replaces_uid_without_changing_body() {
    let mut db = Db::open_legacy_fixture(std::path::Path::new(":memory:"), None).unwrap();
    let body = "fn demo() {\r\n\tprintln!(\"中文🧪\");\r\n}\r\n";
    let mut original = text_item(1, body, 1);
    db.insert_item(&mut original, body).unwrap();
    use crate::db::code_marks::CodeChoice;
    let choice = CodeChoice::Code(Some("python".into()));
    assert!(db.set_code_choice(1, body, choice.clone()).unwrap());
    let mut replacement = text_item(2, body, 2);
    db.replace_duplicate(1, &mut replacement, body).unwrap();
    assert_eq!(replacement.code_language.as_deref(), Some("python"));
    assert_eq!(db.code_choice(2).unwrap(), Some(choice.clone()));
    let (_, first) = db.code_mark_after(0).unwrap().unwrap();
    let (_, second) = db.code_mark_after(1).unwrap().unwrap();
    assert_eq!(second.uid, replacement.uid);
    assert_eq!(first.digest, second.digest);
    assert_eq!(second.choice, choice);
    // 重复采集会分配新 UID；仅按旧 UID 保存标记不足以继承人工选择。
    assert_ne!(original.uid, replacement.uid);
    assert_eq!(original.content_hash, replacement.content_hash);
    assert_eq!(db.find_duplicate(Kind::Text, body), Some((2, false, None)));
    let saved: String = db.conn.query_row("SELECT text FROM item WHERE id=2", [], |row| row.get(0)).unwrap();
    assert_eq!(saved, body);
}

/// 上限淘汰：先删最旧的未收藏卡，收藏卡留下来。
#[test]
fn trim_keeps_pinned() {
    let (root, mut db) = temp_db("trim");
    for index in 0..5u64 {
        let mut item = text_item(
            index + 1,
            &format!("第 {index} 条"),
            (index as i64 + 1) * 1000,
        );
        item.pinned = index == 0;
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
    }
    let removed = db.trim(3);
    assert_eq!(removed.len(), 2, "5 条压到 3 条应删 2 条");
    let left = db.load_items_in(&root);
    assert_eq!(left.len(), 3);
    assert!(left.iter().any(|item| item.pinned), "收藏卡不能被淘汰");
    assert!(
        !left.iter().any(|item| item.id == 2) && !left.iter().any(|item| item.id == 3),
        "按时间从旧到新删未收藏的"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 保留期清理：超期未收藏的删，收藏的留，未过期的不动。
#[test]
fn prune_respects_retention_and_pins() {
    let (root, mut db) = temp_db("prune");
    let old = now_ms() - 40 * 86_400_000;
    let mut expired = text_item(1, "40 天前", old);
    let mut expired_pinned = text_item(2, "40 天前但收藏", old);
    expired_pinned.pinned = true;
    let mut fresh = text_item(3, "刚复制", now_ms());
    let full = "40 天前".to_string();
    db.insert_item(&mut expired, &full).unwrap();
    let full = "40 天前但收藏".to_string();
    db.insert_item(&mut expired_pinned, &full).unwrap();
    let full = "刚复制".to_string();
    db.insert_item(&mut fresh, &full).unwrap();
    let removed = db.prune(30);
    assert_eq!(removed, vec![1]);
    let left = db.load_items_in(&root);
    assert_eq!(left.len(), 2);
    assert!(left.iter().any(|item| item.id == 2));
    assert!(left.iter().any(|item| item.id == 3));
    let _ = std::fs::remove_dir_all(&root);
}

/// 编辑正文后，摘要 / 字数 / 指纹一起更新，去重能命中新正文。
#[test]
fn update_text_refreshes_derived_columns() {
    let (root, mut db) = temp_db("edit");
    let mut item = text_item(7, "旧内容", 1_700_000_000_000);
    let full = item.text.clone();
    db.insert_item(&mut item, &full).unwrap();
    let revision = |db: &Db| {
        db.conn
            .query_row("SELECT rev, updated_at FROM item WHERE id = 7", [], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .unwrap()
    };
    let before = revision(&db);
    for promote in [false, true] {
        assert_eq!(db.bump_paste(7, promote, 123).unwrap(), 1);
        assert_eq!(revision(&db), before);
    }
    assert_eq!(db.update_text(7, "新的内容").unwrap(), 1);
    assert_eq!(db.update_text(7, "新的内容").unwrap(), 0);
    assert_eq!(db.update_text_checked(7, "旧草稿", Some("旧内容")).unwrap(), 0);
    assert_eq!(revision(&db).0, before.0 + 1);
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded[0].text, "新的内容");
    assert_eq!(
        db.find_duplicate(Kind::Text, "新的内容"),
        Some((7, false, None))
    );
    assert_eq!(db.find_duplicate(Kind::Text, "旧内容"), None);
    let _ = std::fs::remove_dir_all(&root);
}

/// 整体替换：旧的清掉、新的进来，条数与内容都对。
#[test]
fn replace_all_swaps_everything() {
    let (root, mut db) = temp_db("replace");
    for index in 0..3u64 {
        let mut item = text_item(index + 1, &format!("旧 {index}"), 1000 + index as i64);
        let full = item.text.clone();
        db.insert_item(&mut item, &full).unwrap();
    }
    let kept = vec![text_item(90, "整理后剩下", 5000)];
    db.replace_all(&kept);
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].text, "整理后剩下");
    assert_eq!(db.count_items(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn invalid_cleanup_targets_one_card_and_rechecks_its_reference() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Db::open_at(&root.path().join("test.sqlite3")).unwrap();
    let restored = root.path().join("restored.txt");
    let missing = root.path().join("missing.txt");
    for (id, path) in [(1, &restored), (2, &missing), (3, &missing)] {
        let mut file = ClipItem::fresh(
            id, Kind::File, format!("file {id}"), None, vec![path.clone()], 1, None, None,
        );
        db.insert_item(&mut file, "file").unwrap();
    }
    std::fs::write(&restored, b"restored").unwrap();
    assert!(!db.delete_invalid_card(1).unwrap());
    assert!(db.delete_invalid_card(2).unwrap());
    assert!(!db.delete_invalid_card(2).unwrap());
    let ids = db.load_items().into_iter().map(|item| item.id).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids, [1, 3].into_iter().collect());
    assert_eq!(std::fs::read(&restored).unwrap(), b"restored");
}

#[test]
fn file_cleanup_rechecks_scope_and_keeps_other_cards() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Db::open_at(&root.path().join("test.sqlite3")).unwrap();
    let original = root.path().join("original.txt");
    std::fs::write(&original, b"keep me").unwrap();
    let mut file = ClipItem::fresh(
        1,
        Kind::File,
        "file".into(),
        None,
        vec![original.clone()],
        1,
        None,
        None,
    );
    db.insert_item(&mut file, "file").unwrap();
    let mut image = ClipItem::fresh(
        2,
        Kind::Image,
        String::new(),
        None,
        Vec::new(),
        2,
        None,
        None,
    );
    db.insert_item(&mut image, "").unwrap();
    db.insert_item(&mut text_item(3, "text", 3), "text")
        .unwrap();
    db.set_topped(&[1, 2], true).unwrap();
    db.conn
        .execute(
            "INSERT INTO item_note(item_uid, body, updated_at) VALUES (?1, 'note', 1)",
            [&file.uid],
        )
        .unwrap();
    let expected = db.file_cards().unwrap();
    assert_eq!(expected, vec![(1, file.uid)]);
    assert!(!db.delete_file_cards(&[]).unwrap());
    assert_eq!(db.count_items(), 3);
    assert!(db.delete_file_cards(&expected).unwrap());
    assert!(db.file_cards().unwrap().is_empty());
    assert_eq!(db.count_items(), 2);
    let pinned: String = db
        .conn
        .query_row("SELECT item_uid FROM item_top", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pinned, image.uid);
    assert_eq!(std::fs::read(&original).unwrap(), b"keep me");
    let remaining: i64 = db
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM item_file) + (SELECT count(*) FROM item_note)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 0);
}

/// 收纳和恢复保留图片引用，彻底删除才减引用，旧确认不能删掉再次移入的卡。
#[test]
fn delete_releases_asset_refs() {
    let (root, mut db) = temp_db("refs");
    let bytes = b"png-bytes-here";
    let asset = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: bytes,
                width: 4,
                height: 4,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    // 登记资源本身不计引用，插入卡片算一次引用。
    let mut item = ClipItem::fresh(
        5,
        Kind::Image,
        String::new(),
        Some(root.join(&asset.rel_path)),
        Vec::new(),
        1_700_000_000_000,
        None,
        None,
    );
    item.image_uid = asset.uid.clone();
    let full = item.text.clone();
    db.insert_item(&mut item, &full).unwrap();
    assert_eq!(db.asset_ref_count(&asset.uid), 1);
    assert_eq!(db.trash_items(&[5, 5]).unwrap(), vec![5]);
    assert_eq!(db.asset_ref_count(&asset.uid), 1);
    assert_eq!(db.count_items(), 0);
    let first = db.trash_cards().unwrap().pop().unwrap();
    assert!(db.finish_trash_items(&[(5, first.revision)], true).unwrap());
    assert_eq!(db.load_items_in(&root)[0].image_uid, asset.uid);
    assert_eq!(db.trash_items(&[5]).unwrap(), vec![5]);
    let second = db.trash_cards().unwrap().pop().unwrap();
    assert!(!db.finish_trash_items(&[(5, first.revision)], false).unwrap());
    assert!(db.finish_trash_items(&[(5, second.revision)], false).unwrap());
    assert!(db.trash_cards().unwrap().is_empty());
    assert_eq!(db.asset_ref_count(&asset.uid), 0);
    assert_eq!(db.count_items(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// 批量操作只处理本机收纳项，任何过期版本都不能让清空部分成功。
#[test]
fn trash_batch_leaves_unmarked_tombstones_and_rejects_stale_confirmation() {
    let (root, mut db) = temp_db("trash-batch");
    for id in 1..=3 {
        db.insert_item(&mut text_item(id, &format!("card-{id}"), id as i64), &format!("card-{id}")).unwrap();
    }
    let remote = db.load_items_in(&root).into_iter().find(|card| card.id == 3).unwrap();
    db.connection().execute(
        "UPDATE item SET deleted_at = ?2 WHERE uid = ?1",
        rusqlite::params![remote.uid, now_ms()],
    ).unwrap();
    db.trash_items(&[1, 2]).unwrap();
    let keys = |db: &Db| db.trash_cards().unwrap().into_iter()
        .map(|card| (card.id, card.revision)).collect::<Vec<_>>();
    let original = keys(&db);
    assert_eq!(original.len(), 2);
    let mut stale = original.clone();
    stale[1].1 -= 1;
    assert!(!db.finish_trash_items(&stale, false).unwrap());
    assert_eq!(keys(&db), original);
    assert!(db.finish_trash_items(&original, true).unwrap());
    assert_eq!(db.count_items(), 2);
    db.trash_items(&[1, 2]).unwrap();
    assert!(db.finish_trash_items(&keys(&db), false).unwrap());
    assert_eq!(db.count_items(), 0);
    assert_eq!(db.connection().query_row("SELECT COUNT(*) FROM item", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
}

/// P2：内存里只装摘要，全文按需取（长文本不能被摘要顶掉）。
#[test]
fn loads_summary_but_keeps_full_text_in_db() {
    let (root, mut db) = temp_db("summary");
    let full = format!("{}{}", "前".repeat(500), "尾巴");
    let mut item = text_item(1, &full, 1_700_000_000_000);
    db.insert_item(&mut item, &full).unwrap();
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded[0].text.chars().count(), 160, "内存里只留 160 字摘要");
    assert_eq!(
        db.text_of(1).as_deref(),
        Some(full.as_str()),
        "库里必须是全文"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn loads_json_layout_from_full_text_after_truncation_and_edit() {
    let (root, mut db) = temp_db("json-layout");
    let full = format!(r#"{{"label":"{}=value"}}"#, "a".repeat(200));
    let mut item = text_item(1, "", 1_700_000_000_000);
    db.insert_item(&mut item, &full).unwrap();
    assert!(item.json);

    let loaded = db.load_items_in(&root);
    assert!(loaded[0].json);
    assert!(clip_core::model::recognize_json(Kind::Text, &loaded[0].text).is_none());
    assert_eq!(db.text_of(1).as_deref(), Some(full.as_str()));

    db.update_text(1, "[note] = value").unwrap();
    assert!(!db.load_items_in(&root)[0].json);
    db.update_text(1, "[1, 2]").unwrap();
    assert!(db.load_items_in(&root)[0].json);
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
}

/// P2：全文搜索要能命中摘要之后的内容（证明搜的是 text 列，不是 preview）。
#[test]
fn search_hits_text_beyond_the_preview() {
    let (root, mut db) = temp_db("search");
    let full = format!("{}机密尾巴关键字", "铺".repeat(400));
    let mut long = text_item(1, &full, 1_700_000_000_000);
    db.insert_item(&mut long, &full).unwrap();
    let mut short = text_item(2, "另一条普通的", 1_700_000_100_000);
    db.insert_item(&mut short, "另一条普通的").unwrap();
    assert_eq!(db.search_ids("机密尾巴关键字", 100), vec![1]);
    assert_eq!(db.search_ids("普通", 100), vec![2]);
    assert!(db.search_ids("不存在的词", 100).is_empty());
    // 大小写不敏感（与以前内存里的 to_lowercase().contains 一致）
    let mut code = text_item(3, "SELECT * FROM Item", 1_700_000_200_000);
    db.insert_item(&mut code, "SELECT * FROM Item").unwrap();
    assert_eq!(db.search_ids("from item", 100), vec![3]);
    let _ = std::fs::remove_dir_all(&root);
}

/// P2 防截断：整理/撤销这类整体替换，不能把内存摘要当正文写回去。
#[test]
fn replace_all_keeps_full_text() {
    let (root, mut db) = temp_db("replace-full");
    let full = "长".repeat(5000);
    let mut item = text_item(1, &full, 1_700_000_000_000);
    db.insert_item(&mut item, &full).unwrap();
    // 模拟界面：从库里装出来（只有摘要），再整体替换回去。
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded[0].text.chars().count(), 160);
    db.replace_all(&loaded);
    assert_eq!(db.text_of(1).map(|text| text.chars().count()), Some(5000));
    let reloaded = db.load_items_in(&root);
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].content_hash, loaded[0].content_hash);
    let _ = std::fs::remove_dir_all(&root);
}

/// P2：图片卡挂上缩略图后，装载时能拿到 thumb_path，删卡把缩略图引用退掉。
#[test]
fn thumb_path_roundtrip_and_refs() {
    let (root, mut db) = temp_db("thumb");
    let image = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"fake-png",
                width: 800,
                height: 600,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let thumb = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Thumb,
                bucket: "data/images/thumb",
                bytes: b"fake-thumb",
                width: 300,
                height: 225,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let mut item = ClipItem::fresh(
        9,
        Kind::Image,
        String::new(),
        Some(root.join(&image.rel_path)),
        Vec::new(),
        1_700_000_000_000,
        None,
        None,
    );
    item.image_uid = image.uid.clone();
    item.thumb_uid = thumb.uid.clone();
    db.insert_item(&mut item, "").unwrap();
    let loaded = db.load_items_in(&root);
    assert_eq!(
        loaded[0].image_uid, image.uid,
        "原图 uid 从 item_image 装回来"
    );
    assert_eq!(
        loaded[0].thumb_uid, thumb.uid,
        "缩略图 uid 从 item_image 装回来"
    );
    assert!(loaded[0].thumb_path.is_some(), "装载要能还原缩略图路径");
    assert!(
        loaded[0]
            .thumb_path
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .contains("thumb")
    );
    assert_eq!(db.asset_ref_count(&thumb.uid), 1);
    // 补缩略图的后台路径：只有 item_image 里没有 thumb 的图片卡会被选中。
    assert!(
        db.items_missing_thumb(10).is_empty(),
        "已经挂了缩略图就不该再补"
    );
    db.delete_ids(&[9]);
    assert_eq!(db.asset_ref_count(&thumb.uid), 0, "删卡要退缩略图引用");
    assert!(
        db.items_missing_thumb(10).is_empty(),
        "删卡后侧表行也要跟着没"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 备注写进去、读得回来，删卡一并删。
#[test]
fn note_roundtrip() {
    let (root, mut db) = temp_db("note");
    let mut item = text_item(11, "带备注", 1_700_000_000_000);
    item.note = Some("这是备注".to_string());
    let full = item.text.clone();
    db.insert_item(&mut item, &full).unwrap();
    assert_eq!(db.note_of(&item.uid).as_deref(), Some("这是备注"));
    assert_eq!(db.search_ids("是备注", 100), vec![item.id]);
    let loaded = db.load_items_in(&root);
    assert_eq!(loaded[0].note.as_deref(), Some("这是备注"));
    db.delete_ids(&[11]);
    assert_eq!(db.note_of(&item.uid), None);
    assert!(db.search_ids("是备注", 100).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn image_copy_uses_original_digest_across_asset_ids(){
    let (_root,db)=temp_db("picture-dedup");
    let c=db.connection();
    c.execute_batch("INSERT INTO asset(uid,sha256,kind,rel_path,bytes,created_at,updated_at) VALUES
        ('one',printf('%064d',1),1,'one',1,1,1),('two',printf('%064d',1),1,'two',1,1,1),('other',printf('%064d',2),1,'other',1,1,1);
        INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('photo',3,'name.jpg',1,1),('later',0,'later',2,2);
        INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES('photo','one',1);").unwrap();
    assert_eq!(db.has_image_copy("two"),Some(true));
    assert_eq!(db.has_image_copy("other"),Some(false));
    c.execute("UPDATE item SET deleted_at=3 WHERE uid='photo'",[]).unwrap();
    assert_eq!(db.has_image_copy("two"),Some(false));
}
