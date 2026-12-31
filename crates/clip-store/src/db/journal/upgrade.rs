//! 启动时只核对本机证据。网络读取在显式允许的同步轮次内完成。
use rusqlite::{Connection, Result, Transaction};

const REVIEW: &str = "
WITH bounds AS (SELECT coalesce(max(seq),0) last FROM sync_change)
SELECT d.id,d.device_uid,d.kind,d.scope,d.direction,coalesce(c.push_seq,0),coalesce(c.pull_seq,0),
 CASE
 WHEN d.direction NOT IN ('push','pull','both') OR NOT json_valid(d.scope)
   OR d.kind NOT IN ('lan','webdav') THEN 'scope'
 WHEN EXISTS(SELECT 1 FROM lan_scope_state WHERE device_row=d.id AND batch_end IS NOT NULL)
   OR EXISTS(SELECT 1 FROM lan_scope_skip s WHERE s.device_row=d.id AND (
       d.kind<>'lan' OR s.reason<>'scope' OR s.seq<=0 OR s.batch_end<s.seq
       OR CASE s.direction WHEN 'send' THEN
          NOT EXISTS(SELECT 1 FROM sync_change x WHERE x.change_id=s.change_id
            AND x.seq=s.seq AND x.origin_device=s.origin_device AND x.entity=s.entity AND x.uid=s.uid)
          OR NOT EXISTS(SELECT 1 FROM lan_scope_state l WHERE l.device_row=d.id AND l.examined>=s.batch_end)
          ELSE coalesce(c.pull_seq,0)<s.batch_end END
       OR NOT coalesce(CASE WHEN json_valid(d.scope) THEN
         json_extract(d.scope,'$.v')=1 AND json_extract(d.scope,'$.'||s.direction||'.'||
           CASE s.entity WHEN 'asset' THEN 'attachments' WHEN 'image' THEN 'attachments'
             WHEN 'note' THEN 'notes_categories' WHEN 'category' THEN 'notes_categories'
             WHEN 'top' THEN 'pins_favorites' WHEN 'setting' THEN 'settings' END)=0 END,0))) THEN 'scope'
 WHEN d.kind='webdav' AND d.path IS NOT NULL THEN
   CASE WHEN EXISTS(SELECT 1 FROM sync_device parent JOIN meta m
      ON m.key='sync_v2_dav_archive:'||parent.device_uid JOIN json_each(CASE WHEN json_valid(m.value) THEN m.value END) h
      WHERE parent.kind='webdav' AND parent.path IS NULL AND parent.device_uid=d.path
      AND d.device_uid=d.path||':'||h.key AND c.remote_head=h.key AND c.pull_seq=h.value)
   THEN 'verified' ELSE 'pull' END
 WHEN d.direction<>'pull' AND coalesce(c.push_seq,0)<last AND EXISTS(
    SELECT 1 FROM sync_change old WHERE old.seq>coalesce(c.push_seq,0)
    AND NOT EXISTS(SELECT 1 FROM lan_scope_skip s WHERE s.device_row=d.id
      AND s.direction='send' AND s.change_id=old.change_id AND s.reason='scope')
    AND NOT EXISTS(SELECT 1 FROM sync_change child
      WHERE child.entity=old.entity AND child.uid=old.uid AND child.seq>old.seq
        AND child.parent_change_id=old.change_id AND child.rev>old.rev
        AND NOT EXISTS(SELECT 1 FROM sync_change fork WHERE fork.parent_change_id=old.change_id
          AND fork.change_id<>child.change_id))
    AND NOT EXISTS(
      SELECT 1 FROM sync_entity_head h JOIN sync_field_change v USING(change_id)
      JOIN sync_field f USING(change_id) JOIN item i ON i.uid=h.uid
      WHERE h.entity='item' AND old.entity=h.entity AND h.uid=old.uid
        AND v.op='put' AND old.op='put' AND f.family='item.core'
        AND i.kind BETWEEN 0 AND 2 AND i.deleted_at IS NULL AND i.pinned=0
        AND CASE WHEN json_valid(old.payload) AND json_valid(f.payload) THEN
          json_extract(old.payload,'$.kind')=i.kind AND json_extract(f.payload,'$.kind')=i.kind
          AND json_extract(old.payload,'$.text')=i.text AND json_extract(f.payload,'$.text')=i.text
          AND json_extract(old.payload,'$.ts')=i.ts AND json_extract(f.payload,'$.ts')=i.ts
          AND json_extract(old.payload,'$.pinned')=0 AND json_extract(old.payload,'$.source') IS NULL
          AND json_extract(old.payload,'$.category_uid') IS NULL AND json_extract(old.payload,'$.files') IS NULL
          AND json_extract(old.payload,'$.paste_count')=json_extract(f.payload,'$.paste_count') END
        AND ((d.kind='lan' AND EXISTS(SELECT 1 FROM meta WHERE key=
          'sync_v2_lan_core:lan:push:'||d.device_uid||':'||d.path||':'||h.change_id AND value='1'))
          OR (d.kind='webdav' AND EXISTS(SELECT 1 FROM sync_dav_confirmed r
          WHERE r.root=d.device_uid AND r.change_id=h.change_id AND r.family=f.family)))
    )) THEN 'push'
 WHEN d.kind='lan' AND (
    (d.direction<>'pull' AND NOT EXISTS(SELECT 1 FROM sync_field_cursor
      WHERE lane='lan:push:'||d.device_uid||':'||d.path))
    OR (d.direction<>'push' AND NOT EXISTS(SELECT 1 FROM sync_field_cursor
      WHERE lane='lan:pull:'||d.device_uid||':'||d.path)))
    THEN 'lan'
 WHEN d.kind='webdav' AND NOT EXISTS(SELECT 1 FROM meta f JOIN meta a
    ON a.key='sync_v2_dav_archive:'||d.device_uid
    WHERE f.key='sync_dav_field_level:'||d.device_uid AND f.value='field'
      AND json_type(CASE WHEN json_valid(a.value) THEN a.value END)='object'
      AND NOT EXISTS(SELECT 1 FROM json_each(CASE WHEN json_valid(a.value) THEN a.value END) h
        WHERE h.type<>'integer' OR h.value<0 OR (h.value>0
          AND NOT EXISTS(SELECT 1 FROM meta WHERE key='device_id' AND value=h.key)
          AND NOT EXISTS(SELECT 1 FROM sync_device peer JOIN sync_cursor p ON p.device_row=peer.id
            WHERE peer.kind='webdav' AND peer.path=d.device_uid AND p.remote_head=h.key
              AND peer.device_uid=d.device_uid||':'||h.key AND p.pull_seq=h.value)))
      AND coalesce((SELECT h.value FROM json_each(CASE WHEN json_valid(a.value) THEN a.value END) h JOIN meta m
        ON m.key='device_id' AND m.value=h.key),0)=coalesce(c.push_seq,0))
    THEN 'root'
 ELSE 'verified' END AS status
FROM sync_device d CROSS JOIN bounds LEFT JOIN sync_cursor c ON c.device_row=d.id";

fn ready(conn: &Connection) -> Result<bool> {
    conn.query_row(&format!("SELECT NOT EXISTS(SELECT 1 FROM ({REVIEW}) AS r WHERE r.status<>'verified')"
        ), [], |r| r.get(0))
}

pub(super) fn needs_backup(conn: &Connection) -> Result<bool> {
    if !crate::db::sync_records::has_legacy(conn)? { return Ok(false); }
    if conn.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='sync_archive_approved')",[],|r|r.get::<_,bool>(0))? {return Ok(true);}
    let reviewed = conn.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='sync_review_v2')", [], |r| r.get::<_,bool>(0))?;
    Ok(!reviewed || (clear_of_dependencies(conn)? && ready(conn)?))
}

fn clear_of_dependencies(conn: &Connection) -> Result<bool> {
    let mut scopes=conn.prepare("SELECT DISTINCT scope FROM sync_device WHERE kind='lan'")?;
    for scope in scopes.query_map([],|r|r.get::<_,String>(0))? {
        if crate::db::device_scope::parse(&scope?).is_none(){return Ok(false);}
    }
    if crate::db::sync_records::ambiguous_identity(conn)? { return Ok(false); }
    conn.query_row("SELECT NOT (
        EXISTS(SELECT 1 FROM sync_field_conflict WHERE resolved_by IS NULL)
        OR EXISTS(SELECT 1 FROM sync_conflict WHERE resolved_at IS NULL)

        OR EXISTS(SELECT 1 FROM lan_scope_skip s LEFT JOIN sync_device d ON d.id=s.device_row WHERE d.id IS NULL)
        OR EXISTS(SELECT 1 FROM meta WHERE key GLOB 'sync_v2_review_pending:*')
        OR EXISTS(SELECT 1 FROM lan_scope_state s LEFT JOIN sync_device d ON d.id=s.device_row
            WHERE d.id IS NULL OR s.batch_end IS NOT NULL)
        OR EXISTS(SELECT 1 FROM sync_cursor c LEFT JOIN sync_device d ON d.id=c.device_row
            WHERE d.id IS NULL OR c.pull_seq<0 OR c.push_seq<0)
        OR (EXISTS(SELECT 1 FROM sync_change) AND (
            NOT EXISTS(SELECT 1 FROM sync_device WHERE direction IN ('push','both'))
            OR NOT EXISTS(SELECT 1 FROM sync_cutover WHERE state='active')
            OR EXISTS(SELECT 1 FROM sync_change old
              LEFT JOIN sync_card_alias a ON a.remote_uid=old.uid
              WHERE NOT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_field_change v USING(change_id)
                WHERE h.entity=old.entity AND h.uid=coalesce(a.local_uid,old.uid)
                  AND v.entity=h.entity AND v.uid=h.uid
                  AND CASE
                    WHEN old.op='del' THEN v.op='del' AND v.rev>=old.rev
                    WHEN old.entity='asset' THEN EXISTS(
                      SELECT 1 FROM sync_field f JOIN asset b ON b.uid=h.uid
                      WHERE f.change_id=h.change_id AND f.family='asset.body'
                        AND CASE WHEN json_valid(f.payload) AND json_valid(old.payload) THEN
                          f.payload ->> '$.sha256'=b.sha256 AND old.payload ->> '$.sha256'=b.sha256
                          AND f.payload ->> '$.bytes'=b.bytes AND old.payload ->> '$.bytes'=b.bytes END)
                    WHEN old.entity='image' THEN EXISTS(
                      SELECT 1 FROM sync_field f JOIN item_image im ON im.item_uid=h.uid
                      WHERE f.change_id=h.change_id AND f.family='image.body'
                        AND CASE WHEN json_valid(f.payload) AND json_valid(old.payload) THEN
                          f.payload ->> '$.image_uid'=im.image_uid AND old.payload ->> '$.image_uid'=im.image_uid
                          AND (f.payload ->> '$.thumb_uid') IS im.thumb_uid
                          AND (old.payload ->> '$.thumb_uid') IS im.thumb_uid END)
                    ELSE 1 END))))
        )", [], |r| r.get(0))
}

pub(super) fn review(tx: &Transaction<'_>) -> Result<()> {
    if !crate::db::sync_records::has_legacy(tx)? { return Ok(()); }
    tx.execute_batch(include_str!("../legacy_journal.sql"))?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('sync_change') WHERE name='payload')", [], |r| r.get::<_,bool>(0))? {
        // 预览库缺少原始正文，不能据此推断历史已经发送。
        tx.execute_batch("ALTER TABLE sync_change ADD COLUMN payload TEXT")?;
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS sync_upgrade_review(
        device_row INTEGER PRIMARY KEY, uid TEXT NOT NULL, kind TEXT NOT NULL,
        scope TEXT NOT NULL, direction TEXT NOT NULL, pushed INTEGER NOT NULL,
        pulled INTEGER NOT NULL, status TEXT NOT NULL);
        DELETE FROM sync_upgrade_review;")?;
    tx.execute(&format!("INSERT INTO sync_upgrade_review {REVIEW}"), [])?;
    // 单库显式归档：备份已在打开阶段完成。不能把 LAN 待发伪装成已确认。
    let archive:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM meta WHERE key='sync_archive_approved'
        AND value=json_array((SELECT value FROM meta WHERE key='device_id'),(SELECT max(seq) FROM sync_change),
            (SELECT count(*) FROM sync_change),(SELECT count(*) FROM sync_card_alias),(SELECT count(*) FROM sync_card_equivalent)))
        AND EXISTS(SELECT 1 FROM sync_cutover WHERE state='active')
        AND EXISTS(SELECT 1 FROM sync_upgrade_review WHERE kind='webdav' AND status='verified')
        AND NOT EXISTS(SELECT 1 FROM sync_upgrade_review WHERE status<>'verified' AND NOT(kind='lan' AND status IN ('push','lan')))
        AND NOT EXISTS(SELECT 1 FROM sync_conflict WHERE resolved_at IS NULL)
        AND NOT EXISTS(SELECT 1 FROM sync_field_conflict WHERE resolved_by IS NULL)
        AND NOT EXISTS(SELECT 1 FROM meta WHERE key GLOB 'sync_v2_review_pending:*')
        AND NOT EXISTS(SELECT 1 FROM lan_scope_state WHERE batch_end IS NOT NULL)
        AND NOT EXISTS(SELECT 1 FROM sync_task WHERE state NOT IN ('done','cancelled','failed'))",[],|r|r.get(0))?;
    if archive || (clear_of_dependencies(tx)? && ready(tx)?) {
        tx.execute_batch("INSERT OR IGNORE INTO manual_card_identity(remote_uid,local_uid)
            SELECT a.remote_uid,a.local_uid FROM sync_card_alias a
            JOIN item i ON i.uid=a.local_uid AND i.deleted_at IS NULL
            WHERE NOT EXISTS(SELECT 1 FROM item WHERE uid=a.remote_uid);
            DELETE FROM meta WHERE key='sync_archive_approved';
            DROP TABLE lan_scope_skip; DROP TABLE lan_scope_state;
            DROP TABLE sync_card_alias; DROP TABLE sync_card_equivalent;
            DROP TABLE sync_conflict; DROP TABLE sync_cursor; DROP TABLE sync_change;
            DROP TABLE sync_upgrade_review;")?;
    }
    tx.execute("INSERT OR REPLACE INTO meta(key,value,updated_at) VALUES('sync_review_v2','1',?1)",
        [crate::db::now_ms()])?;
    Ok(())
}

#[test]
fn review_survives_reopen_and_rolls_back_failed_retirement() -> Result<()> {
    use crate::db::Db;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("review.db");
    let old = Db::open_legacy_fixture(&path, None)?;
    old.connection().execute_batch("
        INSERT INTO sync_device(id,kind,device_uid,name,created_at,updated_at) VALUES
          (1,'webdav','a','A',0,0),(2,'webdav','b','B',0,0),(3,'lan','c','C',0,0);
        UPDATE sync_device SET path='peer' WHERE id=3;
        INSERT INTO sync_cursor(device_row,updated_at) VALUES(1,0),(2,0),(3,0);
        INSERT INTO lan_scope_state(device_row,revision) VALUES(3,4);
        INSERT INTO meta(key,value,updated_at) VALUES
        ('sync_dav_field_level:a','field',0),('sync_v2_dav_archive:a','{}',0);
        INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane)
          VALUES(1,'epoch','active',zeroblob(32),'');")?;
    drop(old);
    for _ in 0..2 {
        let db = Db::open_at(&path)?;
        assert_eq!(db.connection().query_row(
            "SELECT count(*) FROM sync_upgrade_review WHERE status='verified'", [], |r| r.get::<_,i64>(0))?, 1);
    }
    let db = Db::open_at(&path)?;
    db.connection().execute_batch("
        INSERT INTO meta(key,value,updated_at) VALUES
          ('sync_dav_field_level:b','field',0),('sync_v2_dav_archive:b','{}',0);
        INSERT INTO sync_field_cursor VALUES('lan:push:c:peer',9),('lan:pull:c:peer',1);
        CREATE TRIGGER reject_review BEFORE INSERT ON meta WHEN NEW.key='sync_review_v2'
        BEGIN SELECT RAISE(ABORT,'interrupted'); END;")?;
    drop(db);
    assert!(Db::open_at(&path).is_err());
    let check = Connection::open(&path)?;
    assert_eq!(check.query_row("SELECT count(*) FROM sync_cursor", [], |r| r.get::<_,i64>(0))?, 3);
    check.execute_batch("DROP TRIGGER reject_review")?;
    drop(check);
    for _ in 0..2 {
        let db = Db::open_at(&path)?;
        let conn = db.connection();
        assert!(!crate::db::sync_records::has_legacy(conn)?);
        assert_eq!(conn.query_row("SELECT count(*) FROM sync_device", [], |r| r.get::<_,i64>(0))?, 3);
        assert_eq!(conn.query_row("SELECT cursor FROM sync_field_cursor WHERE lane='lan:push:c:peer'", [], |r| r.get::<_,i64>(0))?, 9);
        assert_eq!(conn.query_row("SELECT cursor FROM sync_field_cursor WHERE lane='lan:pull:c:peer'", [], |r| r.get::<_,i64>(0))?, 1);
        assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_temp_schema WHERE type='view' AND name IN ('sync_change','sync_conflict','sync_cursor','sync_card_alias','sync_card_equivalent','lan_scope_skip','lan_scope_state')", [], |r| r.get::<_,i64>(0))?, 0);
    }
    Ok(())
}

#[test]
fn unsent_text_requires_exact_confirmation_on_each_root() -> Result<()> {
    use crate::db::Db;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("text.db");
    let old = Db::open_legacy_fixture(&path, None)?;
    old.connection().execute_batch(r#"
        INSERT INTO sync_device(id,kind,device_uid,name,created_at,updated_at) VALUES
          (1,'webdav','a','A',0,0),(2,'webdav','b','B',0,0);
        INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('card',0,'original',1,1);
        INSERT INTO sync_card_alias VALUES('manual','card');
        INSERT INTO sync_change(change_id,origin_device,origin_seq,entity,uid,op,rev,at,payload)
          VALUES('old:1','old',1,'item','card','put',1,1,
          '{"kind":0,"text":"original","ts":1,"pinned":0,"paste_count":0}');
        INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane)
          VALUES(1,'epoch','active',zeroblob(32),'');
        INSERT INTO sync_field_change(change_id,header) VALUES('v2:old:1',
          '{"entity":"item","uid":"card","op":"put","origin_device":"old","origin_seq":1,"rev":1,"at":1}');
        INSERT INTO sync_entity_head VALUES('item','card','v2:old:1');
        INSERT INTO sync_field VALUES('v2:old:1','item.core',
          '{"kind":0,"text":"original","ts":1,"paste_count":0}');
        INSERT INTO sync_dav_confirmed VALUES('a','v2:old:1','item.core');
        INSERT INTO meta(key,value,updated_at) VALUES
          ('sync_dav_field_level:a','field',0),('sync_v2_dav_archive:a','{}',0),
          ('sync_dav_field_level:b','field',0),('sync_v2_dav_archive:b','{}',0);
    "#)?;
    drop(old);
    let db = Db::open_at(&path)?;
    assert_eq!(db.connection().query_row("SELECT uid FROM sync_upgrade_review WHERE status='push'",
        [], |r| r.get::<_,String>(0))?, "b");
    db.connection().execute_batch("INSERT INTO sync_dav_confirmed VALUES('b','v2:old:1','item.core')")?;
    drop(db);
    for _ in 0..2 {
        let db = Db::open_at(&path)?;
        assert!(!crate::db::sync_records::has_legacy(db.connection())?);
        assert_eq!(db.connection().query_row("SELECT text FROM item JOIN manual_card_identity
            ON item.uid=local_uid WHERE remote_uid='manual'", [], |r| r.get::<_,String>(0))?, "original");
    }
    Ok(())
}

#[test]
fn retirement_checks_media_deletion_history_and_lan_receipt() -> Result<()> {
    use crate::db::Db;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.db");
    let db = Db::open_legacy_fixture(&path, None)?;
    let conn = db.connection();
    conn.execute_batch(r#"
        INSERT INTO sync_device(id,kind,device_uid,name,path,direction,created_at,updated_at)
          VALUES(1,'lan','paired','peer','remote','push',0,0);
        INSERT INTO sync_cursor(device_row,push_seq,updated_at) VALUES(1,4,0);
        INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('photo',3,'a.png',1,1),('text',0,'after',1,1);
        INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
          VALUES('pic',printf('%064d',1),1,'images/a.png','image/png',42,1,1);
        INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES('photo','pic',1);
        INSERT INTO sync_change(change_id,origin_device,origin_seq,parent_change_id,entity,uid,op,rev,at,payload) VALUES
          ('s:1','s',1,NULL,'item','gone','put',1,1,'{"text":"gone"}'),
          ('s:2','s',2,'s:1','item','gone','del',2,2,'null'),
          ('s:3','s',3,NULL,'asset','pic','put',1,3,json_object('sha256',printf('%064d',1),'bytes',42)),
          ('s:4','s',4,NULL,'image','photo','put',1,4,'{"image_uid":"pic"}'),
          ('s:5','s',5,NULL,'item','text','put',1,5,'{"kind":0,"text":"before","ts":1,"pinned":0,"paste_count":0}'),
          ('s:6','s',6,'s:5','item','text','put',2,6,'{"kind":0,"text":"after","ts":1,"pinned":0,"paste_count":0}');
        INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane) VALUES(1,'epoch','active',zeroblob(32),'');
        INSERT INTO sync_field_change(change_id,header)
          SELECT 'v2:'||change_id,json_object('entity',entity,'uid',uid,'op',op,'rev',rev,
            'origin_device','s','origin_seq',origin_seq,'at',at) FROM sync_change WHERE seq IN (2,3,4,6);
        INSERT INTO sync_entity_head SELECT entity,uid,change_id FROM sync_field_change;
        INSERT INTO sync_field SELECT 'v2:'||change_id,entity||CASE entity WHEN 'item' THEN '.core'
          ELSE '.body' END,payload FROM sync_change WHERE seq IN (3,4,6);
        INSERT INTO sync_field_cursor VALUES('lan:push:paired:remote',0);
    "#)?;
    drop(db);
    let db = Db::open_at(&path)?;
    let conn = db.connection();
    assert!(crate::db::sync_records::has_legacy(conn)?);
    let lane = "lan:push:paired:remote";
    use crate::db::sync_v2::log;
    log::hold_lan_batch(conn,lane,r#"{"after":0,"end":4,"cores":["v2:s:6"]}"#)?;
    log::acknowledge_lan_batch(conn,lane,0,4)?;
    drop(db);
    for _ in 0..2 {
        let db = Db::open_at(&path)?;
        let conn = db.connection();
        assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN
            ('sync_change','sync_cursor','sync_conflict','sync_card_alias','sync_card_equivalent',
             'lan_scope_skip','lan_scope_state')",[],|r|r.get::<_,i64>(0))?,0);
        assert_eq!(conn.query_row("SELECT count(*) FROM item_image WHERE image_uid='pic'",[],|r|r.get::<_,i64>(0))?,1);
        assert_eq!(conn.query_row("SELECT op FROM sync_field_change WHERE uid='gone'",[],|r|r.get::<_,String>(0))?,"del");
    }
    Ok(())
}

#[test]
fn scope_skip_and_equivalent_alias_require_proof()->Result<()>{
    use crate::db::Db;
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("scope.db");
    let db=Db::open_legacy_fixture(&path,None)?;
    let conn=db.connection();
    conn.execute_batch("INSERT INTO sync_device(id,kind,device_uid,name,path,direction,created_at,updated_at)
        VALUES(1,'lan','peer','peer','remote','push',0,0);
        INSERT INTO sync_cursor(device_row,push_seq,updated_at) VALUES(1,2,0);
        INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('local',0,'same',1,1);
        INSERT INTO sync_change(change_id,origin_device,origin_seq,entity,uid,op,rev,at,payload) VALUES
        ('a:1','a',1,'item','local','put',1,1,json_object('text','same')),
        ('b:1','b',1,'item','alias','put',1,1,json_object('text','same')),
        ('a:2','a',2,'note','local','put',1,1,json_object('body','private'));
        INSERT INTO sync_card_alias VALUES('alias','local');
        INSERT INTO lan_scope_state(device_row,examined) VALUES(1,3);
        INSERT INTO lan_scope_skip VALUES(1,'send','a:2','a','note','local','scope',3,3,1);
        INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
            VALUES(1,'trial','active','seed',zeroblob(32));
        INSERT INTO sync_field_change(change_id,header)
          SELECT 'v2:'||change_id,json_object('entity',entity,'uid',uid,'op',op,'rev',rev,
            'origin_device','a','origin_seq',origin_seq,'at',at) FROM sync_change WHERE origin_device='a';
        INSERT INTO sync_entity_head SELECT entity,uid,change_id FROM sync_field_change;
        INSERT INTO sync_field_cursor VALUES('lan:push:peer:remote',2);")?;
    assert!(crate::db::sync_records::ambiguous_identity(conn)?);
    conn.execute("INSERT INTO sync_card_equivalent VALUES('b:1','a:1')",[])?;
    assert!(!crate::db::sync_records::ambiguous_identity(conn)?);
    assert!(!ready(conn)?);
    let mut scope=crate::db::device_scope::CustomScope::from_publish(&Default::default());
    scope.send.notes_categories=false;
    conn.execute("UPDATE sync_device SET scope=?1",[serde_json::to_string(&scope).unwrap()])?;
    assert!(ready(conn)?);
    drop(db);
    let db=Db::open_at(&path)?;
    assert!(!crate::db::sync_records::has_legacy(db.connection())?);
    assert_eq!(db.connection().query_row("SELECT local_uid FROM manual_card_identity WHERE remote_uid='alias'",[],|r|r.get::<_,String>(0))?,"local");
    Ok(())
}
