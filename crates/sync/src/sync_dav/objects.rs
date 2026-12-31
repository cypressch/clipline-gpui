use super::{Endpoint, Error, HEAD_LIMIT, LogError, Method};
use crate::db::sync::SyncDbExt as _;
use crate::sync_crypto::{self, Keys, Kind};
use crate::sync_object::{ImageObject, ObjectStore, object_name};
use clip_store::{db, settings::SyncChunkSize};
use rusqlite::OptionalExtension as _;
use std::path::Path;
use zeroize::Zeroizing;

impl Endpoint {
    /// 上传已暂存的对象。已有块只读回校验，不覆盖；整个对象齐备后才能发布引用。
    pub(super) fn push_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: i64,
        sha: &[u8; 32],
        length: u64,
        size: SyncChunkSize,
        activity: &crate::sync_activity::Round,
        reuse_verified: bool,
        stage: impl FnOnce(&ObjectStore<'_>) -> Result<(), sync_crypto::Error>,
    ) -> Result<(), LogError> {
        let id = object_name(keys, sha);
        let hash: String = sha.iter().map(|b| format!("{b:02x}")).collect();
        let persist_plan = |size| {
            db::with(|db| db.plan_dav_object(target, &id, &hash, length, size))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
        };
        let saved_layout = match self.read_layout(credentials, keys, &id) {
            Ok(layout) => layout,
            Err(err) => {
                persist_plan(size)?;
                let detail = crate::sync_worker::diagnostic_text(&err);
                let _ = db::with(|db| {
                    db.dav_object_state(target, &hash, size.wire_bytes(), "failed", Some(&detail))
                });
                return Err(err);
            }
        };
        // 旧版 v1 可能只留下十进制 MB 档或旧 KiB 档的分块而没有布局文件。
        // 先沿用本机记录或云端目录里的既有档位，避免把同一份图片重新写成新档位。
        let local_layout = if saved_layout.is_none() {
            let bytes: Option<i64> = db::with(|db| {
                db.connection()
                    .query_row(
                        "SELECT chunk_bytes FROM sync_object
                         WHERE device_row=?1 AND remote_id=?2 AND sha256=?3 AND state='verified'
                         ORDER BY updated_at DESC LIMIT 1",
                        rusqlite::params![target, id, hash],
                        |row| row.get(0),
                    )
                    .optional()
            })
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
            bytes
                .and_then(|value| usize::try_from(value).ok())
                .and_then(SyncChunkSize::from_wire_bytes)
        } else {
            None
        };
        let listed_layout = if saved_layout.is_none() && local_layout.is_none() {
            self.object_layout_from_listing(credentials, &id)?
        } else {
            None
        };
        let existing_layout = saved_layout.or(local_layout).or(listed_layout);
        let size = existing_layout.unwrap_or(size);
        if !sync_crypto::fits_object(length, size) {
            return Err(LogError::Object(sync_crypto::Error::Limit));
        }
        persist_plan(size)?;
        let total = sync_crypto::chunk_count(length, size);
        activity.chunks(Some((0, total)));
        let object_state = |state, error| {
            db::with(|db| db.dav_object_state(target, &hash, size.wire_bytes(), state, error))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
        };
        let result = (|| {
            let store = ObjectStore::new(root, keys, size);
            if !store.has_object(sha) {
                stage(&store).map_err(LogError::Object)?;
            }
            object_state("uploading", None)?;
            self.upload_chunks(
                credentials,
                keys,
                &store,
                (target, &hash, &id),
                sha,
                length,
                size,
                reuse_verified,
                |done| activity.chunks(Some((done, total))),
            )?;
            if saved_layout.is_none() {
                self.publish_layout(credentials, keys, &id, size)?;
            }
            Ok(())
        })();
        activity.chunks(None);
        match result {
            Ok(()) => object_state("verified", None),
            Err(err) => {
                let detail = crate::sync_worker::diagnostic_text(&err);
                let _ = object_state("failed", Some(detail.as_str()));
                Err(err)
            }
        }
    }

    fn upload_chunks(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        store: &ObjectStore<'_>,
        (target, hash, id): (i64, &str, &str),
        sha: &[u8; 32],
        length: u64,
        size: SyncChunkSize,
        reuse_verified: bool,
        checked: impl Fn(u64),
    ) -> Result<(), LogError> {
        store
            .read_into(std::io::sink(), length, sha)
            .map_err(LogError::Object)?;
        for path in [&["objects"][..], &["objects", &id[..2]][..]] {
            match self.request_bounded(Method::CreateDirectory, path, credentials, &[], HEAD_LIMIT)
            {
                Ok(_) | Err(Error::Http(405)) => {}
                Err(error) => {
                    return Err(LogError::Dav(error).at("创建附件目录", "Create object directory"));
                }
            }
        }
        transfer_object(keys, std::io::sink(), sha, length, size, |index, limit| {
            let name = format!("{id}-{}-{index}.bin", size.layout());
            let path = ["objects", &id[..2], &name];
            let state = |state, error| {
                db::with(|db| {
                    db.dav_chunk_state(target, hash, size.wire_bytes(), index, state, error)
                })
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
            };
            // 本机分块已完整校验。同一目标下已回读过的块在手动重试时直接复用。
            if reuse_verified
                && db::with(|db| {
                    db.verified_dav_chunk(target, hash, id, size.wire_bytes(), index, limit)
                })
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
            {
                checked(u64::from(index) + 1);
                return store
                    .read_chunk(sha, index, limit)
                    .map_err(LogError::Object);
            }
            state("checking", None)?;
            let result = resume_object_chunk(
                || self.read_object_chunk(credentials, &path, limit),
                || {
                    state("uploading", None)?;
                    let wire = store
                        .read_chunk(sha, index, limit)
                        .map_err(LogError::Object)?;
                    if wire.len() != limit {
                        return Err(LogError::Object(sync_crypto::Error::Limit));
                    }
                    self.request_bounded(Method::CreateFile, &path, credentials, &wire, limit)
                        .map_err(LogError::Dav)?;
                    self.read_object_chunk(credentials, &path, limit)
                },
            )
            .and_then(|wire| {
                verify_chunk(keys, sha, size, index, limit, &wire)?;
                Ok(wire)
            });
            match result {
                Ok(wire) => {
                    state("verified", None)?;
                    checked(u64::from(index) + 1);
                    Ok(wire)
                }
                Err(err) => {
                    let detail = crate::sync_worker::diagnostic_text(&err);
                    let _ = state("failed", Some(detail.as_str()));
                    Err(err)
                }
            }
        })
    }

    /// 先读布局文件；历史对象缺少布局时再从目录里识别已有分块档位。
    pub(super) fn object_layout(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        id: &str,
    ) -> Result<Option<SyncChunkSize>, LogError> {
        if let Some(layout) = self.read_layout(credentials, keys, id)? {
            return Ok(Some(layout));
        }
        self.object_layout_from_listing(credentials, id)
    }

    fn object_layout_from_listing(
        &self,
        credentials: (&str, &str),
        id: &str,
    ) -> Result<Option<SyncChunkSize>, LogError> {
        if id.len() < 2 {
            return Ok(None);
        }
        let prefix = format!("{id}-");
        let directory = ["objects", &id[..2]];
        let names = match self.list_files(credentials, &directory, |name| {
            name.starts_with(&prefix) && name.ends_with(".bin")
        }) {
            Ok(names) => names,
            Err(Error::Http(404)) => return Ok(None),
            Err(error) => {
                return Err(LogError::Dav(error).at("列举附件分块", "List object chunks"));
            }
        };
        for name in names {
            let Some(rest) = name.strip_prefix(&prefix).and_then(|value| value.strip_suffix(".bin")) else {
                continue;
            };
            let Some((layout, "0")) = rest.rsplit_once('-') else {
                continue;
            };
            if let Some(size) = layout_from_name(layout) {
                return Ok(Some(size));
            }
        }
        Ok(None)
    }

    pub(super) fn read_layout(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        id: &str,
    ) -> Result<Option<SyncChunkSize>, LogError> {
        let name = format!("{id}.layout.enc");
        match self.request_bounded(
            Method::Get,
            &["objects", &id[..2], &name],
            credentials,
            &[],
            HEAD_LIMIT,
        ) {
            Ok(wire) => decode_layout(keys, id, &wire).map(Some),
            Err(Error::Http(404)) => Ok(None),
            Err(err) => Err(LogError::Dav(err)),
        }
        .map_err(|err| err.at("读取附件分块布局", "Read object layout"))
    }

    fn publish_layout(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        id: &str,
        size: SyncChunkSize,
    ) -> Result<(), LogError> {
        let SyncChunkSize::Kib(kib) = size else {
            return Ok(());
        };
        let name = format!("{id}.layout.enc");
        let context = layout_context(id);
        let wire = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &kib.to_be_bytes(),
                HEAD_LIMIT,
            )
            .map_err(LogError::Object)?;
        let result = self.request_bounded(
            Method::CreateFile,
            &["objects", &id[..2], &name],
            credentials,
            &wire,
            HEAD_LIMIT,
        );
        let publish_error = match result {
            Ok(_) => None,
            Err(err @ (Error::Http(200 | 204 | 412) | Error::Transport)) => Some(err),
            Err(err) => {
                return Err(LogError::Dav(err).at("发布附件分块布局", "Publish object layout"));
            }
        };
        // 并发上传同一对象时，先完成的布局获胜；布局只在验证全部块后发布。
        if self.read_layout(credentials, keys, id)?.is_some() {
            return Ok(());
        }
        Err(publish_error
            .map(LogError::Dav)
            .unwrap_or(LogError::Head)
            .at("发布附件分块布局", "Publish object layout"))
    }

    /// 下载写入同目录临时文件，校验完整哈希后才落盘，不覆盖既有文件。
    pub(super) fn pull_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: &Path,
        object: &ImageObject,
        size: SyncChunkSize,
        activity: &crate::sync_activity::Round,
    ) -> Result<(), LogError> {
        self.pull_verified_object(
            credentials,
            keys,
            root,
            target,
            &object.sha,
            object.bytes,
            size,
            Some(activity),
            |file| object.verify_format(file),
        )
    }

    fn pull_verified_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: &Path,
        sha: &[u8; 32],
        bytes: u64,
        size: SyncChunkSize,
        activity: Option<&crate::sync_activity::Round>,
        verify: impl FnOnce(&mut tempfile::NamedTempFile) -> Result<(), sync_crypto::Error>,
    ) -> Result<(), LogError> {
        let io = |_| LogError::Object(sync_crypto::Error::Io);
        let parent = target
            .parent()
            .ok_or(LogError::Object(sync_crypto::Error::Io))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
        let id = object_name(keys, sha);
        let total = sync_crypto::chunk_count(bytes, size);
        let show = |chunks| {
            if let Some(activity) = activity {
                activity.chunks(chunks);
            }
        };
        show(Some((0, total)));
        let result = receive_object(
            keys,
            root,
            &mut tmp,
            sha,
            bytes,
            size,
            |index, limit| {
                let name = format!("{id}-{}-{index}.bin", size.layout());
                self.read_object_chunk(credentials, &["objects", &id[..2], &name], limit)
            },
            |index| show(Some((u64::from(index) + 1, total))),
        );
        show(None);
        result?;
        use std::io::Seek;
        tmp.rewind().map_err(io)?;
        verify(&mut tmp).map_err(LogError::Object)?;
        tmp.as_file().sync_all().map_err(io)?;
        tmp.persist_noclobber(target)
            .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
        Ok(())
    }

    fn read_object_chunk(
        &self,
        credentials: (&str, &str),
        path: &[&str],
        limit: usize,
    ) -> Result<Vec<u8>, LogError> {
        self.request_bounded(Method::Get, path, credentials, &[], limit)
            .map_err(LogError::Dav)
    }
}

/// 缓存仅保存已认证的密文，请求中断后可复用；每次恢复仍校验整个对象。
fn receive_object(
    keys: &Keys,
    root: &Path,
    output: impl std::io::Write,
    sha: &[u8; 32],
    length: u64,
    size: SyncChunkSize,
    mut fetch: impl FnMut(u32, usize) -> Result<Vec<u8>, LogError>,
    checked: impl Fn(u32),
) -> Result<(), LogError> {
    use std::io::{Read, Write};
    let id = keys.object_id(sha);
    let cache = root.join("sync").join("downloads-v1").join(format!(
        "{}-{}-{length}",
        object_name(keys, sha),
        size.layout()
    ));
    let io = |_| LogError::Object(sync_crypto::Error::Io);
    transfer_object(keys, output, sha, length, size, |index, limit| {
        let path = cache.join(format!("{index}.blk"));
        let context = sync_crypto::chunk_context(&id, size, index);
        let verify = |wire: &[u8]| {
            if wire.len() != limit {
                return Err(sync_crypto::Error::Limit);
            }
            keys.open(Kind::Object, &context, wire, limit).map(|data| {
                drop(Zeroizing::new(data));
            })
        };
        let mut wire = Vec::new();
        match std::fs::File::open(&path) {
            Ok(file) => {
                file.take(limit as u64 + 1)
                    .read_to_end(&mut wire)
                    .map_err(io)?;
                if verify(&wire).is_ok() {
                    checked(index);
                    return Ok(wire);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(error)),
        }
        drop(wire);
        let wire = fetch(index, limit)?;
        verify(&wire).map_err(LogError::Object)?;
        std::fs::create_dir_all(&cache).map_err(io)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&cache).map_err(io)?;
        tmp.write_all(&wire)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(io)?;
        tmp.persist(&path).map_err(|err| io(err.error))?;
        checked(index);
        Ok(wire)
    })
}

fn resume_object_chunk(
    mut read: impl FnMut() -> Result<Vec<u8>, LogError>,
    mut create: impl FnMut() -> Result<Vec<u8>, LogError>,
) -> Result<Vec<u8>, LogError> {
    let read_error = |err: LogError| err.at("读取云端分块", "Read remote chunk");
    let write_error = |err: LogError| err.at("写入云端分块", "Write remote chunk");
    // 先读已传块，避免重发密文；返回的字节仍由整对象校验。
    match read() {
        Err(LogError::Dav(Error::Http(404))) => {}
        result => return result.map_err(read_error),
    }
    let mut retried = false;
    loop {
        let err = match create() {
            Err(err @ LogError::Dav(Error::Transport | Error::Http(200 | 204 | 404 | 412))) => err,
            result => return result.map_err(write_error),
        };
        match read() {
            // 写失败可能已经落盘；只有回读确认缺块才再尝试一次条件创建。
            Err(LogError::Dav(Error::Http(404))) if !retried => retried = true,
            Err(LogError::Dav(Error::Http(404))) => return Err(write_error(err)),
            result => return result.map_err(read_error),
        }
    }
}

fn transfer_object(
    keys: &Keys,
    output: impl std::io::Write,
    sha: &[u8; 32],
    length: u64,
    size: SyncChunkSize,
    mut fetch: impl FnMut(u32, usize) -> Result<Vec<u8>, LogError>,
) -> Result<(), LogError> {
    let mut request_error = None;
    let result = sync_crypto::join_object(keys, output, length, sha, size, |index, limit| {
        fetch(index, limit).map_err(|error| {
            request_error = Some(error);
            sync_crypto::Error::Io
        })
    });
    result.map_err(|error| request_error.unwrap_or(LogError::Object(error)))
}

fn layout_context(id: &str) -> String {
    format!("clipline/object-layout/v1/{id}")
}

fn layout_from_name(name: &str) -> Option<SyncChunkSize> {
    match name {
        "8" => Some(SyncChunkSize::Mb8),
        "20" => Some(SyncChunkSize::Mb20),
        "50" => Some(SyncChunkSize::Mb50),
        _ => name
            .strip_prefix('k')?
            .parse::<u16>()
            .ok()
            .and_then(SyncChunkSize::from_layout_kib),
    }
}

fn decode_layout(keys: &Keys, id: &str, wire: &[u8]) -> Result<SyncChunkSize, LogError> {
    let plain = keys
        .open(
            Kind::Manifest,
            layout_context(id).as_bytes(),
            wire,
            HEAD_LIMIT,
        )
        .map_err(LogError::Object)?;
    let bytes = plain.as_slice().try_into().map_err(|_| LogError::Head)?;
    let kib = u16::from_be_bytes(bytes);
    SyncChunkSize::from_layout_kib(kib).ok_or(LogError::Head)
}

fn verify_chunk(
    keys: &Keys,
    sha: &[u8; 32],
    size: SyncChunkSize,
    index: u32,
    limit: usize,
    wire: &[u8],
) -> Result<(), LogError> {
    if wire.len() != limit {
        return Err(LogError::Object(sync_crypto::Error::Limit));
    }
    let context = sync_crypto::chunk_context(&keys.object_id(sha), size, index);
    let _ = Zeroizing::new(
        keys.open(Kind::Object, &context, wire, limit)
            .map_err(LogError::Object)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::pull::pull_at_available_size;

    #[test]
    fn authenticated_custom_layout_restores_without_matching_local_setting() {
        for kib in [13, 1024, 32768] {
            assert_custom_layout_round_trip(kib);
        }
    }

    fn assert_custom_layout_round_trip(kib: u16) {
        use sha2::{Digest, Sha256};
        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Kib(kib);
        let data = vec![17; 140_000];
        let sha = Sha256::digest(&data).into();
        let id = object_name(&keys, &sha);
        let context = layout_context(&id);
        let marker = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &kib.to_be_bytes(),
                HEAD_LIMIT,
            )
            .unwrap();
        let layout = decode_layout(&keys, &id, &marker).unwrap();
        assert_eq!(layout, size);
        assert!(decode_layout(&keys, "another-object", &marker).is_err());
        let bad = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &7_u16.to_be_bytes(),
                HEAD_LIMIT,
            )
            .unwrap();
        assert!(decode_layout(&keys, &id, &bad).is_err());
        let mut chunks = Vec::new();
        sync_crypto::split_object(
            &keys,
            &data[..],
            data.len() as u64,
            &sha,
            size,
            |_, wire| {
                assert!(wire.len() <= size.wire_bytes());
                chunks.push(wire.to_vec());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            chunks.len() as u64,
            sync_crypto::chunk_count(data.len() as u64, size)
        );
        if kib == 13 {
            assert!(chunks.len() > 8);
        }
        let mut restored = Vec::new();
        pull_at_available_size(data.len() as u64, Some(layout), |size| {
            transfer_object(
                &keys,
                &mut restored,
                &sha,
                data.len() as u64,
                size,
                |idx, limit| {
                    let wire = &chunks[idx as usize];
                    verify_chunk(&keys, &sha, size, idx, limit, wire)?;
                    Ok(wire.clone())
                },
            )
        })
        .unwrap();
        assert_eq!(restored, data);
        assert!(verify_chunk(&keys, &sha, size, 1, chunks[0].len(), &chunks[0]).is_err());
    }

    #[test]
    fn object_transfer_retries_from_verified_source_and_rejects_reordered_chunks() {
        use sha2::{Digest, Sha256};
        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Mb8;
        let data = vec![17; 8_000_001];
        let length = data.len() as u64;
        let sha = Sha256::digest(&data).into();
        let mut chunks = Vec::new();
        sync_crypto::split_object(&keys, &data[..], length, &sha, size, |_, wire| {
            chunks.push(wire.to_vec());
            Ok(())
        })
        .unwrap();
        let cache = tempfile::tempdir().unwrap();
        assert!(matches!(
            receive_object(
                &keys,
                cache.path(),
                std::io::sink(),
                &sha,
                length,
                size,
                |idx, _| {
                    if idx == 1 {
                        Err(LogError::Dav(Error::Transport))
                    } else {
                        Ok(chunks[0].clone())
                    }
                },
                |_| {},
            ),
            Err(LogError::Dav(Error::Transport))
        ));
        let mut restored = Vec::new();
        let checked = std::cell::RefCell::new(Vec::new());
        receive_object(
            &keys,
            cache.path(),
            &mut restored,
            &sha,
            length,
            size,
            |idx, limit| {
                assert_eq!(
                    idx, 1,
                    "already verified block must not be downloaded again"
                );
                let chunk = &chunks[idx as usize];
                assert_eq!(chunk.len(), limit);
                Ok(chunk.clone())
            },
            |index| checked.borrow_mut().push(index),
        )
        .unwrap();
        assert_eq!(checked.into_inner(), [0, 1]);
        assert_eq!(restored, data);
        assert!(matches!(
            transfer_object(&keys, std::io::sink(), &sha, length, size, |idx, _| {
                Ok(chunks[1 - idx as usize].clone())
            }),
            Err(LogError::Object(_))
        ));
    }

    #[test]
    fn upload_resumes_four_existing_chunks_and_recovers_ambiguous_writes() {
        use sha2::{Digest, Sha256};
        use std::cell::RefCell;

        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Mb8;
        let data = vec![17; 40_000_001];
        let length = data.len() as u64;
        let sha = Sha256::digest(&data).into();
        let mut chunks = Vec::new();
        sync_crypto::split_object(&keys, &data[..], length, &sha, size, |_, wire| {
            chunks.push(wire.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(chunks.len(), 6);
        let remote = RefCell::new(chunks[..4].to_vec());
        let mut attempts = Vec::new();
        transfer_object(&keys, std::io::sink(), &sha, length, size, |index, _| {
            let index = index as usize;
            resume_object_chunk(
                || {
                    remote
                        .borrow()
                        .get(index)
                        .cloned()
                        .ok_or(LogError::Dav(Error::Http(404)))
                },
                || {
                    attempts.push(index);
                    assert_eq!(
                        remote.borrow().len(),
                        index,
                        "do not replace existing blocks"
                    );
                    if index == 4 && attempts.len() == 1 {
                        return Err(LogError::Dav(Error::Http(404)));
                    }
                    remote.borrow_mut().push(chunks[index].clone());
                    // 末块已存，但写入响应丢失。
                    if index == 5 {
                        return Err(LogError::Dav(Error::Transport));
                    }
                    Ok(chunks[index].clone())
                },
            )
        })
        .unwrap();
        assert_eq!(attempts, [4, 4, 5]);
        assert_eq!(remote.into_inner(), chunks);
    }

    #[test]
    fn upload_keeps_write_error_when_remote_chunk_remains_missing() {
        for (status, expected_attempts) in [(404, 2), (403, 1), (413, 1)] {
            let mut attempts = 0;
            let result = resume_object_chunk(
                || Err(LogError::Dav(Error::Http(404))),
                || {
                    attempts += 1;
                    Err(LogError::Dav(Error::Http(status)))
                },
            );
            assert_eq!(attempts, expected_attempts);
            assert!(
                matches!(result, Err(LogError::Stage("写入云端分块", _, cause))
                if matches!(*cause, LogError::Dav(Error::Http(code)) if code == status))
            );
        }
    }
}
