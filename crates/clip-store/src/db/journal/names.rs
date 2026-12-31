//! 表名迁移与旧表回收共用事务，协议名和远端路径不变。
use rusqlite::{Connection, Result, Transaction};
const TABLES: &[(&str, &str)] = &[
    ("sync_change_v2", "sync_field_change"),
    ("sync_cursor_v2", "sync_field_cursor"),
    ("sync_conflict_v2", "sync_field_conflict"),
    ("sync_v2_cutover", "sync_cutover"),
    ("sync_field_v2", "sync_field"),
    ("sync_scope_skip_v2", "sync_scope_skip"),
    ("sync_entity_head_v2", "sync_entity_head"),
    ("sync_manual_publish_v2", "sync_manual_publish"),
    ("sync_manual_dav_change_v2", "sync_manual_dav_change"),
    ("sync_setting_applied_v2", "sync_setting_applied"),
];

fn exists(c: &Connection, name: &str) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |r| r.get(0),
    )
}

pub(super) fn pending(c: &Connection) -> Result<bool> {
    for &(old, _) in TABLES {
        if exists(c, old)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    for &(old, new) in TABLES {
        if !exists(tx, old)? {
            continue;
        }
        // 两套表同时存在时拒绝猜测哪一套有效。
        if exists(tx, new)? {
            return Err(rusqlite::Error::InvalidQuery);
        }
        tx.execute_batch(&format!("ALTER TABLE {old} RENAME TO {new};"))?;
        if old == "sync_change_v2" {
            tx.execute_batch(
                "DROP INDEX IF EXISTS sync_change_v2_origin;
                DROP INDEX IF EXISTS sync_change_v2_entity_uid;",
            )?;
        }
    }
    Ok(())
}

#[test]
fn rename_preserves_data_and_rejects_collisions() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE sync_change_v2(seq INTEGER PRIMARY KEY AUTOINCREMENT,change_id TEXT UNIQUE);
        INSERT INTO sync_change_v2(change_id) VALUES('one');
        CREATE TABLE sync_field_v2(change_id TEXT REFERENCES sync_change_v2(change_id));
        INSERT INTO sync_field_v2 VALUES('one');
        CREATE TABLE sync_field(x TEXT);",
    )?;
    {
        let tx = db.transaction()?;
        assert!(migrate(&tx).is_err());
    }
    assert!(exists(&db, "sync_change_v2")?);
    db.execute_batch("DROP TABLE sync_field;")?;
    let tx = db.transaction()?;
    migrate(&tx)?;
    migrate(&tx)?;
    tx.commit()?;
    assert!(!pending(&db)?);
    db.execute_batch("INSERT INTO sync_field_change(change_id) VALUES('two');")?;
    assert_eq!(db.last_insert_rowid(), 2);
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    Ok(())
}

#[test]
fn archived_upgrade_copy() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.db");
    let legacy = crate::db::Db::open_legacy_fixture(&path, None)?;
    let c = legacy.connection();
    c.execute_batch("INSERT INTO sync_device(id,kind,device_uid,name,path,direction,created_at,updated_at)
        VALUES(1,'webdav','root','root',NULL,'both',0,0),(2,'lan','peer','peer','remote','both',0,0);
        INSERT INTO sync_cursor(device_row,push_seq,updated_at) VALUES(1,1,0);
        INSERT INTO sync_change(change_id,origin_device,origin_seq,entity,uid,op,rev,at,payload)
            VALUES('old:1','old',1,'item','local','put',1,1,'{}');
        INSERT INTO meta VALUES('sync_dav_field_level:root','field',0);
        INSERT INTO meta SELECT 'sync_v2_dav_archive:root',json_object(value,1),0 FROM meta WHERE key='device_id';
        INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
            VALUES(1,'trial','active','seed',zeroblob(32));
        INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('local',0,'content',1,1);
        insert into meta(key,value,updated_at) select 'sync_archive_approved',json_array(value,(select max(seq) from sync_change),(select count(*) from sync_change),(select count(*) from sync_card_alias),(select count(*) from sync_card_equivalent)),cast(unixepoch('subsec')*1000 as integer) from meta where key='device_id';")?;
    let n: i64 = c.query_row("SELECT count(*) FROM sync_field_change", [], |r| r.get(0))?;
    assert!(n > 0);
    drop(legacy);
    for _ in 0..2 {
        let db = crate::db::Db::open_at(&path)?;
        let c = db.connection();
        assert_eq!(c.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND (name LIKE '%v2%' OR name IN ('sync_change','sync_cursor','sync_card_alias','sync_card_equivalent','sync_conflict','lan_scope_skip','lan_scope_state','sync_upgrade_review'))",[],|r|r.get::<_,i64>(0))?,0);
        assert_eq!(
            c.query_row("SELECT count(*) FROM sync_field_change", [], |r| r
                .get::<_, i64>(0))?,
            n
        );
        assert_eq!(
            c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        assert_eq!(
            c.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))?,
            0
        );
    }
    let bak = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .find(|f| f.file_name().to_string_lossy().contains(".bak-"))
        .unwrap();
    let snapshot = Connection::open(bak.path())?;
    assert_eq!(
        snapshot.query_row("SELECT count(*) FROM sync_change", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|f| f.file_name().to_string_lossy().contains(".bak-"))
            .count(),
        1
    );
    Ok(())
}
