use super::{Endpoint, Error, LogError, Method};
use crate::db::sync::incoming::{IncomingDbExt as _, image_object};
use crate::sync_batch::Batch;
use crate::sync_crypto::{self, Keys};
use crate::sync_object::{ImageObject, object_name};
use clip_store::{db, settings::SyncChunkSize};
use std::{collections::BTreeSet, path::Path};

impl Endpoint {
    /// 固定本轮所见的远端水位；网络请求不持有数据库锁。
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
        walk_logs(
            after,
            head,
            |cursor| {
                if activity.stop_requested() {
                    return Err(LogError::Paused);
                }
                self.fetch_log(credentials, keys, device, cursor)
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
                        self.read_layout(credentials, keys, &object_name(keys, &object.sha))?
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

fn batch_images(batch: &Batch) -> Result<BTreeSet<ImageObject>, LogError> {
    let mut images = BTreeSet::new();
    for change in batch.changes() {
        images.extend(image_object(change).map_err(LogError::Apply)?);
    }
    Ok(images)
}

fn ensure_image(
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
