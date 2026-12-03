//! 卡片正文的按需读取：全文缓存、搜索、缩略图回填。
//!
//! 列表里只放 160 字摘要（P2 内存瘦身），要用全文的地方（复制 / 预览 / 编辑 /
//! 拖出文件）都从这里取：先看缓存，再查库。搜索也在这里——库里能扫到全文，
//! 摘要之外的文字照样能搜到。

use std::sync::{Mutex, OnceLock};

use crate::storage;
use crate::storage::db;

/// 全文缓存：最近用过的 N 条正文。命中就不查库，1w 条列表也不用把全文留在内存。
static TEXT_CACHE: OnceLock<Mutex<TextCache>> = OnceLock::new();

/// 缓存容量：64 条足够覆盖「连续复制同一张卡 / 预览来回切」。
const TEXT_CACHE_CAP: usize = 64;

/// 极简 FIFO 缓存（插入顺序淘汰），比引 LRU 依赖省事。
struct TextCache {
    /// id → 全文。
    map: std::collections::HashMap<u64, String>,
    /// 插入顺序（淘汰最旧）。
    order: std::collections::VecDeque<u64>,
}

impl TextCache {
    /// 空缓存。
    fn new() -> Self {
        Self {
            map: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }

    /// 放一条；超出容量就丢掉最旧的。
    fn put(&mut self, id: u64, text: &str) {
        if self.map.insert(id, text.to_string()).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > TEXT_CACHE_CAP {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

/// 记下一条全文（插入 / 编辑保存后调用）。
pub(super) fn cache_text(id: u64, text: &str) {
    let cache = TEXT_CACHE.get_or_init(|| Mutex::new(TextCache::new()));
    if let Ok(mut guard) = cache.lock() {
        guard.put(id, text);
    }
}

/// 取一条卡片的全文：先看缓存，再查库（列表里只放摘要，复制/预览/编辑都要走这里）。
pub fn full_text(id: u64) -> Option<String> {
    let cache = TEXT_CACHE.get_or_init(|| Mutex::new(TextCache::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(text) = guard.map.get(&id) {
            return Some(text.clone());
        }
    }
    let text = db::with(|db| db.text_of(id)).flatten()?;
    cache_text(id, &text);
    Some(text)
}

/// 把全文压成列表用的摘要（≤160 字）。
pub fn preview_text(full: &str) -> String {
    crate::storage::model::preview(full, 160)
}

/// 全文搜索：正文或文件路径命中关键字的卡片 id（新的在前）。
///
/// 界面在输入后 120ms 才调它（防抖），1w 条全表扫一次约几毫秒；空关键字直接返回空。
pub fn search_ids(query: &str) -> Vec<u64> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    // 上限不限制时用 `usize::MAX`：搜索不该因为「不限制」而返回空。
    let limit = storage::load_settings().0.max_items().unwrap_or(usize::MAX);
    db::with(|db| db.search_ids(query, limit)).unwrap_or_default()
}

/// 给还没有缩略图的图片卡补缩略图（启动后台补，返回补了几张）。
pub fn backfill_thumbs(limit: usize) -> usize {
    let missing = db::with(|db| db.items_missing_thumb(limit)).unwrap_or_default();
    let mut done = 0;
    let root = storage::data_dir();
    for (id, image_uid) in missing {
        let made = db::with(|db| {
            let thumb = crate::storage::db::asset::make_thumbnail(db, &root, &image_uid)?;
            db.attach_thumb(id, &thumb.0);
            Some(())
        })
        .flatten();
        if made.is_some() {
            done += 1;
        }
    }
    done
}

