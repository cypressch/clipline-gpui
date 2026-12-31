use super::{Endpoint, Error, LogError, Method};
#[cfg(test)]
use crate::db::sync::SyncDbExt as _;
use crate::sync_batch;
#[cfg(test)]
use crate::{sync_batch::Batch,sync_crypto};
use crate::sync_crypto::{Keys, Kind};
#[cfg(test)]
use crate::db::sync::incoming::image_object;
#[cfg(test)]
use clip_store::db;
use clip_store::settings::SyncChunkSize;
#[cfg(test)]
use std::collections::BTreeSet;

use super::HEAD_LIMIT;

#[cfg(test)]
pub(super) struct HeadPublication {
    cursor: i64,
    pub(super) temporary: Option<String>,
}

impl Endpoint {
    #[cfg(test)]
    pub(super) fn push_next(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        (target, after, device, through): (i64, i64, &str, Option<i64>),
        activity: &crate::sync_activity::Round,
        reuse_verified: bool,
    ) -> Result<Option<HeadPublication>, LogError> {
        let batch = db::with(|db| Batch::read_outgoing(db, after, SyncChunkSize::Mb20))
            .ok_or(LogError::DbUnavailable)?
            .map_err(|err| LogError::Batch(err).at("读取待传批次", "Read pending batch"))?;
        let publication = if let Some(mut batch) = batch {
            // 手动选卡优先跑到目标水位；不能乱序跳过此前的日志与附件依赖。
            if let Some(seq) = through { batch.cap_at(seq); }
            self.push_outgoing(
                credentials,
                keys,
                size,
                target,
                device,
                activity,
                reuse_verified,
                batch,
            )?
        } else {
            // 旧版可能已写入仅含文件卡的日志，但还没保存水位。
            let has_legacy_tail = db::with(|db| db.next_sync_change(after, 0))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
                .is_some();
            if !has_legacy_tail {
                return Ok(None);
            }
            let previous = match self.fetch_log(credentials, keys, device, after) {
                Err(LogError::Dav(Error::Http(404))) => return Ok(None),
                result => result?,
            };
            if !Self::matches_history(&previous)? {
                return Err(LogError::Diverged);
            }
            self.publish_head(credentials, keys, device, after, previous.cursor())?
        };
        let confirm_stage =
            |err: LogError| err.at("保存本机上传进度", "Save local upload progress");
        if !db::with(|db| db.confirm_sync_push(target, publication.cursor))
            .ok_or_else(|| confirm_stage(LogError::DbUnavailable))?
            .map_err(|err| confirm_stage(LogError::Database(err)))?
        {
            return Err(confirm_stage(LogError::Diverged));
        }
        clip_store::hooks::reload_from_disk();
        activity.committed(crate::sync_activity::Phase::Push);
        let _ = db::with(|db| db.dav_log("info", "云端进度已回读，本机批次水位已保存"));
        Ok(Some(publication))
    }

    #[cfg(test)]
    fn push_outgoing(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        target: i64,
        device: &str,
        activity: &crate::sync_activity::Round,
        reuse_verified: bool,
        batch: Batch,
    ) -> Result<HeadPublication, LogError> {
        let mut batch = batch
            .supported_prefix()
            .map_err(|err| LogError::Apply(err).at("校验待传变更", "Validate pending changes"))?;
        let root = clip_store::paths::data_dir();
        let image_stage = |err: LogError| err.at("准备或上传图片", "Prepare or upload images");
        let mut staged = BTreeSet::new();
        for (index, change) in batch.changes().iter().enumerate() {
            let Some(object) = image_object(change).map_err(LogError::Apply)? else {
                continue;
            };
            if !staged.insert(object.clone()) {
                continue;
            }
            let result = self.push_object(
                credentials,
                keys,
                &root,
                target,
                &object.sha,
                object.bytes,
                size,
                activity,
                reuse_verified,
                |store| {
                    use std::io::Seek;
                    let mut file = object.open_source(&root)?;
                    object.verify_format(&mut file)?;
                    file.rewind().map_err(|_| sync_crypto::Error::Io)?;
                    store.stage(file, object.bytes, &object.sha)?;
                    Ok(())
                },
            );
            if let Err(err) = result {
                let error = LogError::Attachment(Box::new(image_stage(err)));
                // 图片卡正文必须与后续资源、引用一同保留，不能只发布空卡。
                let prefix = batch.changes()[..index]
                    .iter()
                    .position(|entry| {
                        entry.entity == "item"
                            && entry.op == "put"
                            && serde_json::from_str::<serde_json::Value>(&entry.payload).is_ok_and(
                                |payload| {
                                    payload
                                        .get("value")
                                        .unwrap_or(&payload)
                                        .get("kind")
                                        .and_then(|kind| kind.as_i64())
                                        == Some(3)
                                },
                            )
                    })
                    .unwrap_or(index);
                if prefix == 0 {
                    return Err(error);
                }
                batch.truncate(prefix);
                return self.publish_batch(credentials, keys, device, &batch, SyncChunkSize::Mb20);
            }
        }
        db::with(|db| db.dav_log("info", "上传依赖已备齐，开始发布批次日志和云端进度"))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        self.publish_batch(credentials, keys, device, &batch, SyncChunkSize::Mb20)
    }

    #[cfg(test)]
    fn matches_history(previous: &Batch) -> Result<bool, LogError> {
        db::with(|db| db.matches_sync_history(previous.changes()))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)
    }

    /// 日志块的发布原语。调用方先确认对象块已存在，再提交日志；此处不更新 head 或 SQLite 水位。
    #[cfg(test)]
    pub(super) fn publish_log(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        batch: &Batch,
        size: SyncChunkSize,
    ) -> Result<i64, LogError> {
        let wire = batch.seal(keys, device, size).map_err(LogError::Batch)?;
        for dir in [&["logs"][..], &["logs", device][..]] {
            match self.request_bounded(Method::CreateDirectory, dir, credentials, &[], 4096) {
                Ok(_) | Err(Error::Http(405)) => {}
                Err(error) => return Err(LogError::Dav(error)),
            }
        }
        publish_log_checked(
            keys,
            device,
            batch,
            &wire,
            Self::matches_history,
            |method, body| {
                // 已发布的块可能使用了先前较大的上传档位。
                let limit = if matches!(method, Method::Get) {
                    SyncChunkSize::Mb20
                } else {
                    size
                };
                self.log_request(credentials, device, batch.after(), limit, method, body)
            },
        )
    }

    /// 每个设备只能有一个发布者。调用前须确认对象已上传；返回值才可写入本地水位。
    #[cfg(test)]
    fn publish_batch(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        batch: &Batch,
        size: SyncChunkSize,
    ) -> Result<HeadPublication, LogError> {
        let cursor = self
            .publish_log(credentials, keys, device, batch, size)
            .map_err(|err| err.at("写入批次日志", "Write batch log"))?;
        self.publish_head(credentials, keys, device, batch.after(), cursor)
    }

    #[cfg(test)]
    fn publish_head(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        after: i64,
        cursor: i64,
    ) -> Result<HeadPublication, LogError> {
        publish_head_with(keys, device, after, cursor, |method, path, body| {
            self.request_bounded(method, path, credentials, body, HEAD_LIMIT)
        })
        .map_err(|err| err.at("发布或核对云端进度", "Publish or verify cloud progress"))
    }

    pub(super) fn head_cursor(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
    ) -> Result<i64, LogError> {
        let name = head_name(device)?;
        read_head(keys, device, || {
            self.read_head_wire(&["heads", &name], credentials)
        })
    }

    fn read_head_wire(&self, path: &[&str], credentials: (&str, &str)) -> Result<Vec<u8>, Error> {
        self.request_bounded(Method::Get, path, credentials, &[], HEAD_LIMIT)
    }

    pub(super) fn log_request(
        &self,
        credentials: (&str, &str),
        device: &str,
        after: i64,
        size: SyncChunkSize,
        method: Method<'_>,
        body: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let name = format!("{after}.log.enc");
        let path = ["logs", device, &name];
        self.request_bounded(
            method,
            &path,
            credentials,
            body,
            sync_batch::wire_limit(size),
        )
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    v: u8,
    cursor: i64,
}

fn head_name(device: &str) -> Result<String, LogError> {
    if !sync_batch::valid_device(device) {
        return Err(LogError::Head);
    }
    Ok(format!("{device}.head.enc"))
}

fn head_context(device: &str) -> Result<String, LogError> {
    Ok(format!("clipline/head/v1/{}", head_name(device)?))
}

fn read_head(
    keys: &Keys,
    device: &str,
    read: impl FnOnce() -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    let context = head_context(device)?;
    let wire = match read() {
        Ok(wire) => wire,
        Err(Error::Http(404)) => return Ok(0),
        Err(error) => return Err(LogError::Dav(error)),
    };
    let plain = keys
        .open(Kind::Manifest, context.as_bytes(), &wire, HEAD_LIMIT)
        .map_err(LogError::HeadCrypto)?;
    let head: Head = serde_json::from_slice(&plain).map_err(|_| LogError::Head)?;
    if head.v != 1 || head.cursor <= 0 {
        return Err(LogError::Head);
    }
    Ok(head.cursor)
}

#[cfg(test)]
fn publish_head_with(
    keys: &Keys,
    device: &str,
    after: i64,
    cursor: i64,
    request: impl Fn(Method<'_>, &[&str], &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<HeadPublication, LogError> {
    let name = head_name(device)?;
    let path = ["heads", &name];
    let mut temporary = None;
    update_head(
        keys,
        device,
        after,
        cursor,
        || request(Method::Get, &path, &[]),
        |wire| {
            for folder in ["heads", "tmp"] {
                match request(Method::CreateDirectory, &[folder], &[]) {
                    Ok(_) | Err(Error::Http(405)) => {}
                    Err(error) => {
                        return Err(LogError::Dav(error)
                            .at("创建进度目录", "Create progress directory"));
                    }
                }
            }
            // 每次加密都有新 nonce，借它命名暂存文件，不暴露正文。
            let temp_name: String = wire[..24].iter().map(|b| format!("{b:02x}")).collect();
            let temp = ["tmp", temp_name.as_str()];
            request(Method::CreateFile, &temp, wire).map_err(|err| {
                LogError::Dav(err).at("写入进度暂存文件", "Write temporary progress file")
            })?;
            let moved = request(Method::MoveReplace(&path), &temp, &[]);
            if moved.is_err() {
                temporary = Some(temp_name);
            }
            moved.map(|_| ()).map_err(LogError::Dav)
        },
        |wire| request(Method::Put, &path, wire).map(|_| ()),
    )?;
    // 只有认证回读通过，才把这次创建的暂存文件交给轮末清理。
    Ok(HeadPublication { cursor, temporary })
}

#[cfg(test)]
fn update_head(
    keys: &Keys,
    device: &str,
    after: i64,
    cursor: i64,
    mut read: impl FnMut() -> Result<Vec<u8>, Error>,
    publish: impl FnOnce(&[u8]) -> Result<(), LogError>,
    put: impl FnOnce(&[u8]) -> Result<(), Error>,
) -> Result<(), LogError> {
    if after < 0 || cursor <= after {
        return Err(LogError::Head);
    }
    let current = read_head(keys, device, &mut read)?;
    if current == cursor {
        return Ok(());
    }
    // 只推进预期的前一水位，不跨过缺块，也不覆盖更靠前的 head。
    if current != after {
        return Err(LogError::Diverged);
    }
    let context = head_context(device)?;
    let plain = serde_json::to_vec(&Head { v: 1, cursor }).map_err(|_| LogError::Head)?;
    let wire = keys
        .seal(Kind::Manifest, context.as_bytes(), &plain, HEAD_LIMIT)
        .map_err(LogError::HeadCrypto)?;
    let result = publish(&wire);
    // 即使写入回包丢失，也只在读到经过认证的预期水位时确认。
    let current = read_head(keys, device, &mut read)?;
    if current == cursor {
        return Ok(());
    }
    if current != after {
        return Err(LogError::Diverged);
    }
    // 只有 MOVE 的冲突或不支持可以降级，目录和暂存失败不在此列。
    if matches!(result, Err(LogError::Dav(Error::Http(405 | 409 | 501)))) {
        let result = put(&wire);
        if read_head(keys, device, read)? == cursor {
            return Ok(());
        }
        return result
            .map_err(|err| {
                LogError::Dav(err).at("直接写入云端进度", "Write cloud progress directly")
            })
            .and(Err(LogError::Diverged));
    }
    match result {
        Err(err @ LogError::Dav(_)) => Err(err.at("移动云端进度文件", "Move cloud progress file")),
        Err(err) => Err(err),
        Ok(()) => Err(LogError::Diverged),
    }
}

#[cfg(test)]
#[cfg(test)]
pub(crate) fn publish_log_with(
    keys: &Keys,
    device: &str,
    batch: &Batch,
    wire: &[u8],
    request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    publish_log_checked(keys, device, batch, wire, |_| Ok(false), request)
}

#[cfg(test)]
pub(crate) fn publish_log_checked(
    keys: &Keys,
    device: &str,
    batch: &Batch,
    wire: &[u8],
    matches_history: impl FnOnce(&Batch) -> Result<bool, LogError>,
    mut request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    match request(Method::CreateFile, wire) {
        Ok(_) => Ok(batch.cursor()),
        // 服务器可能已写入但响应丢失，或者上次在推进本地水位前中断。
        Err(error @ (Error::Transport | Error::Http(412))) => {
            let existing = match request(Method::Get, &[]) {
                Ok(wire) => wire,
                Err(Error::Http(404)) => return Err(LogError::Dav(error)),
                Err(read_error) => return Err(LogError::Dav(read_error)),
            };
            let previous = Batch::open(keys, device, batch.after(), SyncChunkSize::Mb20, &existing)
                .map_err(LogError::Batch)?;
            // 本机在断点之后可能又新增记录；只确认远端已认证的共同前缀。
            if !batch.changes().starts_with(previous.changes()) && !matches_history(&previous)? {
                return Err(LogError::Diverged);
            }
            Ok(previous.cursor())
        }
        Err(error) => Err(LogError::Dav(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_head_fallback_returns_the_current_temporary_file_for_cleanup() {
        use std::cell::RefCell;
        let keys = Keys::expand(&[67; 32]).unwrap();
        for (move_ok, put_visible) in [(false, true), (false, false), (true, true)] {
            let head = RefCell::new(None::<Vec<u8>>);
            let staged = RefCell::new(None::<(String, Vec<u8>)>);
            let result = publish_head_with(&keys, "sender", 0, 3, |method, path, body| {
                match (method, path) {
                    (Method::Get, ["heads", "sender.head.enc"]) => {
                        head.borrow().clone().ok_or(Error::Http(404))
                    }
                    (Method::CreateDirectory, ["tmp" | "heads"]) => Ok(vec![]),
                    (Method::CreateFile, ["tmp", name]) => {
                        staged.replace(Some((name.to_string(), body.to_vec())));
                        Ok(vec![])
                    }
                    (Method::MoveReplace(["heads", "sender.head.enc"]), ["tmp", name]) => {
                        assert_eq!(staged.borrow().as_ref().unwrap().0, *name);
                        if move_ok {
                            let (_, wire) = staged.take().unwrap();
                            head.replace(Some(wire));
                            Ok(vec![])
                        } else {
                            Err(Error::Http(409))
                        }
                    }
                    (Method::Put, ["heads", "sender.head.enc"]) => {
                        assert!(!move_ok);
                        if put_visible {
                            head.replace(Some(body.to_vec()));
                        }
                        Ok(vec![])
                    }
                    _ => panic!("unexpected head publication request"),
                }
            });
            if !put_visible {
                assert!(matches!(result, Err(LogError::Diverged)));
                assert!(staged.borrow().is_some());
            } else {
                let confirmed = result.unwrap();
                assert_eq!(confirmed.cursor, 3);
                assert_eq!(confirmed.temporary, staged.into_inner().map(|(name, _)| name));
            }
        }
    }

    #[test]
    fn head_move_conflict_falls_back_only_if_verified_progress_is_unchanged() {
        use std::cell::RefCell;
        let keys = Keys::expand(&[67; 32]).unwrap();
        let remote = RefCell::new(None::<Vec<u8>>);
        let read = || remote.borrow().clone().ok_or(Error::Http(404));
        let write = |wire: &[u8]| {
            remote.replace(Some(wire.to_vec()));
            Ok(())
        };
        let conflict = |_: &[u8]| Err(LogError::Dav(Error::Http(409)));
        let no_put = |_: &[u8]| panic!("must not overwrite cloud progress");
        assert!(matches!(
            update_head(&keys, "sender", 0, 3, read, conflict, |_| Ok(())),
            Err(LogError::Diverged)
        ));
        update_head(&keys, "sender", 0, 3, read, conflict, write).unwrap();
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 3);
        assert!(
            update_head(
                &keys,
                "sender",
                3,
                7,
                read,
                |wire| {
                    write(wire).map_err(LogError::Dav)?;
                    conflict(wire)
                },
                no_put
            )
            .is_ok()
        );
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 7);
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                7,
                9,
                read,
                |wire| {
                    remote.replace(None);
                    conflict(wire)
                },
                no_put
            ),
            Err(LogError::Diverged)
        ));
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                0,
                3,
                read,
                |wire| {
                    conflict(wire)
                        .map_err(|err| err.at("创建进度目录", "Create progress directory"))
                },
                no_put
            ),
            Err(LogError::Stage("创建进度目录", _, _))
        ));
    }

    #[test]
    fn head_resume_recovers_lost_response_without_rewrite_or_regression() {
        use std::cell::RefCell;
        let keys = Keys::expand(&[67; 32]).unwrap();
        let remote = RefCell::new(None::<Vec<u8>>);
        let read = || remote.borrow().clone().ok_or(Error::Http(404));
        let write = |wire: &[u8]| {
            remote.replace(Some(wire.to_vec()));
            Ok(())
        };
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 0);
        let no_put = |_: &[u8]| panic!("should not fall back to PUT");
        assert!(matches!(
            update_head(&keys, "sender", 0, 3, read, |_| Err(LogError::Dav(Error::Transport)), no_put),
            Err(LogError::Stage(_, _, cause)) if matches!(*cause, LogError::Dav(Error::Transport))
        ));
        update_head(
            &keys,
            "sender",
            0,
            3,
            read,
            |wire| {
                write(wire).map_err(LogError::Dav)?;
                Err(LogError::Dav(Error::Transport))
            },
            no_put,
        )
        .unwrap();
        update_head(
            &keys,
            "sender",
            0,
            3,
            read,
            |_| panic!("already published"),
            no_put,
        )
        .unwrap();
        assert!(matches!(
            update_head(&keys, "sender", 1, 4, read, |_| panic!("gap"), no_put),
            Err(LogError::Diverged)
        ));
        update_head(
            &keys,
            "sender",
            3,
            7,
            read,
            |wire| write(wire).map_err(LogError::Dav),
            no_put,
        )
        .unwrap();
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                0,
                3,
                read,
                |_| panic!("stale publisher"),
                no_put
            ),
            Err(LogError::Diverged)
        ));
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 7);
        assert!(matches!(
            read_head(&keys, "other", read),
            Err(LogError::HeadCrypto(_))
        ));
        remote.borrow_mut().as_mut().unwrap()[24] ^= 1;
        assert!(matches!(
            read_head(&keys, "sender", read),
            Err(LogError::HeadCrypto(_))
        ));
    }
}
