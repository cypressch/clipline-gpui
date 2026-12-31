use super::*;
use clip_store::db::device_scope::{self, CustomScope, Groups};
use std::{
    net::{Ipv4Addr, TcpListener},
    thread,
};

#[test]
fn v1_lan_uses_whole_records_despite_saved_device_scope() {
    let dir = tempfile::tempdir().unwrap();
    let a_root = dir.path().join("a");
    let b_root = dir.path().join("b");
    let mut a = crate::open_sync_test_db(&a_root.join("data.db")).unwrap();
    let mut b = crate::open_sync_test_db(&b_root.join("data.db")).unwrap();
    let sender = a.local_sync_stream().unwrap();
    let receiver = b.local_sync_stream().unwrap();
    a.register_lan_peer("B", "B", "127.0.0.1:1", "b-key", &receiver)
        .unwrap();
    b.register_lan_peer("A", "A", "127.0.0.1:1", "a-key", &sender)
        .unwrap();
    a.start_sync_journal().unwrap();
    b.start_sync_journal().unwrap();

    let item = serde_json::json!({
        "kind":0, "text":"正文", "ts":1, "pinned":1, "category_uid":null, "paste_count":0
    });
    a.connection().execute(
        "INSERT INTO sync_change(change_id,origin_device,origin_seq,entity,uid,op,rev,at,payload)
         VALUES (?1,?2,1,'item','scoped-card','put',1,1,?3)",
        rusqlite::params![format!("{sender}:1"), sender, item.to_string()],
    ).unwrap();
    let after = a.connection().last_insert_rowid();
    let mut custom = CustomScope::from_publish(&Default::default());
    custom.receive = Groups { pins_favorites: false, ..Groups::ALL };
    custom.send = custom.receive;
    assert!(device_scope::save(b.connection(), "A", Some(custom)).unwrap());
    assert!(device_scope::save(a.connection(), "B", Some(custom)).unwrap());
    let (target_a, target_b) = (a.lan_trust("B").unwrap().0, b.lan_trust("A").unwrap().0);
    let (a, b) = (Mutex::new(a), Mutex::new(b));
    let keys = Keys::expand(&[91; 32]).unwrap();
    let sender_lane = Lane {
        root: &a_root,
        keys: &keys,
        target: target_a,
        uid: "B",
        activity: None,
        isolated: Some(&a),
    };
    let receiver_lane = Lane {
        root: &b_root,
        keys: &keys,
        target: target_b,
        uid: "A",
        activity: None,
        isolated: Some(&b),
    };
    thread::scope(|scope| {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut local = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut remote, _) = listener.accept().unwrap();
        prepare(&local).unwrap();
        prepare(&remote).unwrap();
        let session = Zeroizing::new([31; 64]);
        let (out, input) = FrameCodec::pair(&session, Role::Server);
        let lane = &receiver_lane;
        let stream = &sender;
        let incoming = scope.spawn(move || {
            lane.pull(
                &mut Channel {
                    wire: &mut remote,
                    out,
                    input,
                },
                stream,
            )
        });
        let (out, input) = FrameCodec::pair(&session, Role::Client);
        sender_lane
            .push(
                &mut Channel {
                    wire: &mut local,
                    out,
                    input,
                },
                &sender,
            )
            .unwrap();
        incoming.join().unwrap().unwrap();
    });
    assert_eq!(a.lock().unwrap().lan_trust("B").unwrap().4, after);
    let b = b.lock().unwrap();
    assert_eq!(b.sync_pull_cursor(target_b, &sender).unwrap(), after);
    assert_eq!(b.count_items(), 1);
    let counts: (i64, i64) = b.connection().query_row(
        "SELECT (SELECT COUNT(*) FROM lan_scope_skip WHERE direction='receive'),
                (SELECT COUNT(*) FROM item WHERE uid='scoped-card' AND pinned=1)",
        [], |row| Ok((row.get(0)?,row.get(1)?)),
    ).unwrap();
    assert_eq!(counts, (0, 1));
}
