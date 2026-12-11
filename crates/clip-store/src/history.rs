//! 剪贴板历史的共享快照与文本索引。

use std::sync::{Arc, Mutex, OnceLock};

use clip_core::model::ClipItem;

use crate::db;

mod organize;
mod text;
pub use organize::*;
pub use text::*;

/// 全局内存列表；界面线程读，监听线程写。
static STORE: OnceLock<Arc<Mutex<Vec<ClipItem>>>> = OnceLock::new();
/// 取出全局列表。
pub fn store() -> &'static Arc<Mutex<Vec<ClipItem>>> {
    STORE.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}

/// 图片路径代数：重压换过落盘文件后 +1，绳子窗口靠它发现「路径得重解」。
static ASSET_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 当前路径代数。
pub fn asset_epoch() -> u64 {
    ASSET_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// 按 `asset` 表把内存里的图片路径重解一遍（重压换文件后调）。
///
/// 重压在后台改的是 `asset.rel_path`，内存里还挂着旧路径：不重解的话卡片会指向
/// 刚被删掉的文件（显示失效、预览也打不开），得重启才对得上。
pub fn refresh_asset_paths() {
    let root = crate::paths::data_dir();
    let Some(map) = db::with(|db| db.asset_paths()) else {
        return;
    };
    let mut list = store().lock().unwrap();
    for item in list.iter_mut() {
        if !item.image_uid.is_empty() {
            item.image_path = map
                .get(&item.image_uid)
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
        if !item.thumb_uid.is_empty() {
            item.thumb_path = map
                .get(&item.thumb_uid)
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
    }
    drop(list);
    ASSET_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// 从库里读出全部卡片（新的在前）；库打不开时返回空列表。
///
/// 只装索引层（摘要）：1w 条进驻约 3MB，全文留在库里按需取。
pub fn load_items() -> Vec<ClipItem> {
    let items = db::with(|db| db.load_items()).unwrap_or_default();
    eprintln!(
        "内存列表 {} 条，摘要与字段估算 {} KB",
        items.len(),
        items_footprint(&items) / 1024
    );
    items
}

/// 估算列表在内存里的占用（结构体 + 各字段容量），给「内存瘦身」验收用。
fn items_footprint(items: &[ClipItem]) -> usize {
    items
        .iter()
        .map(|item| {
            std::mem::size_of::<ClipItem>()
                + item.text.capacity()
                + item.uid.capacity()
                + item.thumb_uid.capacity()
                + item.image_uid.capacity()
                + item.source.as_ref().map(String::capacity).unwrap_or(0)
                + item.note.as_ref().map(String::capacity).unwrap_or(0)
                + item
                    .source_icon
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .image_path
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .thumb_path
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .files
                    .iter()
                    .map(|path| path.as_os_str().len() + std::mem::size_of::<std::path::PathBuf>())
                    .sum::<usize>()
        })
        .sum()
}


/// 迁移导入 / 外部改动后重新从库装载内存列表。
pub fn reload_from_disk() {
    // 与剪贴板写入同为列表锁 → 数据库锁，防止旧快照盖掉刚入库的卡片。
    let mut list = store().lock().unwrap();
    *list = load_items();
}
