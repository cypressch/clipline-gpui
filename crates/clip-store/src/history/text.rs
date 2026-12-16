//! 卡片正文的按需读取：全文缓存、搜索、缩略图回填。
//!
//! 列表里只放 160 字摘要（P2 内存瘦身），要用全文的地方（复制 / 预览 / 编辑 /
//! 拖出文件）都从这里取：先看缓存，再查库。搜索也在这里——库里能扫到全文，
//! 摘要之外的文字照样能搜到。

use std::sync::{Mutex, OnceLock};

use crate::db;

/// 全文缓存：最近用过的 N 条正文。命中就不查库，1w 条列表也不用把全文留在内存。
static TEXT_CACHE: OnceLock<Mutex<TextCache>> = OnceLock::new();

/// 缓存容量：64 条足够覆盖「连续复制同一张卡 / 预览来回切」。
const TEXT_CACHE_CAP: usize = 64;
/// 全文缓存总字节上限；大段代码反复预览也不能越攒越多。
const TEXT_CACHE_BYTES: usize = 4 * 1024 * 1024;

/// 极简 FIFO 缓存（插入顺序淘汰），条数与字节双上限，比引 LRU 依赖省事。
struct TextCache {
    /// id → 全文。
    map: std::collections::HashMap<u64, String>,
    /// 插入顺序（淘汰最旧）。
    order: std::collections::VecDeque<u64>,
    /// 当前缓存正文的字节总数。
    bytes: usize,
}

impl TextCache {
    /// 空缓存。
    fn new() -> Self {
        Self {
            map: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            bytes: 0,
        }
    }

    /// 放一条；单条超过总预算就不驻留，条数或字节超限都从最旧的开始丢。
    fn put(&mut self, id: u64, text: &str) {
        if text.len() > TEXT_CACHE_BYTES {
            self.remove(id);
            return;
        }
        if let Some(old) = self.map.get_mut(&id) {
            self.bytes = self.bytes.saturating_sub(old.len());
            old.clear();
            old.push_str(text);
            self.bytes += old.len();
        } else {
            self.map.insert(id, text.to_string());
            self.order.push_back(id);
            self.bytes += text.len();
        }
        while self.order.len() > TEXT_CACHE_CAP || self.bytes > TEXT_CACHE_BYTES {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some(old) = self.map.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old.len());
            }
        }
    }

    fn remove(&mut self, id: u64) {
        if let Some(old) = self.map.remove(&id) {
            self.bytes = self.bytes.saturating_sub(old.len());
            self.order.retain(|entry| *entry != id);
        }
    }

    /// 清空全部缓存正文并归零记账。
    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.bytes = 0;
    }
}

/// 清空全文缓存：绳子收起、没有预览窗需要保活时释放最多 4MB 正文。
///
/// 只丢缓存，不丢库里的正文；下次复制、搜索或预览会按需重读。
pub fn clear_text_cache() {
    if let Some(cache) = TEXT_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        guard.clear();
    }
}

/// 记下一条全文（插入 / 编辑保存后调用）。
pub fn cache_text(id: u64, text: &str) {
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

#[cfg(test)]
mod tests {
    use super::{TextCache, TEXT_CACHE_BYTES, TEXT_CACHE_CAP};

    #[test]
    fn clear_drops_all_cached_text_and_bytes() {
        let mut cache = TextCache::new();
        cache.put(1, "alpha");
        cache.put(2, "beta");
        assert!(cache.bytes > 0);
        cache.clear();
        assert!(cache.map.is_empty());
        assert!(cache.order.is_empty());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn text_cache_stays_within_count_and_byte_budgets() {
        let mut cache = TextCache::new();
        for id in 0..100 {
            cache.put(id, "small");
        }
        assert_eq!(cache.map.len(), TEXT_CACHE_CAP);
        assert!(!cache.map.contains_key(&0));

        let megabyte = "x".repeat(1024 * 1024);
        let mut cache = TextCache::new();
        for id in 0..8 {
            cache.put(id, &megabyte);
        }
        assert!(cache.bytes <= TEXT_CACHE_BYTES);
        assert_eq!(cache.map.len(), TEXT_CACHE_BYTES / megabyte.len());
        assert!(!cache.map.contains_key(&0));

        let oversized = "y".repeat(TEXT_CACHE_BYTES + 1);
        cache.put(99, &oversized);
        assert!(!cache.map.contains_key(&99));
        assert!(cache.bytes <= TEXT_CACHE_BYTES);
    }
}

/// 把全文压成列表用的摘要（≤160 字）。
pub fn preview_text(full: &str) -> String {
    clip_core::model::preview(full, 160)
}

/// 全文搜索：正文或文件路径命中关键字的卡片 id（新的在前）。
///
/// 界面在输入后 120ms 才调它（防抖），1w 条全表扫一次约几毫秒；空关键字直接返回空。
pub fn search_ids(query: &str) -> Vec<u64> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    // 上限不限制时用 `usize::MAX`：搜索不该因为「不限制」而返回空。
    let limit = crate::settings::load_settings().0.max_items().unwrap_or(usize::MAX);
    db::with(|db| db.search_ids(query, limit)).unwrap_or_default()
}

/// 给还没有缩略图的图片卡补缩略图（启动后台补，返回补了几张）。
pub fn backfill_thumbs(limit: usize) -> usize {
    let missing = db::with(|db| db.items_missing_thumb(limit)).unwrap_or_default();
    let mut done = 0;
    let root = crate::paths::data_dir();
    for (id, image_uid) in missing {
        let made = db::with(|db| {
            let thumb = crate::db::asset::make_thumbnail(db, &root, &image_uid)?;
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

