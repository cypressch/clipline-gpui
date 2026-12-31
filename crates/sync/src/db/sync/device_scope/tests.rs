use super::*;
use crate::{
    db::sync::incoming::{IncomingDbExt as _, apply_lan_batch},
    sync_crypto::Keys,
};
use serde_json::json;

const SIZE: SyncChunkSize = SyncChunkSize::Mb20;

fn node() -> Db {
    let mut db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    db.start_sync_journal().unwrap();
    db
}

fn connect(db: &mut Db, peer: &str, stream: &str) -> i64 {
    db.register_lan_peer(peer, peer, "127.0.0.1:1", "test-key", stream)
        .unwrap();
    db.lan_trust(peer).unwrap().0
}

fn policy(db: &Db, peer: &str, send: Groups, receive: Groups) {
    let mut scope = store::CustomScope::from_publish(&Default::default());
    scope.send = send;
    scope.receive = receive;
    assert!(store::save(db.connection(), peer, Some(scope)).unwrap());
}

fn event(db: &Db, entity: &str, uid: &str, parent: Option<&str>, payload: Value) -> (i64, String) {
    let stream = db.local_sync_stream().unwrap();
    let origin_seq: i64 = db
        .connection()
        .query_row(
            "SELECT COALESCE(MAX(origin_seq),0)+1 FROM sync_change WHERE origin_device=?1",
            [&stream],
            |r| r.get(0),
        )
        .unwrap();
    let id = format!("{stream}:{origin_seq}");
    let rev = if parent.is_some() { 2 } else { 1 };
    db.connection().execute(
        "INSERT INTO sync_change(change_id,origin_device,origin_seq,parent_change_id,entity,uid,op,rev,at,payload)
         VALUES (?1,?2,?3,?4,?5,?6,'put',?7,1,?8)",
        params![id,stream,origin_seq,parent,entity,uid,rev,payload.to_string()],
    ).unwrap();
    (db.connection().last_insert_rowid(), id)
}

fn card(text: &str, pinned: i64) -> Value {
    json!({"kind":0,"text":text,"ts":1,"pinned":pinned,"category_uid":null,"paste_count":0})
}

fn transfer(
    source: &Db,
    dest: &Db,
    source_row: i64,
    dest_row: i64,
    dest_peer: &str,
    keys: &Keys,
) -> Option<Vec<String>> {
    let sender = source.local_sync_stream().unwrap();
    let receiver = dest.local_sync_stream().unwrap();
    let after = dest.sync_pull_cursor(dest_row, &sender).unwrap();
    let sent = source.lan_trust(dest_peer).unwrap().4;
    let batch = outgoing(source, source_row, &receiver, sent, after, SIZE).unwrap()?;
    let wire = batch.seal(keys, &sender, SIZE).unwrap();
    let batch = Batch::open(keys, &sender, after, SIZE, &wire).unwrap();
    let (skips, _) = receive_plan(
        dest,
        dest_row,
        receive_scope(dest, dest_row).unwrap(),
        &batch,
    )
    .unwrap();
    apply_lan_batch(dest, dest_row, &sender, &batch, &BTreeSet::new(), &skips).unwrap();
    acknowledge(source, source_row, after, batch.cursor()).unwrap();
    Some(
        batch
            .changes()
            .iter()
            .map(|c| c.change_id.clone())
            .collect(),
    )
}

#[test]
fn strict_json_and_mixed_record_masks() {
    assert_eq!(store::parse(" {} "), Some(None));
    assert_eq!(store::parse("{\"v\":1}"), None);
    assert_eq!(store::parse("[]"), None);
    let custom = store::CustomScope::from_publish(&Default::default());
    let mut value = serde_json::to_value(custom).unwrap();
    assert!(store::parse(&value.to_string()).flatten().is_some());
    value["v"] = json!(2);
    assert_eq!(store::parse(&value.to_string()), None);
    value["v"] = json!(1);
    value["receive"]["source"] = json!(false);
    assert_eq!(store::parse(&value.to_string()), None);
    value["receive"]["source_icons"] = json!(false);
    value["send"]["unknown"] = json!(true);
    assert_eq!(store::parse(&value.to_string()), None);
    assert_eq!(
        classify(
            "item",
            &json!({"kind":3,"category_uid":"c","pinned":1,"source":{"name":"App","icon":"a"}})
        ),
        ATTACHMENTS | NOTES | PINS | SOURCE | ICONS
    );
    for kind in [0, 1, 2] {
        assert_eq!(classify("item", &json!({"kind":kind,"paste_count":8})), 0);
    }
    for (entity, mask) in [
        ("asset", ATTACHMENTS),
        ("image", ATTACHMENTS),
        ("note", NOTES),
        ("category", NOTES),
        ("setting", SETTINGS),
        ("top", PINS),
        ("paste", 0),
    ] {
        assert_eq!(classify(entity, &Value::Null), mask);
    }
}

#[test]
fn conflict_resolution_classifies_embedded_record_and_both_parents() {
    let data = Change {
        seq: 3,
        change_id: "sender:3".into(),
        origin_device: "sender".into(),
        origin_seq: 3,
        parent_change_id: Some("sender:1".into()),
        entity: "item".into(),
        uid: "card".into(),
        op: "put".into(),
        rev: 3,
        at: 1,
        payload: format!(
            r#"{{"other_parent":"peer:2","value":{}}}"#,
            serde_json::to_string(&card("resolved", 1).to_string()).unwrap()
        ),
    };
    let record = Record::new(&data).unwrap();
    assert_eq!(record.mask(), PINS);
    assert_eq!(record.parents().collect::<Vec<_>>(), ["sender:1", "peer:2"]);
}

#[test]
fn per_edge_intersection_and_skipped_parent_never_enter_the_journal() {
    let (mut a, mut b) = (node(), node());
    let (a_stream, b_stream) = (
        a.local_sync_stream().unwrap(),
        b.local_sync_stream().unwrap(),
    );
    let ab = connect(&mut a, "B", &b_stream);
    let ba = connect(&mut b, "A", &a_stream);
    policy(
        &a,
        "B",
        Groups {
            attachments: false,
            ..Groups::ALL
        },
        Groups::ALL,
    );
    policy(
        &b,
        "A",
        Groups::ALL,
        Groups {
            pins_favorites: false,
            ..Groups::ALL
        },
    );
    let (_, photo) = event(
        &a,
        "item",
        "photo",
        None,
        json!({"kind":3,"text":"","ts":1,"pinned":0,
        "category_uid":null,"paste_count":0}),
    );
    let (_, favorite) = event(&a, "item", "fav", None, card("favorite", 1));
    let (_, child) = event(&a, "item", "fav", Some(&favorite), card("edited", 0));
    let (last, plain) = event(&a, "item", "ok", None, card("allowed", 0));
    let keys = Keys::expand(&[38; 32]).unwrap();
    assert_eq!(
        transfer(&a, &b, ab, ba, "B", &keys).unwrap(),
        [favorite.clone(), child.clone(), plain.clone()]
    );
    assert!(store::skipped(a.connection(), ab, "send", &photo).unwrap());
    for id in [&favorite, &child] {
        assert!(store::skipped(b.connection(), ba, "receive", id).unwrap());
        assert!(!known_id(b.connection(), id).unwrap());
    }
    assert!(known_id(b.connection(), &plain).unwrap());
    assert_eq!(b.sync_pull_cursor(ba, &a_stream).unwrap(), last);
    assert_eq!(b.pending_sync_conflicts().unwrap(), 0);
    policy(&b, "A", Groups::ALL, Groups::ALL);
    assert!(transfer(&a, &b, ab, ba, "B", &keys).is_none());
    assert!(!known_id(b.connection(), &favorite).unwrap());
}

#[test]
fn tail_skip_survives_widening_and_inflight_recovery_checks_the_exact_end() {
    let mut a = node();
    let row = connect(&mut a, "B", "receiver");
    let (first, _) = event(&a, "item", "first", None, card("first", 1));
    assert!(outgoing(&a, row, "receiver", 0, first, SIZE).is_err());
    let send_no_pins = Groups {
        pins_favorites: false,
        ..Groups::ALL
    };
    policy(&a, "B", send_no_pins, Groups::ALL);
    assert!(outgoing(&a, row, "receiver", 0, 0, SIZE).unwrap().is_none());
    assert_eq!(a.lan_trust("B").unwrap().4, 0);
    assert_eq!(
        store::send_state(a.connection(), row)
            .unwrap()
            .unwrap()
            .examined,
        first
    );

    assert!(store::save(a.connection(), "B", None).unwrap());
    let (second, second_id) = event(&a, "item", "second", None, card("second", 1));
    let batch = outgoing(&a, row, "receiver", 0, 0, SIZE).unwrap().unwrap();
    assert_eq!(batch.changes().len(), 1);
    assert_eq!(batch.changes()[0].change_id, second_id);
    policy(&a, "B", send_no_pins, Groups::ALL);
    assert_eq!(batch.cursor(), second);
    assert!(outgoing(&a, row, "receiver", 0, first, SIZE).is_err());
    assert!(
        outgoing(&a, row, "receiver", 0, second, SIZE)
            .unwrap()
            .is_none()
    );
    assert_eq!(a.lan_trust("B").unwrap().4, second);
    let (_, third_id) = event(&a, "item", "third", None, card("third", 1));
    assert!(store::save(a.connection(), "B", None).unwrap());
    let flight = outgoing(&a, row, "receiver", second, second, SIZE)
        .unwrap()
        .unwrap();
    assert_eq!(flight.changes()[0].change_id, third_id);
    policy(&a, "B", send_no_pins, Groups::ALL);
    assert!(
        outgoing(&a, row, "receiver", second, second, SIZE)
            .unwrap()
            .is_none()
    );
    assert_eq!(a.lan_trust("B").unwrap().4, second);
}

#[test]
fn original_change_converges_once_in_three_node_cycle_and_four_node_mesh() {
    for count in [3, 4] {
        let mut nodes: Vec<_> = (0..count).map(|_| node()).collect();
        let streams: Vec<_> = nodes
            .iter()
            .map(|db| db.local_sync_stream().unwrap())
            .collect();
        let peers: Vec<_> = (0..count).map(|i| format!("peer-{i}")).collect();
        let mut targets = BTreeMap::new();
        for (left, db) in nodes.iter_mut().enumerate() {
            for right in 0..count {
                if left != right {
                    targets.insert((left, right), connect(db, &peers[right], &streams[right]));
                    policy(db, &peers[right], Groups::ALL, Groups::ALL);
                }
            }
        }
        let (_, id) = event(
            &nodes[0],
            "item",
            "one-card",
            None,
            card("transport invariant", 0),
        );
        let keys = Keys::expand(&[39; 32]).unwrap();
        let mut quiet = false;
        for _ in 0..10 {
            let mut active = false;
            for left in 0..count {
                for right in 0..count {
                    if left != right && (count != 3 || right == (left + 1) % count) {
                        active |= transfer(
                            &nodes[left],
                            &nodes[right],
                            targets[&(left, right)],
                            targets[&(right, left)],
                            &peers[right],
                            &keys,
                        )
                        .is_some();
                    }
                }
            }
            if !active {
                quiet = true;
                break;
            }
        }
        assert!(quiet);
        for db in &nodes {
            let (found, total): (i64, i64) = db
                .connection()
                .query_row(
                    "SELECT COUNT(CASE WHEN change_id=?1 THEN 1 END), COUNT(*) FROM sync_change",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((found, total), (1, 1));
        }
    }
}
