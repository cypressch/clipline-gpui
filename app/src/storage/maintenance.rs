//! 数据管理：概览统计、失效文件清理、清空历史、重置、数据目录迁移。
//!
//! 这里是「会删东西」的地方，所以每条路都分两步：先只读地数一遍（`scan` / `collect`），
//! 再由调用方二次确认后才真删（`clean` / `wipe` / `reset`）。界面不直接碰 `db`。
//!
//! 口径：
//! - 失效卡判定与绳上「整理」同一套（`line::cards::item_invalid`，只看文件头魔数）；
//! - 孤儿资源与启动时那轮 `sweep_orphans` 同一套，且都先过 `blob_in_use`；
//! - 重置**不留备份**：这是主人拍板的口径，备份反而会让人以为能退回去。

use std::path::{Path, PathBuf};

use clip_core::model::Kind;
use crate::storage::{self, Settings, db};

/// 内存硬指标上限（字节）：主人拍板 50MB，看板与文档同步口径。
pub const MEMORY_BUDGET: u64 = 50 * 1024 * 1024;

/// 数据概览的全部数字（一次统计算齐，界面只读不重算）。
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// 存活卡片数。
    pub live: usize,
    /// 收藏数。
    pub pinned: usize,
    /// 已分类数。
    pub categorized: usize,
    /// 等待回收的数据（软删行）。
    pub reclaimable: usize,
    /// 五个类型的条数，顺序：文字 / 链接 / 颜色 / 图片 / 文件。
    pub kinds: [usize; 5],
    /// 来源分布（降序，最多前 8 项）与「其它」的条数。
    pub sources: Vec<(String, usize)>,
    /// 来源分布里被并成「其它」的条数。
    pub sources_rest: usize,
    /// 来源分布里的应用个数（含「其它」里的）。
    pub source_apps: usize,
    /// 分类分布（降序）。
    pub categories: Vec<(String, usize)>,
    /// 未分类条数。
    pub uncategorized: usize,
    /// 数据库主文件字节。
    pub db_bytes: u64,
    /// WAL 字节（`-wal` + `-shm`）。
    pub wal_bytes: u64,
    /// 图片原图字节。
    pub image_bytes: u64,
    /// 缩略图字节。
    pub thumb_bytes: u64,
    /// 数据目录里其它文件字节。
    pub other_bytes: u64,
    /// 进程工作集字节。
    pub mem_working_set: u64,
    /// 进程私用字节。
    pub mem_private: u64,
    /// 图片解码缓存当前字节。
    pub cache_bytes: usize,
    /// 图片解码缓存预算字节。
    pub cache_budget: usize,
}

impl Stats {
    /// 存储总计（数据库 + WAL + 原图 + 缩略图 + 其它）。
    pub fn storage_total(&self) -> u64 {
        self.db_bytes + self.wal_bytes + self.image_bytes + self.thumb_bytes + self.other_bytes
    }

    /// 工作集是否已经超过硬指标（看板要把超出的数字变色）。
    pub fn over_budget(&self) -> bool {
        self.mem_working_set > MEMORY_BUDGET
    }
}

/// 一次「扫描」的结果：只有数字，没有删任何东西。
#[derive(Clone, Copy, Debug, Default)]
pub struct Scan {
    /// 失效卡片数（图片文件坏了 / 文件卡源文件全没了）。
    pub cards: usize,
    /// 没人引用的资源行数。
    pub orphans: usize,
    /// 这些孤儿文件加起来多少字节。
    pub orphan_bytes: u64,
    /// 盘上没人认领的文件数（不在 asset 表里，`sweep_orphans` 会删）。
    pub stray_files: usize,
}

/// 一次「清理」的结果。
#[derive(Clone, Copy, Debug, Default)]
pub struct Cleaned {
    /// 删掉的失效卡片数。
    pub cards: usize,
    /// 删掉的孤儿资源行数。
    pub rows: usize,
    /// 删掉的文件数。
    pub files: usize,
    /// 释放的字节数。
    pub freed: u64,
}

/// 统计一次概览。扫目录 + 读进程内存，几十毫秒级，放在后台线程里跑。
pub fn collect() -> Stats {
    let root = storage::data_dir();
    let mut stats = Stats::default();

    if let Some(counts) = db::with(|db| db.overview_counts()) {
        stats.live = counts.0;
        stats.pinned = counts.1;
        stats.categorized = counts.2;
        stats.reclaimable = counts.3;
    }
    if let Some(kinds) = db::with(|db| db.kind_counts()) {
        for (slot, (_, count)) in kinds.iter().enumerate() {
            stats.kinds[slot] = *count;
        }
    }
    let apps = db::with(|db| db.source_counts()).unwrap_or_default();
    stats.source_apps = apps.iter().filter(|(name, _)| !name.is_empty()).count();
    // 前 8 个单列，余下并成「其它」；没记来源的那些（空名字）单独计入「未采集」。
    let mut rest = 0usize;
    for (name, count) in &apps {
        if name.is_empty() {
            continue;
        }
        if stats.sources.len() < 8 {
            stats.sources.push((name.clone(), *count));
        } else {
            rest += count;
        }
    }
    stats.sources_rest = rest;
    let categories = db::with(|db| db.category_tally()).unwrap_or_default();
    stats.uncategorized = stats
        .live
        .saturating_sub(categories.iter().map(|(_, n)| *n).sum::<usize>());
    stats.categories = categories;

    let sizes = dir_sizes(&root);
    stats.db_bytes = sizes.0;
    stats.wal_bytes = sizes.1;
    stats.image_bytes = sizes.2;
    stats.thumb_bytes = sizes.3;
    stats.other_bytes = sizes.4;

    let (working_set, private) = process_memory();
    stats.mem_working_set = working_set;
    stats.mem_private = private;
    stats.cache_bytes = crate::line::peekimg::cached_bytes();
    stats.cache_budget = crate::line::peekimg::DEFAULT_BUDGET;
    stats
}

/// 数据目录各部分的字节数：`(库, WAL, 原图, 缩略图, 其它)`。
fn dir_sizes(root: &Path) -> (u64, u64, u64, u64, u64) {
    let owned = root.to_path_buf();
    let handle = std::thread::Builder::new()
        .name("clipline-dirsize".to_string())
        .spawn(move || measure_dir(&owned))
        .ok();
    match handle.and_then(|join| join.join().ok()) {
        Some(sizes) => sizes,
        None => measure_dir(root),
    }
}

/// 真正的目录测量（万级文件也只是几十毫秒，但单独起线程免得雨天卡首帧）。
fn measure_dir(root: &Path) -> (u64, u64, u64, u64, u64) {
    let db_path = root.join("clipline.sqlite3");
    let db_bytes = std::fs::metadata(&db_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let wal_bytes = ["-wal", "-shm"]
        .iter()
        .map(|suffix| {
            let mut path = db_path.clone().into_os_string();
            path.push(suffix);
            std::fs::metadata(PathBuf::from(path))
                .map(|meta| meta.len())
                .unwrap_or(0)
        })
        .sum();
    let images = root.join("data").join("images");
    let mut image_bytes = 0u64;
    let mut thumb_bytes = 0u64;
    if let Ok(entries) = images.read_dir() {
        for entry in entries.flatten() {
            let path = entry.path();
            let total = tree_bytes(&path);
            if path.is_dir() && path.file_name().and_then(|name| name.to_str()) == Some("thumb") {
                thumb_bytes += total;
            } else {
                image_bytes += total;
            }
        }
    }
    let total = tree_bytes(root);
    let other_bytes = total.saturating_sub(db_bytes + wal_bytes + image_bytes + thumb_bytes);
    (db_bytes, wal_bytes, image_bytes, thumb_bytes, other_bytes)
}

/// 一个文件或整棵目录的字节数。
fn tree_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| tree_bytes(&entry.path()))
        .sum()
}

/// 进程内存：`(工作集, 私用)` 字节；读不到返回 `(0, 0)`。
fn process_memory() -> (u64, u64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: 计数器结构由本函数持有，句柄是当前进程的伪句柄，不涉及所有权转移。
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.is_ok();
    if !ok {
        return (0, 0);
    }
    (
        counters.WorkingSetSize as u64,
        counters.PagefileUsage as u64,
    )
}

/// 只读扫描：失效卡、孤儿资源、盘上没人认领的文件。
pub fn scan() -> Scan {
    let root = storage::data_dir();
    let items = db::with(|db| db.load_items()).unwrap_or_default();
    let cards = items
        .iter()
        .filter(|item| crate::line::cards::item_invalid(item))
        .count();
    let (orphans, orphan_bytes) = db::with(|db| db.orphan_tally()).unwrap_or((0, 0));
    Scan {
        cards,
        orphans,
        orphan_bytes,
        stray_files: stray_file_count(&root),
    }
}

/// 盘上没有被 asset 表认领的图片文件数（`.tmp` 也算）。
fn stray_file_count(root: &Path) -> usize {
    let known: std::collections::HashSet<String> = db::with(|db| db.asset_paths())
        .unwrap_or_default()
        .into_values()
        .collect();
    let images = root.join("data").join("images");
    let mut stray = 0usize;
    collect_stray(&images, &mut |rel: String| {
        if !known.contains(&rel) {
            stray += 1;
        }
    });
    stray
}

/// 递归遍历图片目录，把相对路径（`/` 分隔）交给回调。
fn collect_stray(dir: &Path, visit: &mut impl FnMut(String)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let root = storage::data_dir();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_stray(&path, visit);
            continue;
        }
        let rel = path
            .strip_prefix(&root)
            .map(|tail| tail.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if !rel.is_empty() {
            visit(rel);
        }
    }
}

/// 执行清理：删失效卡 + 孤儿资源 + 盘上残留文件，返回真实删掉的量。
///
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileCleanup {
    cards: Vec<(u64, String)>,
    cache: super::sync_cache::FileCache,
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
    let cache = super::sync_cache::FileCache::scan(root, |size, id| {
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
    let _dav = super::sync_dav::RUN
        .try_lock()
        .map_err(|_| FileCleanupError::Busy)?;
    let _lan = super::sync_lan_service::TRANSFER
        .try_lock()
        .map_err(|_| FileCleanupError::Busy)?;
    work()
}

pub(crate) fn scan_file_cleanup() -> Result<FileCleanup, FileCleanupError> {
    with_sync_paused(|| scan_file_cleanup_at(&storage::data_dir()))
}

pub(crate) fn clean_file_cards(
    expected: FileCleanup,
) -> Result<(usize, u64, bool), FileCleanupError> {
    let result = with_sync_paused(|| {
        let root = storage::data_dir();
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
        crate::clipboard::reload_from_disk();
    }
    result
}

/// 清完让绳子重读列表（`clipboard::reload_from_disk`），不然界面还挂着已经删掉的卡。
pub fn clean() -> Cleaned {
    let root = storage::data_dir();
    let mut cleaned = Cleaned::default();
    let items = db::with(|db| db.load_items()).unwrap_or_default();
    let invalid: Vec<u64> = items
        .iter()
        .filter(|item| crate::line::cards::item_invalid(item))
        .map(|item| item.id)
        .collect();
    if !invalid.is_empty() {
        crate::clipboard::remove_items(&invalid);
        cleaned.cards = invalid.len();
    }
    if let Some((rows, files, freed)) = db::with(|db| db.sweep_orphans(&root)) {
        cleaned.rows = rows;
        cleaned.files = files;
        cleaned.freed = freed;
    }
    cleaned
}

/// 清空全部剪贴板历史（设置、分类、来源图标留着）。返回 `(卡片数, 释放字节)`。
pub fn wipe_history() -> Result<(usize, u64), String> {
    let _sync = super::sync_dav::RUN
        .try_lock()
        .map_err(|_| "同步正在进行，请稍后清空历史")?;
    let root = storage::data_dir();
    let result = db::with(|db| db.wipe_all_items(&root)).ok_or("数据库不可用")?;
    // 清空先提交数据库，再清文件，文件错误也不能让旧目录标识留下。
    super::sync_worker::refresh_dav_badge(&root);
    let result = result
        .map_err(|err| format!("清空历史失败：{err}"))?;
    crate::clipboard::reload_from_disk();
    Ok(result)
}

/// 重置应用：回到第一次打开的状态，**不留备份**。
///
/// 做四件事：清历史与资源 → 清分类与来源 → 设置回落默认并落盘 → 内存列表重读。
/// 库文件本身不删（连接还开着），只把行清干净；`data/` 下的图片目录留骨架。
pub fn reset() -> Result<(), String> {
    let _sync = super::sync_dav::RUN
        .try_lock()
        .map_err(|_| "同步正在进行，请稍后重置")?;
    let root = storage::data_dir();
    let result = db::with(|db| -> rusqlite::Result<()> {
        db.wipe_all_items(&root)?;
        db.clear_categories();
        db.clear_source_apps();
        Ok(())
    }).ok_or("数据库不可用")?;
    super::sync_worker::refresh_dav_badge(&root);
    result.map_err(|err| format!("清空历史失败：{err}"))?;
    // 备份文件也一起删：重置就是不可回退，留一份 bak 反而误导。
    if let Ok(entries) = root.read_dir() {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("clipline.sqlite3.bak-") || name == ".migrate.json" {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let defaults = Settings::default();
    storage::save_settings(&defaults)?;
    storage::prepare_dirs()?;
    crate::clipboard::reload_from_disk();
    Ok(())
}

/// 把数据目录整体复制到 `target`，成功返回复制的字节数。
///
/// 只复制不移动：源目录原样留着，用户随时能自己删，也随时能改回来。
/// 复制完写指针文件，下次启动按新目录找数据（当前进程的连接仍指着旧目录）。
pub fn migrate_dir(target: &Path) -> Result<u64, String> {
    let source = storage::data_dir();
    let source = source.canonicalize().unwrap_or(source);
    let target = target.to_path_buf();
    if target.starts_with(&source) || source.starts_with(&target) {
        return Err("不能把数据目录搬到它自己的里面".to_string());
    }
    if target.exists()
        && target
            .read_dir()
            .map(|mut dir| dir.next().is_some())
            .unwrap_or(false)
    {
        return Err(format!("目标目录不是空的：{}", target.display()));
    }
    std::fs::create_dir_all(&target).map_err(|err| format!("建目标目录失败：{err}"))?;
    // 库文件与 WAL 一起拷：只拷主文件会丢 WAL 里的数据。
    let copied = copy_tree(&source, &target, 0)?;
    storage::write_data_dir_pointer(&target)?;
    Ok(copied)
}

/// 递归复制目录；`depth` 只用来挡住过深的递归（正常数据目录只有 3 层）。
fn copy_tree(source: &Path, target: &Path, depth: usize) -> Result<u64, String> {
    if depth > 8 {
        return Ok(0);
    }
    let entries = std::fs::read_dir(source).map_err(|err| format!("读目录失败：{err}"))?;
    let mut copied = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let destination = target.join(&name);
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            std::fs::create_dir_all(&destination).map_err(|err| format!("建目录失败：{err}"))?;
            copied += copy_tree(&path, &destination, depth + 1)?;
            continue;
        }
        // 写了一半的临时文件不搬：新目录里它没有任何引用。
        if name.to_string_lossy().ends_with(".tmp") {
            continue;
        }
        std::fs::copy(&path, &destination)
            .map_err(|err| format!("复制 {} 失败：{err}", path.display()))?;
        copied += meta.len();
    }
    Ok(copied)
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

/// 类型键对应的界面文案 key（概览的类型分布用同一套 i18n）。
pub fn kind_key(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Link => "link",
        Kind::Color => "color",
        Kind::Image => "image",
        Kind::File => "file",
    }
}

/// 字节数说人话（`1.2 MB` / `860 KB` / `12 B`）。
pub fn human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod maintenance_tests {
    use super::*;

    /// 字节文案：三个量级都要读得出来。
    #[test]
    fn human_bytes_picks_a_sane_unit() {
        assert_eq!(human_bytes(12), "12 B");
        assert_eq!(human_bytes(2048), "2 KB");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.0 MB");
    }

    /// 复制目录：文件与子目录都过去，写了一半的 .tmp 不搬。
    #[test]
    fn copy_tree_skips_tmp_and_keeps_children() {
        let base = std::env::temp_dir().join(format!("clipline-copy-{}", std::process::id()));
        let source = base.join("src");
        let target = base.join("dst");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(source.join("data/images/ab")).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("data/images/ab/x.webp"), b"1234").unwrap();
        std::fs::write(source.join("clipline.sqlite3"), b"db").unwrap();
        std::fs::write(source.join("half.tmp"), b"junk").unwrap();
        let copied = copy_tree(&source, &target, 0).unwrap();
        assert_eq!(copied, 6);
        assert!(target.join("data/images/ab/x.webp").exists());
        assert!(target.join("clipline.sqlite3").exists());
        assert!(!target.join("half.tmp").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
