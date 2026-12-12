use super::*;
use crate::db::Db;

fn key(offer: &str) -> Key {
    Key {device_row:1, sha256:"digest".into(),chunk_bytes:4,transport:"lan".into(),direction:"receive".into(),offer_id:offer.into()}
}

fn create_file(conn: &Connection, key: &Key) -> Result<()> {
    create(conn,key,"card",b"manifest",&[Part {relative:"file",sha256:Some("sha"),bytes:5}])
}

#[test]
fn constraints_and_watermarks_on_main_connection() {
    let temp = tempfile::tempdir().unwrap();
    let db = Db::open_at(&temp.path().join("test.db")).unwrap();
    let conn = db.connection();
    let key = key("offer");
    create_file(conn,&key).unwrap();
    assert_eq!(manifest(conn,&key).unwrap().unwrap(),b"manifest");
    assert!(create_file(conn,&Key{sha256:"other".into(),..key.clone()}).is_err());
    assert!(create_file(conn,&Key{transport:"invalid".into(),..key.clone()}).is_err());
    assert!(transition(conn,&key,"waiting","invalid").is_err());
    for sql in [
        "UPDATE manual_media_part SET done_bytes=6",
        "UPDATE manual_media_part SET file_sha256=NULL",
        "UPDATE manual_media_part SET state='unknown'",
        "INSERT INTO manual_media_part SELECT device_row,sha256,chunk_bytes,transport,direction,'missing',idx,rel_path,kind,file_sha256,bytes,done_bytes,state,source_path,source_identity,staged_rel,final_rel,publish_identity,updated_at FROM manual_media_part",
    ] { assert!(conn.execute(sql, []).is_err(),"{sql}"); }
    assert!(!advance(conn,&key,0,0,4).unwrap());
    assert!(transition(conn,&key,"waiting","running").unwrap());
    assert!(!advance(conn,&key,0,0,3).unwrap());
    assert!(advance(conn,&key,0,0,4).unwrap());
    assert!(!advance(conn,&key,0,0,4).unwrap());
    assert!(advance(conn,&key,0,4,5).unwrap());
    assert_eq!(watermark(conn,&key,0).unwrap(),Some(5));
}

#[test]
fn card_and_completion_commit_together_and_block_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let db = Db::open_at(&temp.path().join("test.db")).unwrap();
    let conn = db.connection();
    let key = key("card");
    create_file(conn, &key).unwrap();
    let card = |tx: &rusqlite::Transaction<'_>| {
        tx.execute("INSERT INTO item (id,uid,kind,ts,updated_at) VALUES (101,'received',4,0,0)", [])?;
        Ok(101)
    };
    assert!(finish_and_link(conn, &key, card).is_err());
    assert_eq!(conn.query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert!(transition(conn, &key, "waiting", "running").unwrap());
    assert!(advance(conn, &key, 0, 0, 4).unwrap());
    assert!(advance(conn, &key, 0, 4, 5).unwrap());
    assert!(transition(conn, &key, "running", "verifying").unwrap());
    assert!(verify_part(conn, &key, 0).unwrap());
    assert!(transition(conn, &key, "verifying", "publishing").unwrap());
    assert!(publish_intent(conn, &key, 0, "file", &[1; 24]).unwrap());
    assert!(mark_published(conn, &key, 0).unwrap());
    assert_eq!(finish_and_link(conn, &key, card).unwrap(), 101);
    assert_eq!(conn.query_row("SELECT local_card_id FROM manual_media_task WHERE state='complete'", [], |r| r.get::<_, i64>(0)).unwrap(), 101);
    assert!(!start_cancel(conn, &key).unwrap());
}

#[test]
fn reopening_interrupts_running_and_leaves_paused_failed_and_cancelling() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.db");
    let states = [("running","interrupted"),("paused","paused"),("failed","failed"),("cancelling","cancelling")];
    {
        let db = Db::open_at(&path).unwrap();
        for (old, _) in states {
            let key = key(old);
            create_file(db.connection(),&key).unwrap();
            if old == "cancelling" {
                assert!(start_cancel(db.connection(),&key).unwrap());
            } else {
                assert!(transition(db.connection(),&key,"waiting",old).unwrap());
            }
        }
    }
    let db = Db::open_at(&path).unwrap();
    for (old,new) in states {
        let state: String = db.connection().query_row("SELECT state FROM manual_media_task WHERE offer_id=?1", [old], |r| r.get(0)).unwrap();
        assert_eq!(state,new);
        assert_eq!(watermark(db.connection(), &key(old), 0).unwrap(),Some(0));
    }
}

#[test]
fn dismiss_takes_terminal_rows_only() {
    let temp = tempfile::tempdir().unwrap();
    let db = Db::open_at(&temp.path().join("test.db")).unwrap();
    let conn = db.connection();
    let key = key("dismiss");
    create_file(conn, &key).unwrap();
    assert_eq!(key_for(conn, 1, "receive", "dismiss").unwrap().unwrap().offer_id, "dismiss");
    // 传输中（waiting）不给撤。
    assert!(!dismiss_finished(conn, 1, "receive", "dismiss").unwrap());
    assert!(state(conn, &key).unwrap().is_some());
    conn.execute("UPDATE manual_media_task SET state='failed'", []).unwrap();
    assert!(dismiss_finished(conn, 1, "receive", "dismiss").unwrap());
    assert!(state(conn, &key).unwrap().is_none());
    assert!(part_state(conn, &key, 0).is_err(), "条目行一起抽走");
    assert!(!dismiss_finished(conn, 1, "receive", "dismiss").unwrap(), "再撤一次是空操作");
}

#[test]
fn dismiss_keeps_completed_cards_and_other_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let db = Db::open_at(&temp.path().join("test.db")).unwrap();
    let conn = db.connection();
    let done = key("done");
    let other = key("keep");
    create_file(conn, &done).unwrap();
    create_file(conn, &other).unwrap();
    let card = |tx: &rusqlite::Transaction<'_>| {
        tx.execute("INSERT INTO item (id,uid,kind,ts,updated_at) VALUES (7,'free',0,0,0)", [])?;
        Ok(7)
    };
    assert!(transition(conn, &done, "waiting", "running").unwrap());
    assert!(advance(conn, &done, 0, 0, 4).unwrap());
    assert!(advance(conn, &done, 0, 4, 5).unwrap());
    assert!(transition(conn, &done, "running", "verifying").unwrap());
    assert!(verify_part(conn, &done, 0).unwrap());
    assert!(transition(conn, &done, "verifying", "publishing").unwrap());
    assert!(publish_intent(conn, &done, 0, "file", &[1; 24]).unwrap());
    assert!(mark_published(conn, &done, 0).unwrap());
    assert_eq!(finish_and_link(conn, &done, card).unwrap(), 7);
    assert!(dismiss_finished(conn, 1, "receive", "done").unwrap());
    assert_eq!(conn.query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "卡片不动");
    assert!(state(conn, &other).unwrap().is_some(), "别的任务不动");
}
