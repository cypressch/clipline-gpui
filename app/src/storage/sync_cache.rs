//! 本地密文回收。文件快照和同步图片可能是唯一副本，不按年龄删除。

use crate::storage::db::sync::SyncDbExt as _;
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime},
};

use sha2::{Digest, Sha256};

use clip_store::settings::SyncChunkSize;

const INTERVAL: Duration = Duration::from_secs(24 * 3600);
const RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);
const SETTLE: Duration = Duration::from_secs(3);
static WORKER: Mutex<Option<(thread::Thread, SyncChunkSize, Instant)>> = Mutex::new(None);

pub(super) fn wake(size: SyncChunkSize) {
    let Ok(mut worker) = WORKER.lock() else {
        return;
    };
    if let Some((thread, selected, changed)) = worker.as_mut() {
        if *selected != size {
            *selected = size;
            *changed = Instant::now();
            thread.unpark();
        }
    } else if let Ok(handle) = thread::Builder::new()
        .name("clipline-sync-cache".into())
        .spawn(run)
    {
        *worker = Some((handle.thread().clone(), size, Instant::now()));
    } else {
        eprintln!("无法启动同步缓存回收");
    }
}

fn run() {
    let root = clip_store::paths::data_dir();
    let mut applied = None;
    let mut next_periodic = Instant::now();
    loop {
        let Some((size, changed)) = WORKER
            .lock()
            .ok()
            .and_then(|worker| worker.as_ref().map(|(_, size, changed)| (*size, *changed)))
        else {
            return;
        };
        let switched = applied != Some(changed);
        let due = if switched {
            changed + SETTLE
        } else {
            next_periodic
        };
        let delay = due.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            thread::park_timeout(delay);
        } else if sweep(&root, size, switched) {
            applied = Some(changed);
            next_periodic = Instant::now() + INTERVAL;
        } else {
            thread::park_timeout(SETTLE);
        }
    }
}

// 与收发共用串行锁。正在传输则交由后台线程稍后重试。
fn sweep(root: &Path, keep: SyncChunkSize, switched: bool) -> bool {
    let Ok(_dav) = super::sync_dav::RUN.try_lock() else {
        return false;
    };
    // 老版本 LAN 与 WebDAV 共用 8 MB 缓存目录。
    let Ok(_lan) = super::sync_lan_service::TRANSFER.try_lock() else {
        return false;
    };
    sweep_at(root, keep, switched, SystemTime::now(), |size, id| {
        clip_store::db::with(|db| db.dav_cache_sources(size.wire_bytes(), id))
            .and_then(Result::ok)
            .unwrap_or_default()
    });
    true
}

fn sweep_at(
    root: &Path,
    keep: SyncChunkSize,
    switched: bool,
    now: SystemTime,
    sources: impl Fn(SyncChunkSize, &str) -> Vec<(String, i64)>,
) {
    let sync = root.join("sync");
    if !plain_dir(root) || !plain_dir(&sync) {
        return;
    }
    for layout in dirs(&sync.join("objects-v1")) {
        let name = layout.file_name();
        let Some(size) = name.to_str().and_then(parse_layout) else {
            continue;
        };
        for entry in dirs(&layout.path()) {
            let name = entry.file_name();
            let Some(id) = name.to_str().filter(|id| hex(id, 32)) else {
                continue;
            };
            let path = entry.path();
            if discardable(&path, now, switched && size != keep) {
                let candidates = sources(size, id);
                if !candidates.is_empty()
                    && candidates.iter().all(|(sha, bytes)| {
                        u64::try_from(*bytes).is_ok_and(|bytes| source_exists(root, sha, bytes))
                    })
                {
                    log_discard(&path);
                }
            }
        }
        let _ = fs::remove_dir(layout.path());
    }
    for entry in dirs(&sync.join("downloads-v1")) {
        let name = entry.file_name();
        let Some((id, tail)) = name.to_str().and_then(|name| name.split_once('-')) else {
            continue;
        };
        let Some((layout, len)) = tail.split_once('-') else {
            continue;
        };
        if hex(id, 32)
            && parse_layout(layout).is_some()
            && len.parse::<u64>().is_ok()
            && discardable(&entry.path(), now, false)
        {
            log_discard(&entry.path());
        }
    }
}

fn parse_layout(name: &str) -> Option<SyncChunkSize> {
    let size = match name {
        "8" => SyncChunkSize::Mb8,
        "20" => SyncChunkSize::Mb20,
        "50" => SyncChunkSize::Mb50,
        _ => SyncChunkSize::from_layout_kib(name.strip_prefix('k')?.parse().ok()?)?,
    };
    (name == size.layout()).then_some(size)
}

fn hex(name: &str, len: usize) -> bool {
    name.len() == len
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn plain_metadata(path: &Path) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("reparse point"));
    }
    Ok(meta)
}

fn plain_dir(path: &Path) -> bool {
    plain_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn dirs(parent: &Path) -> impl Iterator<Item = fs::DirEntry> {
    plain_dir(parent)
        .then(|| fs::read_dir(parent).ok())
        .flatten()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| plain_dir(&entry.path()))
}

fn discardable(path: &Path, now: SystemTime, obsolete: bool) -> bool {
    let expired = |meta: Metadata| {
        obsolete
            || meta
                .modified()
                .ok()
                .and_then(|time| now.duration_since(time).ok())
                .is_some_and(|age| age >= RETENTION)
    };
    plain_metadata(path).is_ok_and(&expired)
        && fs::read_dir(path).is_ok_and(|mut entries| {
            entries.all(|entry| {
                entry.is_ok_and(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.strip_suffix(".blk"))
                        .is_some_and(|name| name.parse::<u32>().is_ok())
                        && plain_metadata(&entry.path())
                            .is_ok_and(|meta| meta.is_file() && expired(meta))
                })
            })
        })
}

fn discard(path: &Path) -> io::Result<()> {
    // 先移出可读的缓存路径，清理失败也不会留下一个看似齐全的半套对象。
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let trash = tempfile::tempdir_in(parent)?;
    fs::rename(path, trash.path().join("blocks"))?;
    trash.close()
}

fn log_discard(path: &Path) {
    if let Err(err) = discard(path) {
        eprintln!("同步密文缓存清理未完成：{err}");
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileCache {
    snapshots: BTreeMap<PathBuf, u64>,
    objects: BTreeMap<PathBuf, u64>,
}

impl FileCache {
    pub(super) fn scan(
        root: &Path,
        mut sources: impl FnMut(SyncChunkSize, &str) -> Vec<(String, i64)>,
    ) -> Self {
        let mut plan = Self {
            snapshots: BTreeMap::new(),
            objects: BTreeMap::new(),
        };
        let sync = root.join("sync");
        if !plain_dir(root) || !plain_dir(&sync) {
            return plan;
        }
        let mut verified = BTreeMap::new();
        let files = sync.join("files-v1");
        if let Some(entries) = plain_dir(&files)
            .then(|| fs::read_dir(&files).ok())
            .flatten()
        {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(sha) = name
                    .to_str()
                    .and_then(|n| n.strip_suffix(".bin"))
                    .filter(|sha| hex(sha, 64))
                else {
                    continue;
                };
                let path = entry.path();
                let Ok(meta) = plain_metadata(&path) else {
                    continue;
                };
                let mut magic = [0; 8];
                if meta.is_file()
                    && meta.len() <= super::sync_crypto::object_limit(SyncChunkSize::Mb50)
                    && File::open(&path)
                        .and_then(|mut f| f.read_exact(&mut magic))
                        .is_ok()
                    && &magic == b"CLFILES1"
                    && content_matches(&path, sha, meta.len())
                {
                    verified.insert(sha.to_owned(), meta.len());
                    plan.snapshots.insert(path, meta.len());
                }
            }
        }
        for layout in dirs(&sync.join("objects-v1")) {
            let Some(size) = layout.file_name().to_str().and_then(parse_layout) else {
                continue;
            };
            for entry in dirs(&layout.path()) {
                let name = entry.file_name();
                let Some(id) = name.to_str().filter(|id| hex(id, 32)) else {
                    continue;
                };
                let path = entry.path();
                let rows = sources(size, id);
                // 无记录或含多个来源时不猜测，避免误删图片和未识别对象。
                if let [(sha, bytes)] = rows.as_slice()
                    && u64::try_from(*bytes)
                        .ok()
                        .is_some_and(|len| verified.get(sha) == Some(&len))
                    && discardable(&path, SystemTime::now(), true)
                    && let Ok(entries) = fs::read_dir(&path)
                    && let Ok(bytes) = entries
                        .map(|e| plain_metadata(&e?.path()).map(|m| m.len()))
                        .sum::<io::Result<u64>>()
                {
                    plan.objects.insert(path, bytes);
                }
            }
        }
        plan
    }

    pub(super) fn counts(&self) -> (usize, usize, u64) {
        (
            self.snapshots.len(),
            self.objects.len(),
            self.snapshots.values().chain(self.objects.values()).sum(),
        )
    }

    pub(super) fn remove(self) -> (u64, bool) {
        let mut freed = 0;
        let mut incomplete = false;
        for (path, bytes) in self.objects {
            match discard(&path) {
                Ok(()) => freed += bytes,
                Err(_) => incomplete = true,
            }
        }
        // 保留来源快照，便于失败后重新识别尚未清掉的对应分块。
        if !incomplete {
            for (path, bytes) in self.snapshots {
                match fs::remove_file(path) {
                    Ok(()) => freed += bytes,
                    Err(_) => incomplete = true,
                }
            }
        }
        (freed, incomplete)
    }
}

fn source_exists(root: &Path, sha: &str, bytes: u64) -> bool {
    if !hex(sha, 64) || bytes > super::sync_crypto::object_limit(SyncChunkSize::Mb50) {
        return false;
    }
    let sync = root.join("sync");
    let file_dir = sync.join("files-v1");
    if plain_dir(&file_dir) && content_matches(&file_dir.join(format!("{sha}.bin")), sha, bytes) {
        return true;
    }
    let data = root.join("data");
    let images = data.join("images");
    let thumb = images.join("thumb");
    for (base, allowed) in [
        (sync.join("images-v1"), true),
        (images.clone(), plain_dir(&data)),
        (thumb, plain_dir(&data) && plain_dir(&images)),
    ] {
        if !allowed || !plain_dir(&base) {
            continue;
        }
        let bucket = base.join(&sha[..2]);
        if plain_dir(&bucket)
            && ["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif", "tiff"]
                .into_iter()
                .any(|ext| content_matches(&bucket.join(format!("{sha}.{ext}")), sha, bytes))
        {
            return true;
        }
    }
    false
}

fn content_matches(path: &Path, sha: &str, bytes: u64) -> bool {
    if !plain_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == bytes) {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    io::copy(&mut file.take(bytes + 1), &mut hash).is_ok_and(|len| len == bytes)
        && format!("{:x}", hash.finalize()) == sha
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const UNKNOWN: &str = "fedcba9876543210fedcba9876543210";

    fn cache(root: &Path, relative: &str) -> std::path::PathBuf {
        let path = root.join("sync").join(relative);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("0.blk"), b"ciphertext fixture").unwrap();
        path
    }

    #[test]
    fn file_cleanup_removes_only_verified_file_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = b"CLFILES1 snapshot fixture";
        let sha = format!("{:x}", Sha256::digest(source));
        let files = root.join("sync/files-v1");
        fs::create_dir_all(&files).unwrap();
        let snapshot = files.join(format!("{sha}.bin"));
        fs::write(&snapshot, source).unwrap();
        let unverified = files.join(format!("{}.bin", "0".repeat(64)));
        fs::write(&unverified, source).unwrap();
        let file = cache(root, &format!("objects-v1/k1024/{ID}"));
        let image = cache(root, &format!("objects-v1/k1024/{UNKNOWN}"));
        let unknown = cache(root, &format!("objects-v1/8/{UNKNOWN}"));
        let cache = FileCache::scan(root, |size, id| match (size.layout().as_str(), id) {
            ("k1024", ID) => vec![(sha.clone(), source.len() as i64)],
            ("k1024", UNKNOWN) => vec![("1".repeat(64), 12)],
            _ => vec![],
        });
        let (snapshots, objects, bytes) = cache.counts();
        assert_eq!((snapshots, objects), (1, 1));
        assert_eq!(bytes, (source.len() + b"ciphertext fixture".len()) as u64);
        assert_eq!(cache.remove(), (bytes, false));
        assert!(!file.exists() && !snapshot.exists());
        assert!(image.exists() && unknown.exists() && unverified.exists());
    }

    #[test]
    fn switch_reclaims_only_old_send_layouts_with_verified_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = cache(root, &format!("objects-v1/k13/{ID}"));
        let current = cache(root, &format!("objects-v1/k32768/{ID}"));
        let unknown = cache(root, &format!("objects-v1/8/{UNKNOWN}"));
        let partial = cache(root, &format!("downloads-v1/{ID}-k13-3"));
        let sha = format!("{:x}", Sha256::digest(b"abc"));
        let files = root.join("sync/files-v1");
        fs::create_dir(&files).unwrap();
        let source = files.join(format!("{sha}.bin"));
        fs::write(&source, b"bad").unwrap();
        let candidates = |_, id: &str| {
            if id == ID {
                vec![(sha.clone(), 3)]
            } else {
                vec![]
            }
        };
        let keep = SyncChunkSize::custom(32768);
        sweep_at(root, keep, true, SystemTime::now(), candidates);
        assert!(old.exists());
        fs::write(&source, b"abc").unwrap();
        sweep_at(root, keep, true, SystemTime::now(), candidates);
        assert!(!old.exists());
        assert!(current.exists() && unknown.exists() && partial.exists());
        assert_eq!(fs::read(source).unwrap(), b"abc");
    }

    #[test]
    fn periodic_sweep_expires_downloads_but_keeps_recent_or_unrecognized_contents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let expired = cache(root, &format!("downloads-v1/{ID}-8-12"));
        let fresh = cache(root, &format!("downloads-v1/{ID}-k32768-12"));
        let foreign = cache(root, &format!("downloads-v1/{UNKNOWN}-50-12"));
        fs::write(foreign.join("notes.txt"), b"not a block").unwrap();
        let keep = SyncChunkSize::custom(1024);
        let now = SystemTime::now();
        sweep_at(root, keep, false, now, |_, _| vec![]);
        assert!(expired.exists() && fresh.exists());
        File::options()
            .write(true)
            .open(fresh.join("0.blk"))
            .unwrap()
            .set_modified(now + RETENTION)
            .unwrap();
        sweep_at(
            root,
            keep,
            false,
            now + RETENTION + Duration::from_secs(60),
            |_, _| vec![],
        );
        assert!(!expired.exists());
        assert!(fresh.exists() && foreign.exists());
    }
}
