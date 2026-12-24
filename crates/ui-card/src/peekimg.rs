//! 按「画面需要的大小」解码图片，并把结果管在一个有预算的缓存里。
//!
//! 为什么不用 `img(路径)` 直接画原图：gpui 对「路径类资源」的解码结果存在
//! `App.loading_assets` 里，**只增不减**（整个仓库没有一处 `remove_asset` 调用），
//! sprite atlas 的纹理也不回收。实测：20 张共 35.2MB 的图，多选预览一铺就常驻
//! 259MB（6789 万像素 × 4B），关掉预览也不掉，要重启进程才干净。
//!
//! 这里的做法：
//! 1. 解码时先缩到「显示尺寸 × 2」（2 倍是给 150%/200% 缩放留的余量），只保留缩小后的 BGRA；
//! 2. 结果按 `(路径, 目标宽, 目标高)` 存进本视图的 LRU（默认 12MB），不碰 gpui 的全局缓存；
//! 3. 预览与大图全关时整块扔掉，被淘汰的图交给 `Window::drop_image` 回收 atlas 纹理。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::RenderImage;
// 泛型的 `render_get` 要 `Context`，所以这里把 GPUI 的 prelude 拉进来一份。
use gpui_kit::*;

/// 缓存键：同一个文件、不同的目标尺寸算两张（网格与大图各自要自己的尺寸）。
pub type Key = (PathBuf, u32, u32);

/// 进程内所有解码缓存合计占用的字节数。
///
/// 每份缓存（绳子窗、预览窗）只知道自己那份，数据管理页的内存看板要的是整个进程，
/// 所以各自按「上次公布值 → 当前值」的差值登记到这里。
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

/// 所有解码缓存当前合计占用多少字节（数据管理页读它）。
pub fn cached_bytes() -> usize {
    LIVE_BYTES.load(Ordering::Relaxed)
}

/// 「大图」的长边阈值（px）：2.5K 屏满宽都放不下，应用内只能缩着看。
///
/// 为什么按长边：绳子窗口只有 ~427 逻辑高，应用内的大图怎么都能塞下，
/// 所以「要不要交给系统看图器」跟窗口尺寸无关，只跟「原图比屏幕还宽」有关。
pub const LARGE_LONG_EDGE: u32 = 2560;

/// 「大图」的像素总量阈值（约 3000×2000）：方块图长边不到 2560，但像素已经上百万级。
pub const LARGE_PIXELS: u64 = 6_000_000;

/// 这张图要不要交给系统看图器看原尺寸？
///
/// 边界取「长边 ≥ [`LARGE_LONG_EDGE`]」或「总像素 ≥ [`LARGE_PIXELS`]」：
/// 两者都表示「在应用里必然被缩到一半以下」，想看 1:1 就得去外面看。
pub fn is_large(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    width.max(height) >= LARGE_LONG_EDGE || width as u64 * height as u64 >= LARGE_PIXELS
}

/// 等比缩到 `(max_w, max_h)` 之内，**只缩不放**。
///
/// 放大没有意义：原图就那么大，放大只是白占内存。
pub fn fit(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 {
        return (0, 0);
    }
    let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
    if !scale.is_finite() || scale >= 1.0 {
        return (src_w, src_h);
    }
    let width = (src_w as f64 * scale).round().max(1.0) as u32;
    let height = (src_h as f64 * scale).round().max(1.0) as u32;
    (width, height)
}

/// 读文件 → 缩到目标尺寸 → BGRA，交给 gpui 当纹理。
///
/// 解码失败（坏文件、不是图片）返回 `None`，调用方把它记成「解不出来」，
/// 别每帧重试——那会把后台线程打满。
pub fn decode(path: &Path, max_w: u32, max_h: u32) -> Option<Arc<RenderImage>> {
    let image = image::open(path).ok()?;
    scale_to_texture(image, max_w, max_h)
}

/// 先居中裁到纸面比例，再缩放。Cover 若在 GPUI 内裁切，会裁掉纹理自身的圆角。
pub fn decode_cover(path: &Path, max_w: u32, max_h: u32) -> Option<Arc<RenderImage>> {
    let image = image::open(path).ok()?;
    let (w, h) = (image.width(), image.height());
    let (x, y, crop_w, crop_h) = cover_crop(w, h, max_w, max_h);
    scale_to_texture(image.crop_imm(x, y, crop_w, crop_h), max_w, max_h)
}

fn cover_crop(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32, u32, u32) {
    let crop_w = ((u64::from(h) * u64::from(max_w)) / u64::from(max_h)).max(1);
    let crop_h = ((u64::from(w) * u64::from(max_h)) / u64::from(max_w)).max(1);
    let crop_w = u64::from(w).min(crop_w) as u32;
    let crop_h = u64::from(h).min(crop_h) as u32;
    ((w - crop_w) / 2, (h - crop_h) / 2, crop_w, crop_h)
}

pub fn embedded_png(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let (w, h) = (image.width(), image.height());
    scale_to_texture(image, w, h)
}

/// 把已经解开的图缩到目标尺寸并转成 gpui 要的 BGRA 纹理。
fn scale_to_texture(image: image::DynamicImage, max_w: u32, max_h: u32) -> Option<Arc<RenderImage>> {
    let (src_w, src_h) = (image.width(), image.height());
    let (width, height) = fit(src_w, src_h, max_w, max_h);
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = if (width, height) == (src_w, src_h) {
        image.into_rgba8()
    } else {
        // Triangle：缩小时质量够、比 Lanczos 快一截（预览不需要相册级锐度）。
        image
            .resize_exact(width, height, image::imageops::FilterType::Triangle)
            .into_rgba8()
    };
    // gpui 的纹理是 BGRA；就地换位，省一次整块拷贝。
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    // `RenderImage::new` 收 `SmallVec`，用 Vec 转（省得把 smallvec 变成直接依赖）。
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

/// 一张图占多少字节（BGRA，宽 × 高 × 4）。
fn texture_bytes(image: &Arc<RenderImage>) -> usize {
    image.as_bytes(0).map(<[u8]>::len).unwrap_or(0)
}

/// 解码结果的有预算缓存。
///
/// 只负责「存、淘汰、记账」，不负责解码调度——调度在 `LineView::image_at` 里，
/// 因为派活要拿到 `Context`，而这里要保持能在单测里裸跑。
#[derive(Default)]
pub struct ImageCache {
    ready: HashMap<Key, Arc<RenderImage>>,
    /// 插入顺序，队头最旧：淘汰从队头出。
    order: VecDeque<Key>,
    /// 正在后台解码的键，防止同一张图被派两遍。
    pending: HashSet<Key>,
    /// 解不出来的键（坏文件/不是图片）：记住，免得每帧重试。
    failed: HashSet<Key>,
    /// 当前占用字节数。
    bytes: usize,
    /// 上次向 [`LIVE_BYTES`] 公布过的字节数（算差值用）。
    published: usize,
    /// 预算字节数。
    budget: usize,
    /// 被淘汰或清空、等渲染层拿 `Window` 回收纹理的图。
    dropped: Vec<Arc<RenderImage>>,
}

impl ImageCache {
    /// 建一个带预算的缓存。
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    /// 命中就返回，不命中返回 `None`。
    pub fn get(&self, key: &Key) -> Option<Arc<RenderImage>> {
        self.ready.get(key).cloned()
    }

    /// 询问「这张图要不要派一次解码」。
    ///
    /// 已经好了、正在解、上次解失败，三种情况都返回 false。
    pub fn request(&mut self, key: Key) -> bool {
        if self.ready.contains_key(&key) || self.pending.contains(&key) || self.failed.contains(&key) {
            return false;
        }
        self.pending.insert(key);
        true
    }

    /// 解码成功：入库并返回被挤出预算的旧图（调用方负责回收它们的纹理）。
    pub fn insert(&mut self, key: Key, image: Arc<RenderImage>) {
        self.pending.remove(&key);
        let size = texture_bytes(&image);
        if let Some(old) = self.ready.insert(key.clone(), image) {
            // 同键替换：旧的那张也要回收。
            self.bytes = self.bytes.saturating_sub(texture_bytes(&old));
            self.dropped.push(old);
        } else {
            self.order.push_back(key.clone());
        }
        self.bytes += size;
        // 超预算就从最旧的开始扔，但绝不扔掉刚插进来的这一张。
        while self.bytes > self.budget && self.order.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if oldest == key {
                self.order.push_back(oldest);
                break;
            }
            if let Some(image) = self.ready.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(texture_bytes(&image));
                self.dropped.push(image);
            }
        }
        self.republish();
    }

    /// 把本缓存的占用差值登记到进程级合计（看板读的就是这个数）。
    fn republish(&mut self) {
        let now = self.bytes;
        if now >= self.published {
            LIVE_BYTES.fetch_add(now - self.published, Ordering::Relaxed);
        } else {
            LIVE_BYTES.fetch_sub(self.published - now, Ordering::Relaxed);
        }
        self.published = now;
    }

    /// 解码失败：记下来，别让渲染层每帧重试。
    pub fn fail(&mut self, key: Key) {
        self.pending.remove(&key);
        self.failed.insert(key);
    }

    /// 释放离开视口的纹理，待本帧交还 atlas。
    pub fn retain_visible(&mut self, visible: &HashSet<Key>) {
        self.ready.retain(|key, image| {
            if visible.contains(key) { return true; }
            self.bytes = self.bytes.saturating_sub(texture_bytes(image));
            self.dropped.push(image.clone());
            false
        });
        self.order.retain(|key| visible.contains(key));
        self.republish();
    }

    /// 全部清掉（关闭预览/大图时调用），被清的图进待回收队列。
    pub fn clear(&mut self) {
        for (_, image) in self.ready.drain() {
            self.dropped.push(image);
        }
        self.order.clear();
        self.bytes = 0;
        self.republish();
    }

    /// 取走待回收的纹理（渲染层拿到 `Window` 后调 `drop_image`）。
    pub fn take_dropped(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.dropped)
    }

    /// 把淘汰或清空的纹理交还给当前窗口的 atlas。
    pub fn flush_dropped(&mut self, window: &mut Window) {
        for data in self.take_dropped() {
            let _ = window.drop_image(data);
        }
    }

    /// 渲染时调用：命中就返回；没命中就派一次后台解码，好了给视图发一次重绘。
    ///
    /// `cache_of` 是「从视图里拿到这份缓存」的取值函数（函数指针，可以进 `'static` 的协程），
    /// 这样绳窗与预览窗共用同一套调度，不用各写一遍。
    pub fn render_get<V: 'static>(
        &mut self,
        key: Key,
        cache_of: fn(&mut V) -> &mut ImageCache,
        cx: &mut Context<V>,
    ) -> Option<Arc<RenderImage>> {
        self.render_get_with(key, cache_of, decode, cx)
    }

    pub fn render_get_with<V: 'static>(
        &mut self,
        key: Key,
        cache_of: fn(&mut V) -> &mut ImageCache,
        decode: fn(&Path, u32, u32) -> Option<Arc<RenderImage>>,
        cx: &mut Context<V>,
    ) -> Option<Arc<RenderImage>> {
        if let Some(data) = self.get(&key) {
            return Some(data);
        }
        if !self.request(key.clone()) {
            return None;
        }
        let path = key.0.clone();
        let (max_w, max_h) = (key.1, key.2);
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { decode(&path, max_w, max_h) })
                .await;
            let _ = this.update(cx, |view, cx| {
                let cache = cache_of(view);
                match decoded {
                    Some(data) => cache.insert(key, data),
                    // 坏文件/不是图片：记住它，别每帧重试。
                    None => cache.fail(key),
                }
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// 当前占用字节数（单测用）。
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    /// 缓存里有几张图（单测用）。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.ready.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, is_large, ImageCache};

    #[test]
    fn cover_crops_before_drawing_card_corners() {
        assert_eq!(super::cover_crop(400, 800, 640, 240), (0, 325, 400, 150));
        assert_eq!(super::cover_crop(1200, 300, 640, 240), (200, 0, 800, 300));
    }

    fn texture(width: u32, height: u32) -> std::sync::Arc<gpui_kit::RenderImage> {
        let buffer = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 255]));
        std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(buffer)]))
    }

    /// 大图边界：长边 2560 或像素 600 万，两条任一满足就算。
    #[test]
    fn large_images_are_those_the_window_cannot_show() {
        assert!(!is_large(1920, 1080), "普通截图不该弹外部看图器");
        assert!(!is_large(1000, 1000));
        assert!(!is_large(2559, 1440), "长边 2559 还差一像素，留在应用内");
        assert!(is_large(2560, 1440), "2.5K 满宽：长边达标");
        assert!(is_large(3840, 1080), "4K 宽屏截图：像素不高但长边达标");
        assert!(is_large(3000, 2000), "600 万像素：像素达标");
        assert!(is_large(2500, 2400), "长边不到 2560，但 600 万像素了");
        assert!(!is_large(0, 100), "尺寸为 0 不当大图");
    }

    /// 等比缩进目标框，且从不放大。
    #[test]
    fn fit_scales_down_only() {
        assert_eq!(fit(1000, 500, 380, 192), (380, 190));
        assert_eq!(fit(500, 1000, 380, 192), (96, 192));
        assert_eq!(fit(100, 50, 380, 192), (100, 50), "比目标小就原样，不许放大");
        assert_eq!(fit(0, 50, 380, 192), (0, 0), "尺寸为 0 直接放弃");
        assert_eq!(fit(100, 100, 0, 0), (0, 0));
    }

    /// 超预算要淘汰最旧的，占用永远不超过预算。
    #[test]
    fn cache_stays_within_budget() {
        let mut cache = ImageCache::new(3 * 400 * 100 * 4); // 3 张 400×100 的余量
        for index in 0..5u32 {
            let key = (std::path::PathBuf::from(format!("p{index}.png")), 400, 100);
            assert!(cache.request(key.clone()), "第一次要派活");
            cache.insert(key, texture(400, 100));
        }
        assert!(cache.bytes() <= 3 * 400 * 100 * 4, "占用不能超预算");
        assert!(cache.len() >= 2, "不能把自己淘汰干净");
        assert!(!cache.take_dropped().is_empty(), "被淘汰的图要交出去回收");
    }

    /// 同一个键只派一次解码；解失败的键不再重试。
    #[test]
    fn request_dedupes_and_remembers_failures() {
        let mut cache = ImageCache::new(1 << 20);
        let key = (std::path::PathBuf::from("a.png"), 100, 100);
        assert!(cache.request(key.clone()));
        assert!(!cache.request(key.clone()), "正在解的不能再派一次");
        cache.fail(key.clone());
        assert!(!cache.request(key.clone()), "解失败的不能每帧重试");
    }

    /// 清空后占用归零，纹理交给回收队列。
    #[test]
    fn clear_releases_everything() {
        let mut cache = ImageCache::new(1 << 20);
        let key = (std::path::PathBuf::from("a.png"), 100, 100);
        cache.request(key.clone());
        cache.insert(key, texture(100, 100));
        assert!(cache.bytes() > 0);
        cache.clear();
        assert_eq!(cache.bytes(), 0);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.take_dropped().len(), 1);
    }
}
