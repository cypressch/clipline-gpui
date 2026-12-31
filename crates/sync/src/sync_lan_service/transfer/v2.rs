//! CLT2 复用配对与附件分片，独立验证正文和逐批回执。
use super::{Channel, Lane, Phase, Pieces, ROUNDS, Role, SIZE, invalid, wire_limit};
use crate::{
    sync_object::ImageObject,
    sync_v2::{ChangeBatchV2, Field, receive},
};
use clip_store::{
    db::{
        device_scope::{self, Groups},
        sync_v2::log,
    },
    settings,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io::{self, Read as _, Seek as _},
};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    after: i64,
    end: i64,
    digest: String,
    #[serde(default)]
    cores: Vec<String>,
}

impl Lane<'_> {
    pub(super) fn sync_v2(
        &self,
        channel: &mut Channel,
        role: Role,
        push: bool,
        local: &str,
        remote: &str,
        code_marks: bool,
    ) -> io::Result<()> {
        if !self.db(|db| log::active(db.connection()))? {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Field-level sync is not active",
            ));
        }
        let extension = if code_marks { ":code" } else { "" };
        let send = || format!("lan:push:{}:{remote}{extension}", self.uid);
        let pull = || format!("lan:pull:{}:{remote}{extension}", self.uid);
        match role {
            Role::Client => {
                if push {
                    self.push_v2(channel, local, &send(), code_marks)?;
                }
                self.pull_v2(channel, remote, &pull(), code_marks)
            }
            Role::Server => {
                if push {
                    self.pull_v2(channel, remote, &pull(), code_marks)?;
                }
                self.push_v2(channel, local, &send(), code_marks)
            }
        }
    }

    fn push_v2(&self, channel: &mut Channel, device: &str, lane: &str, code_marks: bool) -> io::Result<()> {
        let context = if code_marks { format!("lan-code-{device}") } else { format!("lan-{device}") };
        if let Some(activity) = self.activity {
            activity.phase(Phase::Push);
        }
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let remote = i64::from_be_bytes(
                channel
                    .receive()?
                    .as_slice()
                    .try_into()
                    .map_err(|_| invalid())?,
            );
            let (after, evidence, scope) = self.db(|db| {
                let conn = db.connection();
                Ok::<_, rusqlite::Error>((
                    log::cursor(conn, lane)?,
                    log::lan_evidence(conn, lane)?,
                    device_scope::snapshot(conn, self.target)?.0,
                ))
            })?;
            if remote != after {
                let evidence: Evidence =
                    serde_json::from_str(evidence.as_deref().ok_or_else(invalid)?)
                        .map_err(|_| invalid())?;
                if evidence.after != after || evidence.end != remote || remote <= after {
                    return Err(invalid());
                }
                self.db(|db| log::acknowledge_lan_batch(db.connection(), lane, after, remote))?;
            }
            let prefs = settings::read_settings_file().0.sync;
            let global = Groups::from_publish(&prefs);
            let send = scope.map_or(global, |scope| global.intersection(scope.send));
            let batch = self.db(|db| {
                crate::sync_v2::outgoing::outgoing(
                    db.connection(),
                    remote,
                    send,
                    SIZE,
                    None,
                    false,
                    code_marks,
                )
            })?;
            let Some(batch) = batch else {
                channel.send(&0u32.to_be_bytes())?;
                return Ok(());
            };
            let payload = serde_json::to_vec(&batch).map_err(|_| invalid())?;
            let evidence = serde_json::to_string(&Evidence {
                after: remote,
                end: batch.end(),
                cores: batch.changes().iter().filter(|c| c.fields.contains_key(&Field::Core))
                    .map(|c| c.head.id.clone()).collect(),
                digest: clip_store::db::asset::sha256_hex(&payload),
            })
            .map_err(|_| invalid())?;
            self.db(|db| log::hold_lan_batch(db.connection(), lane, &evidence))?;
            let wire = batch
                .seal(self.keys, &context, SIZE, code_marks)
                .map_err(|_| invalid())?;
            channel.send(&(wire.len() as u32).to_be_bytes())?;
            channel.send_bytes(wire.as_slice(), wire.len() as u64)?;
            for object in objects(&batch)? {
                self.begin_batch()?;
                match channel.receive()?.as_slice() {
                    [0] => {}
                    [1] if crate::sync_crypto::fits_object(object.bytes, SIZE) => {
                        channel.send_bytes(
                            object.open_source(self.root).map_err(|_| invalid())?,
                            object.bytes,
                        )?;
                    }
                    _ => return Err(invalid()),
                }
            }
            if channel.receive()?.as_slice() != receipt(remote, batch.end()) {
                return Err(invalid());
            }
            self.db(|db| log::acknowledge_lan_batch(db.connection(), lane, remote, batch.end()))?;
            if let Some(activity) = self.activity {
                activity.committed(Phase::Push);
            }
        }
        Ok(())
    }

    fn pull_v2(&self, channel: &mut Channel, device: &str, lane: &str, code_marks: bool) -> io::Result<()> {
        let context = if code_marks { format!("lan-code-{device}") } else { format!("lan-{device}") };
        if let Some(activity) = self.activity {
            activity.phase(Phase::Pull);
        }
        for _ in 0..ROUNDS {
            self.begin_batch()?;
            let after = self.db(|db| log::cursor(db.connection(), lane))?;
            channel.send(&after.to_be_bytes())?;
            let len = u32::from_be_bytes(
                channel
                    .receive()?
                    .as_slice()
                    .try_into()
                    .map_err(|_| invalid())?,
            ) as usize;
            if len == 0 {
                return Ok(());
            }
            if len > wire_limit(SIZE) {
                return Err(invalid());
            }
            let mut wire = Zeroizing::new(vec![0; len]);
            Pieces {
                channel,
                remaining: len as u64,
                buf: Zeroizing::default(),
                pos: 0,
            }
            .read_exact(&mut wire)?;
            let batch = ChangeBatchV2::open(self.keys, &context, after, SIZE, &wire)
                .map_err(|_| invalid())?;
            let prefs = settings::read_settings_file().0.sync;
            let (plans, needed) = self.db(|db| {
                let scope = device_scope::snapshot(db.connection(), self.target)
                    .map_err(crate::sync_v2::Error::Database)?
                    .0;
                let groups = scope.map_or(
                    Groups {
                        settings: prefs.sync_allowed_settings,
                        ..Groups::ALL
                    },
                    |scope| scope.receive,
                );
                receive::prepare_business(db.connection(), lane, &batch, groups)
            })?;
            for object in objects(&batch)? {
                if !needed.contains(&object) {
                    channel.send(&[0])?;
                    continue;
                }
                let path = self.root.join(object.relative_path());
                object.reuse_local(self.root);
                self.receive_object(channel, &path, object.bytes, &object.sha)?;
                let mut file = std::fs::File::open(path)?;
                object.verify_format(&mut file).map_err(|_| invalid())?;
                file.rewind()?;
                object.verify(file).map_err(|_| invalid())?;
            }
            self.begin_batch()?;
            let end = self.db(|db| {
                let scope = device_scope::snapshot(db.connection(), self.target)
                    .map_err(crate::sync_v2::Error::Database)?
                    .0;
                let groups = scope.map_or(
                    Groups {
                        settings: prefs.sync_allowed_settings,
                        ..Groups::ALL
                    },
                    |scope| scope.receive,
                );
                let (latest, _) = receive::prepare_business(db.connection(), lane, &batch, groups)?;
                if latest != plans {
                    return Err(crate::sync_v2::Error::Invalid);
                }
                receive::commit_business(db.connection(), self.root, lane, &batch, plans, &needed)
                    .map_err(crate::sync_v2::Error::Database)
            })?;
            channel.send(&receipt(after, end))?;
            clip_store::hooks::reload_from_disk();
            if let Some(activity) = self.activity {
                activity.committed(Phase::Pull);
            }
        }
        Ok(())
    }
}

fn receipt(after: i64, end: i64) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&after.to_be_bytes());
    bytes[8..].copy_from_slice(&end.to_be_bytes());
    bytes
}

fn objects(batch: &ChangeBatchV2) -> io::Result<BTreeSet<ImageObject>> {
    batch
        .changes()
        .iter()
        .filter_map(|record| record.fields.get(&Field::Asset))
        .map(|value| {
            crate::db::sync::incoming::v2::validate_body("asset", value)
                .map_err(|_| invalid())?
                .ok_or_else(invalid)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::sync::SyncDbExt, sync_lan::FrameCodec};
    use std::{
        net::{TcpListener, TcpStream},
        sync::Mutex,
        thread,
    };

    #[test]
    fn clt2_reconnect_keeps_the_acknowledged_batch_out_of_the_next_round() {
        let tmp = tempfile::tempdir().unwrap();
        let a_root = tmp.path().join("a");
        let b_root = tmp.path().join("b");
        std::fs::create_dir_all(&a_root).unwrap();
        std::fs::create_dir_all(&b_root).unwrap();
        let open = |root: &std::path::Path, peer: &str| {
            let mut db = crate::open_sync_test_db(&root.join("data.db")).unwrap();
            db.register_lan_peer(peer, peer, "127.0.0.1:1", "key", "remote")
                .unwrap();
            db.connection().execute(
                "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
                 VALUES(1,'test','active','seed',zeroblob(32))", [],
            ).unwrap();
            Mutex::new(db)
        };
        let a = open(&a_root, "B");
        let b = open(&b_root, "A");
        a.lock()
            .unwrap()
            .connection()
            .execute(
                "INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('card',0,'sent once',1,1)",
                [],
            )
            .unwrap();
        use clip_store::db::code_marks::CodeChoice;
        let original = log::latest_seq(a.lock().unwrap().connection()).unwrap();
        a.lock().unwrap().set_code_choice(1, "sent once", CodeChoice::Code(Some("rust".into()))).unwrap();
        {
            let a = a.lock().unwrap();
            let conn = a.connection();
            assert_eq!(log::latest_seq(conn).unwrap(), original + 1);
            let (_, head) = log::next(conn, original).unwrap().unwrap();
            let head: serde_json::Value = serde_json::from_str(&head).unwrap();
            assert_eq!(head["fields_present"], serde_json::json!(["item.code_mark"]));
            conn.execute("INSERT INTO item(uid,kind,text,ts,updated_at) VALUES('next',0,'after mark',2,2)", []).unwrap();
        }
        let key = crate::sync_crypto::Keys::expand(&[44; 32]).unwrap();
        let session = Zeroizing::new([29; 64]);
        for code_marks in [false, true, true] {
            let (push, pull) = if code_marks { ("test-push-code", "test-pull-code") } else { ("test-push", "test-pull") };
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            thread::scope(|scope| {
                let sender = scope.spawn(|| {
                    let mut wire = TcpStream::connect(address).unwrap();
                    let (out, input) = FrameCodec::pair(&session, Role::Client);
                    let target = a.lock().unwrap().lan_trust("B").unwrap().0;
                    let lane = Lane {
                        root: &a_root,
                        keys: &key,
                        target,
                        uid: "B",
                        activity: None,
                        isolated: Some(&a),
                    };
                    lane.push_v2(
                        &mut Channel {
                            wire: &mut wire,
                            out,
                            input,
                        },
                        "sender",
                        push,
                        code_marks,
                    )
                    .unwrap();
                });
                let (mut wire, _) = listener.accept().unwrap();
                let (out, input) = FrameCodec::pair(&session, Role::Server);
                let target = b.lock().unwrap().lan_trust("A").unwrap().0;
                let lane = Lane {
                    root: &b_root,
                    keys: &key,
                    target,
                    uid: "A",
                    activity: None,
                    isolated: Some(&b),
                };
                lane.pull_v2(
                    &mut Channel {
                        wire: &mut wire,
                        out,
                        input,
                    },
                    "sender",
                    pull,
                    code_marks,
                )
                .unwrap();
                sender.join().unwrap();
            });
            let db = b.lock().unwrap();
            assert_eq!(db.code_choice(1).unwrap().is_some(), code_marks);
            assert_eq!(db.text_of(2).as_deref(), Some("after mark"));
        }
        let db = b.lock().unwrap();
        assert_eq!(log::cursor(db.connection(), "test-pull-code").unwrap(), 3);
        assert_eq!(
            db.connection()
                .query_row("SELECT text FROM item WHERE uid='card'", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "sent once"
        );
        assert_eq!(
            db.connection()
                .query_row("SELECT count(*) FROM sync_field_change", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            4
        );
    }
}
