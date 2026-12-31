//! 老库升级的单测：造一个 v1 时代的库，用当前代码打开，验证升级到 v2。
//!
//! v1 = 来源/分类都是 `item` 上的文本列、`category` 以 uid 作主键。
//! 这段 DDL 是历史快照，只为测试升级路径而存在，不要跟着 schema.sql 一起改。

use std::path::Path;

use super::*;

/// v1 时代的建表语句（来源 `source`/`source_icon_uid`、分类 `category_uid`/`category_name`、category 用 uid 主键）。
const V1_SCHEMA: &str = r#"
CREATE TABLE meta (
  key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE item (
  id INTEGER PRIMARY KEY, uid TEXT NOT NULL, kind INTEGER NOT NULL,
  text TEXT NOT NULL DEFAULT '', preview TEXT NOT NULL DEFAULT '',
  text_len INTEGER NOT NULL DEFAULT 0, content_hash INTEGER NOT NULL DEFAULT 0,
  ts INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
  paste_count INTEGER NOT NULL DEFAULT 0, last_pasted_at INTEGER,
  source TEXT, category_uid TEXT, category_name TEXT,
  image_uid TEXT, thumb_uid TEXT, thumb_rel TEXT, source_icon_uid TEXT,
  file_count INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL,
  rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
);
CREATE INDEX idx_item_category ON item(category_uid, ts DESC) WHERE deleted_at IS NULL;
CREATE TABLE item_file (
  item_uid TEXT NOT NULL, pos INTEGER NOT NULL, path TEXT NOT NULL, path_key TEXT NOT NULL,
  is_dir INTEGER NOT NULL DEFAULT 0, exists_flag INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (item_uid, pos)
) WITHOUT ROWID;
CREATE TABLE item_note (
  item_uid TEXT PRIMARY KEY, body TEXT NOT NULL, updated_at INTEGER NOT NULL,
  rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
) WITHOUT ROWID;
CREATE TABLE category (
  uid TEXT PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE,
  sort_order INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL, rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
) WITHOUT ROWID;
CREATE TABLE asset (
  uid TEXT PRIMARY KEY, sha256 TEXT NOT NULL, kind INTEGER NOT NULL, rel_path TEXT NOT NULL,
  mime TEXT NOT NULL DEFAULT 'image/png', width INTEGER NOT NULL DEFAULT 0,
  height INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  ref_count INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL, rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
) WITHOUT ROWID;
INSERT INTO meta(key, value, updated_at) VALUES('schema_version', '1', 0);
"#;

/// 造一个 v1 库：两条卡片同一个来源、其中一条带图标；分类一条。
fn make_v1(root: &Path) -> std::path::PathBuf {
    let path = root.join("clipline.sqlite3");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(V1_SCHEMA).unwrap();
    conn.execute_batch(
        "INSERT INTO category(uid, name, created_at, updated_at) VALUES('cat-work', '工作', 1, 1);
         INSERT INTO asset(uid, sha256, kind, rel_path, created_at, updated_at, ref_count)
             VALUES('icon-code', 'abc', 0, 'data/icons/ab/abc.png', 1, 1, 2);
         INSERT INTO item(id, uid, kind, text, ts, source, source_icon_uid, category_uid, category_name, updated_at)
             VALUES(1, 'uid-1', 0, '第一条', 1000, 'Code', 'icon-code', 'cat-work', '工作', 1000);
         INSERT INTO item(id, uid, kind, text, ts, source, category_uid, category_name, updated_at)
             VALUES(2, 'uid-2', 1, 'https://example.com', 2000, 'Code', NULL, NULL, 2000);
         INSERT INTO item(id, uid, kind, text, ts, source, updated_at)
             VALUES(3, 'uid-3', 0, '没有来源', 3000, NULL, 3000);",
    )
    .unwrap();
    path
}

/// 升级后：旧列没了、来源进维表、卡片指针正确、图标引用改按应用算、分类映射到代理键。
#[test]
fn upgrades_v1_database_to_v2() {
    let root = std::env::temp_dir().join(format!("clipline-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = make_v1(&root);

    let db = Db::open_at(&path).expect("打开并升级");
    assert_eq!(db.schema_version(), SCHEMA_VERSION);

    // 旧文本列应当被删掉，新代理键列存在。
    let columns: Vec<String> = db
        .conn
        .prepare("PRAGMA table_info(item)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .flatten()
        .collect();
    for gone in ["source", "source_icon_uid", "category_uid", "category_name"] {
        assert!(!columns.iter().any(|c| c == gone), "旧列 {gone} 应已删除");
    }
    for added in ["source_app_id", "category_id"] {
        assert!(columns.iter().any(|c| c == added), "新列 {added} 应存在");
    }

    // 两个来源相同的卡片合并成一行应用，图标只算一次引用（原来按卡片算成 2）。
    assert_eq!(db.source_app_count(), 1);
    let (name, icon): (String, Option<String>) = db
        .conn
        .query_row("SELECT name, icon_uid FROM source_app", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(name, "Code");
    assert_eq!(icon.as_deref(), Some("icon-code"));
    let icon_refs: i64 = db
        .conn
        .query_row(
            "SELECT ref_count FROM asset WHERE uid = 'icon-code'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(icon_refs, 1, "图标引用口径改为「被几个应用引用」");

    // 卡片数据与指针：有来源的两条指向同一应用，没来源的保持 NULL。
    let items = db.load_items_in(&root);
    assert_eq!(items.len(), 3);
    let with_source: Vec<_> = items
        .iter()
        .filter(|item| item.source.as_deref() == Some("Code"))
        .collect();
    assert_eq!(with_source.len(), 2);
    assert!(with_source.iter().all(|item| item.source_app_id > 0));
    assert!(
        items
            .iter()
            .any(|item| item.source.is_none() && item.source_app_id == 0)
    );
    // 图标路径能从 asset 还原出来（文件本身不存在也不影响这次断言）。
    assert!(with_source.iter().any(|item| item.source_icon.is_some()));

    // 分类：v1 的 uid 映射到新的代理键。
    let category_id: Option<i64> = db
        .conn
        .query_row("SELECT category_id FROM item WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    let id: i64 = db
        .conn
        .query_row(
            "SELECT id FROM category WHERE uid = 'cat-work'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(category_id, Some(id));
    // 留底快照在同一个目录里。
    let backups = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert_eq!(backups, 1, "升级前应留一份 VACUUM INTO 快照");
    let _ = std::fs::remove_dir_all(&root);
}

/// 二次打开不能重复升级（幂等）。
#[test]
fn upgrade_is_idempotent() {
    let root = std::env::temp_dir().join(format!("clipline-upgrade-twice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = make_v1(&root);
    drop(Db::open_at(&path).expect("第一次升级"));
    let db = Db::open_at(&path).expect("第二次打开");
    assert_eq!(db.schema_version(), SCHEMA_VERSION);
    assert_eq!(db.source_app_count(), 1, "重复打开不该再建一行应用");
    assert_eq!(db.count_items(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

/// v3 形状的库：`item` 上还挂着图片三列（image_uid / thumb_uid / thumb_rel），没有 item_image。
/// 这是这次 v3 → v4 迁移的起点，和真实库升级前的样子一致。
const V3_SCHEMA: &str = r#"
CREATE TABLE meta (
  key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE item (
  id INTEGER PRIMARY KEY, uid TEXT NOT NULL, kind INTEGER NOT NULL,
  text TEXT NOT NULL DEFAULT '', preview TEXT NOT NULL DEFAULT '',
  text_len INTEGER NOT NULL DEFAULT 0, content_hash INTEGER NOT NULL DEFAULT 0,
  ts INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
  paste_count INTEGER NOT NULL DEFAULT 0, last_pasted_at INTEGER,
  source_app_id INTEGER, category_id INTEGER,
  image_uid TEXT, thumb_uid TEXT, thumb_rel TEXT,
  file_count INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL,
  rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
);
CREATE TABLE asset (
  uid TEXT PRIMARY KEY, sha256 TEXT NOT NULL, kind INTEGER NOT NULL, rel_path TEXT NOT NULL,
  mime TEXT NOT NULL DEFAULT 'image/png', width INTEGER NOT NULL DEFAULT 0,
  height INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  ref_count INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL, rev INTEGER NOT NULL DEFAULT 1, deleted_at INTEGER
);
INSERT INTO meta(key, value, updated_at) VALUES('schema_version', '3', 0);
INSERT INTO asset(uid, sha256, kind, rel_path, created_at, updated_at, ref_count)
    VALUES('img-a', 'aa', 1, 'data/images/aa/aa.png', 1, 1, 1),
          ('thm-a', 'bb', 2, 'data/images/thumb/bb/bb.png', 1, 1, 1);
INSERT INTO item(id, uid, kind, text, ts, updated_at) VALUES(1, 'uid-text', 0, '一张文字卡', 1000, 1000);
INSERT INTO item(id, uid, kind, text, ts, image_uid, thumb_uid, thumb_rel, updated_at)
    VALUES(2, 'uid-img', 3, '', 2000, 'img-a', 'thm-a', 'data/images/thumb/bb/bb.png', 2000);
"#;

/// v3 → v4：三列搬进 1:1 侧表，主表不再有图片空列，图片卡还能装出路径。
#[test]
fn upgrades_v3_moves_image_columns_to_item_image() {
    let root = std::env::temp_dir().join(format!("clipline-upgrade-v4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("clipline.sqlite3");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(V3_SCHEMA).unwrap();
    }

    let db = Db::open_at(&path).expect("打开并升级到 v4");
    assert_eq!(db.schema_version(), SCHEMA_VERSION);

    let columns: Vec<String> = db
        .conn
        .prepare("PRAGMA table_info(item)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .flatten()
        .collect();
    for gone in ["image_uid", "thumb_uid", "thumb_rel"] {
        assert!(!columns.iter().any(|c| c == gone), "旧列 {gone} 应已删除");
    }

    // 只有图片卡在侧表里有行，且两个 uid 都搬过来了。
    let rows: Vec<(String, String, Option<String>)> = db
        .conn
        .prepare("SELECT item_uid, image_uid, thumb_uid FROM item_image ORDER BY item_uid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(rows.len(), 1, "文字卡不该在图片侧表里留行");
    assert_eq!(rows[0].0, "uid-img");
    assert_eq!(rows[0].1, "img-a");
    assert_eq!(rows[0].2.as_deref(), Some("thm-a"));

    // 装载：图片卡的原图/缩略图路径仍能从 asset map 还原。
    let items = db.load_items_in(&root);
    let image = items.iter().find(|item| item.uid == "uid-img").unwrap();
    assert_eq!(image.image_uid, "img-a");
    assert_eq!(image.thumb_uid, "thm-a");
    assert!(image.image_path.is_some(), "原图路径要还原");
    assert!(image.thumb_path.is_some(), "缩略图路径要还原");
    let text = items.iter().find(|item| item.uid == "uid-text").unwrap();
    assert!(text.image_uid.is_empty() && text.thumb_uid.is_empty());

    let backups = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert_eq!(backups, 1, "升级前应留一份 VACUUM INTO 快照");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v2_header_columns_upgrade_and_index_long_history() {
    use crate::db::sync_v2::log::{LAST_FIELD_SKIPPED_SQL, last_field_skipped};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite3");
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "CREATE TABLE sync_field_change (
             seq INTEGER PRIMARY KEY AUTOINCREMENT, change_id TEXT NOT NULL UNIQUE, header TEXT NOT NULL
         );
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
         INSERT INTO sync_field_change(change_id,header)
         SELECT 'v2:peer:'||i, json_object('id','v2:peer:'||i, 'v',2,'at',10000+i,
             'entity','item','uid',CASE WHEN i%2=0 THEN 'long-history' ELSE 'other-'||i END,
             'op','put','rev',i,'origin_device','peer','origin_seq',i,
             'parent',CASE WHEN i>2 AND i%2=0 THEN 'v2:peer:'||(i-2) END,
             'other_parent',NULL,'image_head',NULL,
             'fields_present',json_array(CASE WHEN i=2 THEN 'item.favorite' ELSE 'item.core' END))
         FROM n;",
    ).unwrap();
    let history = |conn: &Connection| {
        conn.prepare("SELECT seq,change_id,header FROM sync_field_change ORDER BY seq")
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let original = history(&old);
    drop(old);

    let columns = |conn: &Connection| {
        conn.prepare(
            "SELECT name,type,hidden FROM pragma_table_xinfo('sync_field_change') ORDER BY cid",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let fresh = Db::open_at(&dir.path().join("new.sqlite3")).unwrap();
    let schema = columns(fresh.connection());
    assert_eq!(
        schema[3..]
            .iter()
            .map(|(name, kind, hidden)| (name.as_str(), kind.as_str(), *hidden))
            .collect::<Vec<_>>(),
        [
            ("at", "INTEGER", 2),
            ("entity", "TEXT", 2),
            ("uid", "TEXT", 2),
            ("op", "TEXT", 2),
            ("rev", "INTEGER", 2),
            ("origin_device", "TEXT", 2),
            ("origin_seq", "INTEGER", 2),
            ("parent", "TEXT", 2)
        ]
    );
    let upgraded = Db::open_at(&path).unwrap();
    assert_eq!(columns(upgraded.connection()), schema);
    assert_eq!(history(upgraded.connection()), original);
    drop(upgraded);
    let db = Db::open_at(&path).unwrap();
    let conn = db.connection();
    assert_eq!(history(conn), original);
    assert_eq!(columns(conn), schema);
    let backups = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("legacy.sqlite3.bak-")
        })
        .count();
    assert_eq!(backups, 1);
    let latest =
        "SELECT seq FROM sync_field_change WHERE entity=?1 AND uid=?2 ORDER BY seq DESC LIMIT 100";
    let rows = conn
        .prepare(latest)
        .unwrap()
        .query_map(["item", "long-history"], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows, (0..100).map(|i| 50000 - 2 * i).collect::<Vec<_>>());
    for (query, parameters) in [
        (latest, &["item", "long-history"][..]),
        (
            LAST_FIELD_SKIPPED_SQL,
            &["item", "long-history", "item.favorite"][..],
        ),
    ] {
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap()
            .query_map(rusqlite::params_from_iter(parameters), |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.contains("SEARCH") && plan.contains("sync_field_change_entity_uid"),
            "{plan}"
        );
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    }
    conn.execute(
        "INSERT INTO sync_scope_skip VALUES('v2:peer:2','item.favorite','receive_scope')",
        [],
    )
    .unwrap();
    assert!(last_field_skipped(conn, "item", "long-history", "item.favorite").unwrap());
    assert!(!last_field_skipped(conn, "item", "long-history", "item.category").unwrap());
    let deleted = r#"{"at":99999,"entity":"item","uid":"long-history","op":"del","rev":50001,"origin_device":"peer","origin_seq":50001,"parent":null,"fields_present":[]}"#;
    for conn in [fresh.connection(), conn] {
        conn.execute(
            "INSERT INTO sync_field_change(change_id,header) VALUES('v2:peer:50001',?1)",
            [deleted],
        )
        .unwrap();
        let (at, parent, header): (i64, Option<String>, String) = conn.query_row(
            "SELECT at,parent,header FROM sync_field_change WHERE origin_device='peer' AND origin_seq=50001",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
        ).unwrap();
        assert_eq!((at, parent, header.as_str()), (99999, None, deleted));
    }
    assert!(!last_field_skipped(conn, "item", "long-history", "item.favorite").unwrap());
}
