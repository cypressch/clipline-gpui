use super::*;
use crate::sync_crypto::Keys;
use crate::sync_dav::Error as DavError;
use crate::sync_dav::LogError;
use crate::sync_dav::walk_logs;
use clip_store::settings::SyncChunkSize;

fn sender(db: &Db) -> String {
    db.connection()
        .query_row(
            "SELECT value FROM meta WHERE key = 'device_id'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn add_peer(db: &Db, peer: &str) -> i64 {
    db.connection()
        .execute(
            "INSERT INTO sync_device(kind, device_uid, name, enabled, created_at, updated_at)
                     VALUES('webdav', ?1, ?1, 1, 0, 0)",
            [peer],
        )
        .unwrap();
    db.connection().last_insert_rowid()
}

fn receive(source: &Db, sender: &str, after: i64) -> Batch {
    let size = SyncChunkSize::Mb20;
    let outgoing = Batch::read(source, after, size).unwrap().unwrap();
    authenticate(sender, &outgoing)
}

fn authenticate(sender: &str, outgoing: &Batch) -> Batch {
    let size = SyncChunkSize::Mb20;
    let keys = Keys::expand(&[41; 32]).unwrap();
    Batch::open(
        &keys,
        sender,
        outgoing.after(),
        size,
        &outgoing.seal(&keys, sender, size).unwrap(),
    )
    .unwrap()
}

fn text(db: &Db) -> String {
    db.connection()
        .query_row(
            "SELECT text FROM item WHERE uid = 'card' AND deleted_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

mod batches;
mod cards;
mod conflicts;
mod pictures;
