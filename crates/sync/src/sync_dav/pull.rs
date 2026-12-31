use super::{
    Endpoint, Error, LogError,
    bundle::{Range, loose_after},
};
use super::{Method,bundle::{BUNDLE_MAX_BYTES,Bundle}};
#[cfg(test)]
use crate::db::sync::incoming::{IncomingDbExt as _, image_object};
use crate::sync_batch::Batch;
use crate::sync_crypto;
#[cfg(test)]
use crate::sync_object::object_name;
use crate::sync_crypto::Keys;
use crate::sync_object::ImageObject;
use clip_store::db;
use clip_store::settings::SyncChunkSize;
#[cfg(test)]
use std::collections::BTreeSet;
use std::path::Path;

impl Endpoint {
    // 升级专用。只读取已认证的旧日志，不上传、不整理、不访问对象目录。
    pub(super) fn import_archive(
        &self, credentials: (&str, &str), keys: &Keys, root: &str, local: &str,
        heads: &std::collections::BTreeMap<String, i64>,
    ) -> Result<(), LogError> {
        use crate::db::sync::{SyncDbExt as _, incoming::upgrade};
        for (device, &head) in heads {
            if device == local || head == 0 { continue; }
            let (target, after) = db::with(|db| {
                let target = db.dav_pull_target(root, device)?;
                Ok::<_, crate::db::sync::incoming::Error>((target, upgrade::pull_cursor(db.connection(), target, device)?))
            }).ok_or(LogError::DbUnavailable)?.map_err(LogError::Apply)?;
            let mut logs = LogReader::default();
            walk_logs(after, head, |cursor| {
                logs.fetch(keys, device, head, cursor,
                    || self.list_logs(credentials, device),
                    |after| self.fetch_log(credentials, keys, device, after),
                    |name| self.request_bounded(Method::Get, &["logs", device, name],
                        credentials, &[], BUNDLE_MAX_BYTES))
            }, |batch| {
                db::with(|db| upgrade::accept(db, target, device, batch))
                    .ok_or(LogError::DbUnavailable)?.map_err(LogError::Apply)?;
                clip_store::hooks::reload_from_disk();
                Ok(())
            })?;
        }
        Ok(())
    }

    /// 固定本轮所见的远端水位；网络请求不持有数据库锁。
    #[cfg(test)]
    pub(super) fn pull_into_db(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        (target, registered_target): (i64, i64),
        head: i64,
        activity: &crate::sync_activity::Round,
    ) -> Result<i64, LogError> {
        let after = db::with(|db| db.sync_pull_cursor(target, device))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Apply)?;
        let mut logs = LogReader::default();
        walk_logs(
            after,
            head,
            |cursor| {
                if activity.stop_requested() {
                    return Err(LogError::Paused);
                }
                logs.fetch(
                    keys,
                    device,
                    head,
                    cursor,
                    || self.list_logs(credentials, device),
                    |after| self.fetch_log(credentials, keys, device, after),
                    |name| {
                        self.request_bounded(
                            Method::Get,
                            &["logs", device, name],
                            credentials,
                            &[],
                            BUNDLE_MAX_BYTES,
                        )
                    },
                )
            },
            |batch| {
                let root = clip_store::paths::data_dir();
                let images = batch_images(batch)?;
                for object in &images {
                    let target = root.join(object.relative_path());
                    object.reuse_local(&root);
                    let layout = if target.exists() {
                        None
                    } else {
                        self.object_layout(credentials, keys, &object_name(keys, &object.sha))?
                    };
                    ensure_image(object, &target, layout, |size| {
                        self.pull_object(credentials, keys, &root, &target, object, size, activity)
                    })?;
                }
                db::with(|db| db.apply_sync_batch_with_images(target, device, batch, &images))
                    .ok_or(LogError::DbUnavailable)?
                    .map_err(LogError::Apply)?;
                // 即使 LAN 已带来同一张卡，云端拉取的确认水位也会改变角标。
                clip_store::hooks::reload_from_disk();
                activity.record_dav_pull(registered_target, batch);
                activity.committed(crate::sync_activity::Phase::Pull);
                Ok(())
            },
        )
    }

    pub(super) fn list_logs(
        &self,
        credentials: (&str, &str),
        device: &str,
    ) -> Result<Vec<String>, Error> {
        self.list_files(credentials, &["logs", device], |name| {
            loose_after(name).is_some() || Range::parse(name).is_some()
        })
    }

    /// 下载指定水位的日志，认证成功才交给入站应用。缺块不是已同步。
    pub(super) fn fetch_log(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        after: i64,
    ) -> Result<Batch, LogError> {
        let size = SyncChunkSize::Mb20;
        let wire = self
            .log_request(credentials, device, after, size, Method::Get, &[])
            .map_err(LogError::Dav)?;
        Batch::open(keys, device, after, size, &wire).map_err(LogError::Batch)
    }
}

#[derive(Default)]
struct LogReader {
    listing: Option<Vec<String>>,
    bundle: Option<Bundle>,
    refreshed: bool,
}

impl LogReader {
    fn fetch(
        &mut self,
        keys: &Keys,
        device: &str,
        head: i64,
        cursor: i64,
        mut list: impl FnMut() -> Result<Vec<String>, Error>,
        mut loose: impl FnMut(i64) -> Result<Batch, LogError>,
        mut get_bundle: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Batch, LogError> {
        if let Some(bundle) = &self.bundle
            && bundle.range.covers(cursor)
        {
            return bundle.batch(keys, device, cursor);
        }
        self.bundle = None;
        let missing = || LogError::Dav(Error::Http(404));
        match loose(cursor) {
            Err(LogError::Dav(Error::Http(404))) => {}
            result => return result,
        }
        let loose_name = format!("{cursor}.log.enc");
        let mut retried_loose = false;
        let mut bundle_gets = 0;
        let mut missing_bundle = None;
        loop {
            let cached = self.listing.is_some();
            if !cached {
                self.listing = Some(list().map_err(LogError::Dav)?);
            }
            let names = self.listing.as_deref().unwrap_or_default();
            let mut stale = false;
            if !retried_loose && names.iter().any(|name| name == &loose_name) {
                retried_loose = true;
                match loose(cursor) {
                    Err(LogError::Dav(Error::Http(404))) => stale = true,
                    result => return result,
                }
            }
            let missing_name = missing_bundle.as_deref();
            let candidates = |retry_missing| {
                names.iter().filter_map(move |name| {
                    if (missing_name == Some(name.as_str())) != retry_missing {
                        return None;
                    }
                    Range::parse(name)
                        .filter(|range| range.covers(cursor))
                        .map(|range| (name, range))
                })
            };
            let mut missing_on_this_list = None;
            for (name, range) in candidates(false).chain(candidates(true)) {
                if bundle_gets == 2 {
                    return Err(missing());
                }
                bundle_gets += 1;
                match get_bundle(name) {
                    Ok(wire) => {
                        let bundle = Bundle::open(keys, device, range, wire)?;
                        bundle.check_head(head)?;
                        let batch = bundle.batch(keys, device, cursor)?;
                        self.bundle = Some(bundle);
                        return Ok(batch);
                    }
                    Err(Error::Http(404)) => {
                        stale = true;
                        missing_on_this_list = Some(name.clone());
                        if !self.refreshed {
                            break;
                        }
                    }
                    Err(error) => return Err(LogError::Dav(error)),
                }
            }
            // 缓存来自先前水位时，即使没有候选，也可能是目录刚完成整理。
            if self.refreshed || !(stale || cached) || bundle_gets == 2 {
                return Err(missing());
            }
            missing_bundle = missing_on_this_list;
            self.refreshed = true;
            self.listing = None;
        }
    }
}

#[cfg(test)]
fn batch_images(batch: &Batch) -> Result<BTreeSet<ImageObject>, LogError> {
    let mut images = BTreeSet::new();
    for change in batch.changes() {
        images.extend(image_object(change).map_err(LogError::Apply)?);
    }
    Ok(images)
}

pub(super) fn ensure_image(
    object: &ImageObject,
    target: &Path,
    layout: Option<SyncChunkSize>,
    download: impl FnMut(SyncChunkSize) -> Result<(), LogError>,
) -> Result<(), LogError> {
    match std::fs::File::open(target) {
        Ok(mut file) => {
            use std::io::Seek;
            object.verify_format(&mut file).map_err(LogError::Object)?;
            file.rewind()
                .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
            return object.verify(file).map_err(LogError::Object);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(LogError::Object(sync_crypto::Error::Io)),
    }
    std::fs::create_dir_all(
        target
            .parent()
            .ok_or(LogError::Object(sync_crypto::Error::Io))?,
    )
    .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
    pull_at_available_size(object.bytes, layout, download)
}

pub(super) fn pull_at_available_size(
    bytes: u64,
    layout: Option<SyncChunkSize>,
    mut download: impl FnMut(SyncChunkSize) -> Result<(), LogError>,
) -> Result<(), LogError> {
    if let Some(size) = layout {
        return download(size);
    }
    // 仅缺块允许尝试其他档位，认证失败不降级。
    for size in [SyncChunkSize::Mb8, SyncChunkSize::Mb20, SyncChunkSize::Mb50] {
        if !sync_crypto::fits_object(bytes, size) {
            continue;
        }
        match download(size) {
            Err(LogError::Dav(Error::Http(404))) => continue,
            result => return result,
        }
    }
    Err(LogError::Dav(Error::Http(404)))
}

pub(crate) fn walk_logs(
    mut after: i64,
    head: i64,
    mut fetch: impl FnMut(i64) -> Result<Batch, LogError>,
    mut apply: impl FnMut(&Batch) -> Result<(), LogError>,
) -> Result<i64, LogError> {
    if after < 0 || head < after {
        return Err(LogError::Diverged);
    }
    while after < head {
        let batch = fetch(after)?;
        let cursor = batch.cursor();
        if batch.after() != after || cursor <= after || cursor > head {
            return Err(LogError::Diverged);
        }
        apply(&batch)?;
        after = cursor;
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sync::SyncDbExt as _;

    #[test]
    fn bundle_replay_resumes_at_original_boundaries_and_reuses_one_download() {
        use super::super::bundle::test_blocks;
        use std::cell::Cell;
        let keys = Keys::expand(&[44; 32]).unwrap();
        let mut blocks = test_blocks(&keys, 3).into_iter();
        let mut bundle = blocks.next().unwrap();
        let middle = bundle.range.end;
        assert!(bundle.append(&blocks.next().unwrap()));
        let tail = bundle.range.end;
        assert!(bundle.append(&blocks.next().unwrap()));
        let wire = bundle.seal(&keys, "sender").unwrap();
        for (start, head, expected) in [
            (0, bundle.range.end, vec![0, middle, tail]),
            (middle, bundle.range.end, vec![middle, tail]),
            (tail, bundle.range.end, vec![tail]),
            (0, tail, vec![0, middle]),
        ] {
            let mut reader = LogReader::default();
            let mut applied = Vec::new();
            let reads = Cell::new(0);
            let end = walk_logs(
                start,
                head,
                |cursor| {
                    reader.fetch(
                        &keys,
                        "sender",
                        head,
                        cursor,
                        || Ok(vec![bundle.range.name()]),
                        |cursor| {
                            assert_eq!(cursor, start);
                            Err(LogError::Dav(Error::Http(404)))
                        },
                        |_| {
                            reads.set(reads.get() + 1);
                            Ok(wire.clone())
                        },
                    )
                },
                |batch| {
                    applied.push(batch.after());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(end, head);
            assert_eq!(applied, expected);
            assert_eq!(reads.get(), 1);
        }
        for (start, head) in [(middle - 1, bundle.range.end), (0, middle - 1)] {
            assert!(matches!(
                walk_logs(
                    start,
                    head,
                    |cursor| LogReader::default().fetch(
                        &keys,
                        "sender",
                        head,
                        cursor,
                        || Ok(vec![bundle.range.name()]),
                        |_| Err(LogError::Dav(Error::Http(404))),
                        |_| Ok(wire.clone()),
                    ),
                    |_| panic!("invalid frame boundary must not be applied")
                ),
                Err(LogError::Diverged)
            ));
        }
    }

    #[test]
    fn missing_bundle_refreshes_once_and_loose_hits_do_not_list() {
        use super::super::bundle::test_blocks;
        use std::cell::Cell;
        let keys = Keys::expand(&[44; 32]).unwrap();
        let block = test_blocks(&keys, 1).pop().unwrap();
        let head = block.range.end;
        let wire = block.seal(&keys, "sender").unwrap();
        let mut reader = LogReader::default();
        reader
            .fetch(
                &keys,
                "sender",
                head,
                0,
                || panic!("loose hit"),
                |after| block.batch(&keys, "sender", after),
                |_| panic!("loose hit"),
            )
            .unwrap();

        for recovers in [true, false] {
            let mut reader = LogReader::default();
            let lists = Cell::new(0);
            let gets = Cell::new(0);
            let mut applied = false;
            let result = walk_logs(
                0,
                head,
                |after| {
                    reader.fetch(
                        &keys,
                        "sender",
                        head,
                        after,
                        || {
                            lists.set(lists.get() + 1);
                            Ok(vec![block.range.name()])
                        },
                        |_| Err(LogError::Dav(Error::Http(404))),
                        |_| {
                            gets.set(gets.get() + 1);
                            if recovers && gets.get() == 2 {
                                Ok(wire.clone())
                            } else {
                                Err(Error::Http(404))
                            }
                        },
                    )
                },
                |_| {
                    applied = true;
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), recovers);
            assert_eq!(applied, recovers);
            assert_eq!((lists.get(), gets.get()), (2, 2));
        }
    }

    #[test]
    fn image_download_falls_back_only_for_missing_chunks_and_reuses_verified_file() {
        use sha2::{Digest, Sha256};
        let png = b"\x89PNG\r\n\x1a\n";
        let object = ImageObject::new(
            &format!("{:x}", Sha256::digest(png)),
            png.len() as u64,
            "image/png",
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(object.relative_path());
        let mut calls = Vec::new();
        let result = ensure_image(&object, &path, None, |size| {
            calls.push(size);
            if size == SyncChunkSize::Mb8 {
                Err(LogError::Dav(Error::Http(404)))
            } else {
                Err(LogError::Object(sync_crypto::Error::Authentication))
            }
        });
        assert!(matches!(
            result,
            Err(LogError::Object(sync_crypto::Error::Authentication))
        ));
        assert_eq!(calls, [SyncChunkSize::Mb8, SyncChunkSize::Mb20]);
        assert!(!path.exists());
        std::fs::write(&path, png).unwrap();
        ensure_image(&object, &path, None, |_| {
            panic!("valid image must be reused")
        })
        .unwrap();
        std::fs::write(&path, b"GIF89a..").unwrap();
        assert!(matches!(
            ensure_image(&object, &path, None, |_| panic!("must not overwrite")),
            Err(LogError::Object(sync_crypto::Error::Authentication))
        ));
    }

    #[test]
    fn pull_stops_at_committed_batch_on_failure_and_resumes_from_it() {
        let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut db = db;
        db.start_sync_journal().unwrap();
        use clip_core::model::{ClipItem, Kind};
        let mut item = ClipItem::fresh(1, Kind::Text, "one".into(), None, vec![], 1, None, None);
        db.insert_item(&mut item, "one").unwrap();
        let size = SyncChunkSize::Mb8;
        let first = Batch::read(&db, 0, size).unwrap().unwrap();
        let mut item = ClipItem::fresh(2, Kind::Text, "two".into(), None, vec![], 2, None, None);
        db.insert_item(&mut item, "two").unwrap();
        let second = Batch::read(&db, first.cursor(), size).unwrap().unwrap();
        let keys = Keys::expand(&[34; 32]).unwrap();
        let wire = [
            first.seal(&keys, "sender", size).unwrap(),
            second.seal(&keys, "sender", size).unwrap(),
        ];
        let fetch = |cursor| {
            Batch::open(
                &keys,
                "sender",
                cursor,
                SyncChunkSize::Mb20,
                &wire[usize::from(cursor != 0)],
            )
            .map_err(LogError::Batch)
        };
        let mut confirmed = 0;
        let head = second.cursor();
        let failed = walk_logs(0, head, fetch, |batch| {
            if batch.cursor() == head {
                return Err(LogError::Dav(Error::Transport));
            }
            confirmed = batch.cursor();
            Ok(())
        });
        assert!(failed.is_err());
        assert_eq!(confirmed, first.cursor());
        assert_eq!(
            walk_logs(confirmed, head, fetch, |batch| {
                assert_eq!(batch.after(), confirmed);
                Ok(())
            })
            .unwrap(),
            head
        );
        assert!(matches!(
            walk_logs(confirmed, confirmed - 1, fetch, |_| panic!(
                "regressed head"
            )),
            Err(LogError::Diverged)
        ));
    }
}
