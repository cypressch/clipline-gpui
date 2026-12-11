//! 同步期间需要协调的清理与重置操作。

use ::sync::db::sync::SyncDbExt as _;
use clip_store::db;
use clip_store::maintenance;
use clip_store::paths::data_dir;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileCleanup {
    cards: Vec<(u64, String)>,
    cache: ::sync::sync_cache::FileCache,
}

impl FileCleanup {
    pub(crate) fn counts(&self) -> (usize, usize, usize, u64) {
        let (snapshots, objects, bytes) = self.cache.counts();
        (self.cards.len(), snapshots, objects, bytes)
    }
}

#[derive(Debug)]
pub(crate) enum FileCleanupError {
    Busy,
    Changed,
    Database,
}

fn scan_file_cleanup_at(root: &Path) -> Result<FileCleanup, FileCleanupError> {
    let cards = db::with(|db| db.file_cards())
        .and_then(Result::ok)
        .ok_or(FileCleanupError::Database)?;
    let mut failed = false;
    let cache = ::sync::sync_cache::FileCache::scan(root, |size, id| {
        match db::with(|db| db.dav_cache_sources(size.wire_bytes(), id)) {
            Some(Ok(rows)) => rows,
            _ => {
                failed = true;
                Vec::new()
            }
        }
    });
    if failed {
        return Err(FileCleanupError::Database);
    }
    Ok(FileCleanup { cards, cache })
}

fn with_sync_paused<T>(
    work: impl FnOnce() -> Result<T, FileCleanupError>,
) -> Result<T, FileCleanupError> {
    let _dav = ::sync::sync_dav::RUN
        .try_lock()
        .map_err(|_| FileCleanupError::Busy)?;
    let _lan = ::sync::sync_lan_service::TRANSFER
        .try_lock()
        .map_err(|_| FileCleanupError::Busy)?;
    work()
}

pub(crate) fn scan_file_cleanup() -> Result<FileCleanup, FileCleanupError> {
    with_sync_paused(|| scan_file_cleanup_at(&data_dir()))
}

pub(crate) fn clean_file_cards(
    expected: FileCleanup,
) -> Result<(usize, u64, bool), FileCleanupError> {
    let result = with_sync_paused(|| {
        let root = data_dir();
        let current = scan_file_cleanup_at(&root)?;
        if current != expected {
            return Err(FileCleanupError::Changed);
        }
        // 先提交卡片事务；磁盘删除失败不回滚卡片，而是报告未清完。
        let deleted = db::with(|db| db.delete_file_cards(&current.cards))
            .and_then(Result::ok)
            .ok_or(FileCleanupError::Database)?;
        if !deleted {
            return Err(FileCleanupError::Changed);
        }
        let (bytes, incomplete) = current.cache.remove();
        Ok((current.cards.len(), bytes, incomplete))
    });
    if result.is_ok() {
        clip_store::hooks::reload_from_disk();
    }
    result
}

/// 暂停 DAV 后清空历史，保留原错误提示。
pub fn wipe_history() -> Result<(usize, u64), String> {
    let _sync = ::sync::sync_dav::RUN
        .try_lock()
        .map_err(|_| ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, "settings.data.wipe_sync_busy"))?;
    maintenance::wipe_history(::sync::sync_worker::refresh_dav_badge)
}

/// 暂停 DAV 后重置本地数据。
pub fn reset() -> Result<(), String> {
    let _sync = ::sync::sync_dav::RUN
        .try_lock()
        .map_err(|_| ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, "settings.data.reset_sync_busy"))?;
    maintenance::reset(::sync::sync_worker::refresh_dav_badge)
}

/// 重启到新数据目录：拉起新进程后退出本进程。
///
/// 数据目录是进程启动时定死的（`OnceLock`），换目录只能重启。
pub fn restart_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("找不到自己的路径：{err}"))?;
    let child = std::process::Command::new(exe)
        .args(std::env::args().skip(1))
        .spawn()
        .map_err(|err| format!("重启失败：{err}"))?;
    // 新进程起来就退出本进程；退出前把子进程句柄放掉，不当它的父进程看守。
    std::mem::drop(child);
    std::process::exit(0);
    // `exit` 不返回，下面这行只为满足返回类型。
    #[allow(unreachable_code)]
    Ok(())
}
