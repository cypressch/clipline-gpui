//! 无边框单图预览卡：一扇独立窗口，图铺满窗口、左上角叠信息面板、可缩放可平移。
//!
//! 为什么是独立窗口：绳子窗口只有 427 逻辑高，图在里面怎么都只能缩着看；而且它是
//! `WS_EX_NOACTIVATE`，滚轮消息根本到不了（见 16.32），缩放没法做。
//!
//! 结构照 16.35 / 16.36 踩过的坑：
//! - 关闭层用 `absolute inset_0 + occlude`，与按钮、面板是**兄弟**关系；
//!   滚轮/拖拽这类「铺满整卡」的手势两边都挂一份——只挂根的话，
//!   最上层那块 occlude 的关闭层会把它们挡在外面（评审实测：三种注入都收不到）；
//! - 隐藏时先画一帧再显示，不对整窗淡入；图片在后台解码后替换占位；
//! - 图片一律走 `peekimg`（显示尺寸 ×2 解码、有预算、关窗即随窗口释放）；
//! - 拖边按视口重排，滚轮和平移复用纹理。

use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use gpui_kit::*;
use clip_win::PanEvent;

use ui_card::peekimg;
use ui_kit::overlay::PreviewTarget;
use ui_kit::app_state;

mod view;
pub mod window;
pub mod info;
pub mod body;
pub mod json;
mod code;
pub use code::themed_styles as code_span_styles;

/// 当前开着的预览窗口句柄（0 = 没开）。给 Esc 链与「点外面收绳子」的豁免用。
static PREVIEW_HWND: AtomicIsize = AtomicIsize::new(0);

/// 待处理的平移事件。
static PAN_QUEUE: std::sync::Mutex<Vec<PanEvent>> = std::sync::Mutex::new(Vec::new());

/// 低级鼠标钩子线程调用：把一个平移事件交给预览卡。
pub fn queue_pan(event: PanEvent) {
    if let Ok(mut queue) = PAN_QUEUE.lock() {
        // 高频鼠标只保留相邻移动的末点，按下和松开不能跨越。
        if matches!(event, PanEvent::Move(..)) && matches!(queue.last(), Some(PanEvent::Move(..))) {
            queue.pop();
        }
        queue.push(event);
    }
    clip_win::input_wake::post(open_hwnd().unwrap_or_default());
}

/// 取走积累的平移事件。
fn take_pan() -> Vec<PanEvent> {
    PAN_QUEUE
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

/// 待处理的滚轮（delta, 是否按了 Ctrl）。
///
/// 为什么不在窗口里等 WM_MOUSEWHEEL：Windows 只把滚轮发给**焦点窗**，
/// 预览卡没拿到焦点时一条都收不到（与绳窗收不到滚轮同一个坑，见 16.32）。
/// 低级鼠标钩子截住滚轮，入队后投递原生唤醒。
static WHEEL_QUEUE: std::sync::Mutex<Vec<(f32, bool)>> = std::sync::Mutex::new(Vec::new());

/// 低级鼠标钩子线程调用：把一次滚轮交给预览卡。
pub fn queue_wheel(delta: f32, ctrl: bool) {
    if let Ok(mut queue) = WHEEL_QUEUE.lock() {
        queue.push((delta, ctrl));
    }
    clip_win::input_wake::post(open_hwnd().unwrap_or_default());
}

/// 取走积累的滚轮事件。
fn take_wheel() -> Vec<(f32, bool)> {
    WHEEL_QUEUE
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

/// 预览窗口是否开着。
pub fn is_open() -> bool {
    open_hwnd().is_some()
}

/// 预览窗口的原生句柄（0 = 没开）。绳子上来时用它把预览重新抬到最上层。
pub fn open_hwnd() -> Option<isize> {
    let raw = PREVIEW_HWND.load(Ordering::Relaxed);
    (raw != 0).then_some(raw)
}

/// 关掉预览窗口（Esc 链 / 右键菜单等外部入口）。
///
/// 走 `WM_CLOSE`，由窗口的 should_close 回调转成 GPUI 的 `remove_window`；
/// 直接让 DefWindowProc 销毁原生窗会把 OLE drop target 和整窗渲染资源留在进程里。
pub fn close() {
    let raw = PREVIEW_HWND.swap(0, Ordering::Relaxed);
    if raw != 0 {
        clip_win::win_frame::close_window(raw);
    }
}

/// 缩放下限：1.0 = 适应窗口。再小就没有意义（卡片本身已经是「整张图」）。
const ZOOM_MIN: f32 = 1.0;
/// 最大放大到 4 倍，再多就是马赛克了。
const ZOOM_MAX: f32 = 4.0;
/// 滚轮一格走多少倍率。
const ZOOM_STEP: f32 = 1.25;
/// Ctrl+滚轮走细档，方便对到「刚刚好」。
const ZOOM_STEP_FINE: f32 = 1.06;
/// 键盘 `=` / `-` 一档走多少（比滚轮粗一点，按一下看得出变化）。
const ZOOM_STEP_KEY: f32 = 1.5;
/// 解码像素上限（BGRA 约 12MB）：显示尺寸 ×2 之后还要卡在这里。
///
/// 放大超过这个数的部分靠纹理插值，要看 1:1 原尺寸走右下角「用系统看图器打开」。
const DECODE_MAX_PIXELS: u64 = 3_000_000;

/// 适应窗口时最多占**工作区**的 78%（评审实测 86% 只剩一指宽桌面，读起来不像卡片）。
const SCREEN_FIT: f32 = 0.78;

/// 卡片最小宽度：信息面板 300 + 左 16 + 右 16，再给 ✕（28）留 12 的空隙。
const MIN_CARD_W: f32 = 372.0;
/// 卡片最小高度：面板约 166 高 + 上下 16 边距 + 底部胶囊 30 与它的间距。
const MIN_CARD_H: f32 = 260.0;

/// 卡尺寸：图片等比塞进工作区的 78%，**再保证不小于最小卡**。
///
/// 这是全项目唯一允许把「比屏幕小的图」放大的地方：120×80 的截图卡如果不放大，
/// 信息面板会被裁掉四行（评审实测只剩三行，七项缺四项）。
/// 极端长条（比如 40:1 的全景图）按高度放大后会超出工作区，所以放大倍率再封一次顶，
/// 这种情况下宁可让面板换行也不能让卡跑到屏幕外。
pub fn card_size(image: (u32, u32), work: (f32, f32)) -> (f32, f32) {
    let (image_w, image_h) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let fit = (work.0 * SCREEN_FIT / image_w)
        .min(work.1 * SCREEN_FIT / image_h)
        .min(1.0);
    let (mut card_w, mut card_h) = (image_w * fit, image_h * fit);
    // 小图：同一倍率放大到装得下信息面板（保持比例）。
    let grow = (MIN_CARD_W / card_w).max(MIN_CARD_H / card_h);
    if grow > 1.0 {
        let cap = (work.0 * 0.94 / card_w).min(work.1 * 0.94 / card_h);
        let grow = grow.min(cap);
        card_w *= grow;
        card_h *= grow;
    }
    (card_w.max(1.0), card_h.max(1.0))
}

/// 拖动时至少留一条可抓取的图像，小图也允许移动。
pub fn clamp_pan(pan: (f32, f32), image: (f32, f32), card: (f32, f32)) -> (f32, f32) {
    let axis = |p: f32, i: f32, c: f32| {
        let limit = (i+c)*0.5 - 32_f32.min(i).min(c);
        p.clamp(-limit, limit)
    };
    (axis(pan.0,image.0,card.0),axis(pan.1,image.1,card.1))
}

fn wheel_target(current: f32, delta: f32, fine: bool) -> f32 {
    let step = if fine { ZOOM_STEP_FINE } else { ZOOM_STEP };
    (current * step.powf(delta / 120.)).clamp(ZOOM_MIN, ZOOM_MAX)
}

/// 预览卡视图。
pub struct PreviewCard {
    frames: ui_kit::motion::FrameClock,
    /// 图片文件。
    path: PathBuf,
    /// 名字（含扩展名）。
    name: String,
    /// 显示用的格式（大写扩展名）。
    format: String,
    /// 来源应用名。
    source: Option<String>,
    /// 最近复制时间。
    ts: i64,
    /// 粘贴次数。
    paste_count: u64,
    /// 原图像素尺寸（只读文件头；0×0 = 读不出来，走错误态）。
    image_size: (u32, u32),
    /// 落盘文件字节数。
    file_bytes: u64,
    /// 卡片（= 100% 适应窗口）尺寸。
    base: (f32, f32),
    /// 当前缩放，1.0 = 适应窗口。
    zoom: f32,
    target: f32,
    tick: Option<Instant>,
    details: bool,
    viewport: (f32, f32),
    resize: Option<clip_win::resize::Drag>,
    following: bool,
    texture: (f32, f32),
    /// 放大后的平移偏移（逻辑 px，右/下为正）。
    pan: (f32, f32),
    /// 光标相对窗口左上角的物理像素偏移。
    pan_start: Option<(f32, f32, (f32, f32))>,
    grab: Option<(i32, i32)>,
    /// 窗口缩放因子（物理 / 逻辑），钩子的屏幕坐标要换算。
    scale: f32,
    /// 是不是「大图」（长边 ≥2560 或像素 ≥600 万）：只有大图露「用系统看图器打开」。
    large: bool,
    /// 图片解码缓存（关窗随窗口一起释放）。
    images: peekimg::ImageCache,
    /// 入场时刻：120ms 淡入。
    opened_at: Instant,
    /// 缩放提示的开始时刻（首帧后 1.5s 才置位；None = 还没到）。
    hint_at: Option<Instant>,
    /// 键盘焦点（Esc 与缩放键要它）。
    focus: FocusHandle,
    /// 本窗口的原生句柄（关闭时只在仍是当前预览窗口时才清全局句柄）。
    hwnd: isize,
}

impl PreviewCard {
    /// 按目标信息建视图：只读文件头拿尺寸，不解像素。
    fn new(
        target: PreviewTarget,
        (width, height): (u32, u32),
        base: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let file_bytes = std::fs::metadata(&target.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        // 老数据的图片卡 text 是空的（那时还不存名字），这时回退成「图片.扩展名」，
        // 不要把它落盘用的 sha 文件名露给用户。
        let name = if target.name.trim().is_empty() {
            let ext = target
                .path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_lowercase())
                .unwrap_or_else(|| "png".to_string());
            format!("图片.{ext}")
        } else {
            target.name.clone()
        };
        // 格式行按**实际落盘格式**显示：压过的图卡片名还是原名（截图仍是
        // 「剪贴板图片.png」），但磁盘上已经是 WebP，这里要说真话。
        let format = target
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_uppercase())
            .or_else(|| {
                std::path::Path::new(&name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.to_ascii_uppercase())
            })
            .unwrap_or_else(|| "—".to_string());
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // 只在原生窗口收到输入唤醒时取队列。销毁窗口会关闭通道。
        let wake = clip_win::input_wake::subscribe(window);
        let raw = clip_win::win_frame::hwnd_of(window).map_or(0, |hwnd| hwnd.0 as isize);
        // 系统关闭（Alt+F4 / WM_CLOSE）也走 GPUI 的 remove_window，保留有效 HWND 让
        // WindowsWindow 释放 OLE drop target 与渲染器；直接 DefWindowProc 销毁会漏整窗资源。
        window.on_window_should_close(cx, {
            let view = cx.entity().downgrade();
            move |window, cx| view.update(cx, |card, cx| card.close(window, cx)).is_err()
        });
        if let Some(wake) = wake {
            cx.spawn(async move |this, cx| {
                while wake.recv().await.is_ok() && open_hwnd() == Some(raw) {
                    let pending = take_wheel();
                    let key = clip_win::esc_hook::take_preview_key();
                    let pans = take_pan();
                    if pending.is_empty() && key.is_none() && pans.is_empty() {
                        continue;
                    }
                    let Ok(position) = this.update(cx, |view, cx| {
                        for (delta, ctrl) in pending {
                            view.on_wheel(delta, ctrl, cx);
                        }
                        if let Some(vk) = key {
                            view.on_zoom_vk(vk, cx);
                        }
                        let mut position = None;
                        for event in pans {
                            if let Some(next) = view.on_pan_event(event, cx) {
                                position = Some(next);
                            }
                        }
                        position
                    }) else { break };
                    // 在 GPUI 借用结束后移动窗口，避免同步窗口消息重入。
                    if let Some((x, y)) = position && open_hwnd() == Some(raw) {
                        if let Err(error) = clip_win::win_frame::move_window_raw(raw, x, y) {
                            eprintln!("PREVIEW {error}");
                        }
                    }
                }
                let _ = PREVIEW_HWND.compare_exchange(raw, 0, Ordering::Relaxed, Ordering::Relaxed);
            }).detach();
        }
        // 首帧画好 1.5s 后露一次缩放提示：用一次定时器起头，淡出本身走帧（静态零重绘）。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.hint_at = Some(Instant::now());
                cx.notify();
            });
        })
        .detach();
        Self {
            frames: Default::default(),
            large: peekimg::is_large(width, height),
            path: target.path,
            name,
            format,
            source: target.source,
            ts: target.ts,
            paste_count: target.paste_count,
            image_size: (width, height),
            file_bytes,
            base,
            zoom: 1.0,
            target: 1.,
            tick: None,
            details: true,
            viewport: base,
            resize: None,
            following: false,
            texture: base,
            pan: (0.0, 0.0),
            pan_start: None,
            grab: None,
            scale: window.scale_factor(),
            images: peekimg::ImageCache::new(clip_store::IMAGE_CACHE_BUDGET),
            opened_at: Instant::now(),
            hint_at: None,
            focus,
            hwnd: raw,
        }
    }

    fn window_size(&self) -> (f32, f32) {
        self.viewport
    }

    fn animate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.tick else { return };
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32();
        self.zoom += (self.target-self.zoom)*(1.-(-32.*dt).exp());
        if (self.target-self.zoom).abs() < 0.001 || app_state::read(cx).settings.reduced_motion {
            self.zoom = self.target;
            self.tick = None;
        } else {
            self.tick = Some(now);
            self.frames.request(window, cx, clip_win::motion::window_hz);
        }
        self.pan = clamp_pan(self.pan, self.image_size(), self.viewport);
    }

    /// 图片画多大：缩放后不封顶（卡片装不下就裁，靠平移看边角）。
    fn image_size(&self) -> (f32, f32) {
        (self.base.0 * self.zoom, self.base.1 * self.zoom)
    }

    /// 解码目标：显示尺寸 × 2（给 150%/200% 缩放留余量），再卡像素上限、量化到 64px。
    fn decode_target(&self) -> (u32, u32) {
        let (image_w, image_h) = self.texture;
        let mut target_w = image_w * 2.0;
        let mut target_h = image_h * 2.0;
        let pixels = target_w as f64 * target_h as f64;
        if pixels > DECODE_MAX_PIXELS as f64 {
            let k = (DECODE_MAX_PIXELS as f64 / pixels).sqrt() as f32;
            target_w *= k;
            target_h *= k;
        }
        (bucket(target_w), bucket(target_h))
    }

    /// 缩放一格：`dir` 为 −1 放大、+1 缩小。
    ///
    fn zoom_by(&mut self, dir: i32, step: f32, source: &str, cx: &mut Context<Self>) {
        let factor = if dir < 0 { step } else { 1.0 / step };
        let next = (self.target * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        self.tick = None;
        self.target = next;
        if (next - self.zoom).abs() < 1e-4 {
            return;
        }
        self.zoom = next;
        // 缩回去时把平移收进新范围；回到 100% 直接归零。
        self.pan = if (self.zoom - 1.0).abs() < f32::EPSILON {
            (0.0, 0.0)
        } else {
            clamp_pan(self.pan, self.image_size(), self.window_size())
        };
        // 缩放会被测试与实机核对，所以留一行日志（每次一格，量很小）。
        println!(
            "PREVIEW 缩放（{source}）→ {}（{}%）",
            self.zoom_label(ui_kit::i18n::resolve(&app_state::read(cx).settings.lang)),
            self.real_percent().round() as i32
        );
        cx.notify();
    }

    /// 回 100%（适应窗口），平移归零。
    fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.tick = None;
        self.target = 1.;
        if (self.zoom - 1.0).abs() < 1e-4 && self.pan == (0.0, 0.0) {
            return;
        }
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        println!("PREVIEW 缩放到 100%（适应窗口）");
        cx.notify();
    }

    /// 找「用系统看图器打开」时要离开应用：先记下句柄状态由外部处理。
    fn close(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        let _ = PREVIEW_HWND.compare_exchange(self.hwnd, 0, Ordering::Relaxed, Ordering::Relaxed);
        self.images.clear();
        self.images.flush_dropped(window);
        window.remove_window();
    }
}

/// 把解码目标量化到 64px 的整数倍：连续滚轮缩放不会每滚一格就换一张纹理。
fn bucket(value: f32) -> u32 {
    let value = value.max(64.0) as u32;
    value.div_ceil(64) * 64
}

/// 文件字节数转人话：`1.42 MB` / `312 KB` / `900 B`。
impl PreviewCard {
    /// 缩放手势的公共入口：滚轮、Ctrl+滚轮都走这里。
    fn on_wheel(&mut self, delta_y: f32, fine: bool, cx: &mut Context<Self>) {
        self.target = wheel_target(self.target, delta_y, fine);
        self.tick.get_or_insert_with(Instant::now);
        cx.notify();
    }

    /// 低级键盘钩子截到的键（虚拟键码）：0xBB `=` / 0xBD `-` / 0x30 `0` / 方向键平移。
    fn on_zoom_vk(&mut self, vk: i32, cx: &mut Context<Self>) {
        if vk == 9 {
            self.details = !self.details;
            cx.notify();
            return;
        }
        let key = match vk {
            0xBB | 0x6B => "=",  // = / 小键盘 +
            0xBD | 0x6D => "-",  // - / 小键盘 -
            0x30 => "0",
            0x25 => "left",
            0x26 => "up",
            0x27 => "right",
            0x28 => "down",
            _ => return,
        };
        if matches!(key, "left" | "up" | "right" | "down") {
            self.pan_by_key(key, cx);
            return;
        }
        self.on_zoom_key(key, cx);
    }

    /// 左键拖边或平移图片，右键拖动整窗。
    fn on_pan_event(&mut self, event: PanEvent, cx: &mut Context<Self>) -> Option<(i32, i32)> {
        match event {
            PanEvent::Start(x, y, right) => {
                self.pan_start = None;
                let cursor = (x as i32, y as i32);
                self.grab = None;
                self.resize = if right { None } else { clip_win::resize::Drag::preview(self.hwnd, cursor, self.scale) };
                if self.resize.is_some() {
                    cx.notify();
                } else if !right {
                    self.pan_start = Some((x, y, self.pan));
                } else {
                    let (left, top, _, _) = clip_win::win_frame::window_rect_raw(self.hwnd)?;
                    self.grab = Some((cursor.0 - left, cursor.1 - top));
                }
            }
            PanEvent::Move(x, y) => {
                if let Some((sx, sy, pan)) = self.pan_start {
                    self.pan = clamp_pan((pan.0 + (x-sx)/self.scale, pan.1 + (y-sy)/self.scale), self.image_size(), self.viewport);
                    cx.notify();
                }
                let (dx, dy) = self.grab?;
                return Some((x as i32 - dx, y as i32 - dy));
            }
            PanEvent::End => { self.grab = None; self.pan_start = None; }
        }
        None
    }

    /// 方向键平移：一次走卡片尺寸的 8%（看得见、又不会一下飞出去），到边就夹住。
    fn pan_by_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let (card_w, card_h) = self.window_size();
        let step = (card_w.min(card_h) * 0.08).max(8.0);
        let (dx, dy) = match key {
            "left" => (step, 0.0),
            "right" => (-step, 0.0),
            "up" => (0.0, step),
            _ => (0.0, -step),
        };
        let next = clamp_pan(
            (self.pan.0 + dx, self.pan.1 + dy),
            self.image_size(),
            self.window_size(),
        );
        if (next.0 - self.pan.0).abs() < 0.01 && (next.1 - self.pan.1).abs() < 0.01 {
            return;
        }
        self.pan = next;
        println!("PREVIEW 平移（键盘 {key}）→ {:.0},{:.0}", self.pan.0, self.pan.1);
        cx.notify();
    }

    /// 键盘缩放：`=` 放大、`-` 缩小、`0` 回适应窗口（方向键平移在 `pan_by_key`）。
    fn on_zoom_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "=" | "+" | "plus" => {
                self.zoom_by(-1, ZOOM_STEP_KEY, "键盘 =", cx);
                true
            }
            "-" | "_" | "minus" => {
                self.zoom_by(1, ZOOM_STEP_KEY, "键盘 -", cx);
                true
            }
            "0" => {
                self.zoom_reset(cx);
                true
            }
            _ => false,
        }
    }
}

/// 打开无边框预览卡（同一时刻只留一扇：已开着就先关掉）。
pub fn open(target: PreviewTarget, cx: &mut App) {
    close();
    // 新窗不接收旧窗关闭时留下的输入。
    take_wheel();
    take_pan();
    let _ = clip_win::esc_hook::take_preview_key();
    clip_win::esc_hook::take_preview_key();
    // 只读文件头算初始尺寸，窗口一出来就是对的（不在左上角先闪一下再跳）。
    let (width, height) = image::image_dimensions(&target.path).unwrap_or((0, 0));
    let (card_w, card_h) = card_size(
        (width, height),
        clip_win::win_frame::primary_work_area_logical(),
    );
    let (origin_x, origin_y) = clip_win::win_frame::centered_origin(card_w, card_h);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(origin_x), px(origin_y)),
            size: size(px(card_w), px(card_h)),
        })),
        titlebar: None,
        // 不抢在首帧之前激活；显示后再拿焦点。
        focus: false,
        // 先隐藏，等第一帧画好再显示，减少透明窗创建时的黑底闪帧。
        show: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_min_size: Some(size(px(MIN_CARD_W), px(MIN_CARD_H))),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let result = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| PreviewCard::new(target, (width, height), (card_w, card_h), window, cx));
        cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
    });
    let Ok(handle) = result else {
        eprintln!("打开预览窗口失败");
        return;
    };
    let _ = handle.update(cx, |_root, window, _cx| {
        let Ok(hwnd) = clip_win::win_frame::hwnd_of(window) else {
            window.remove_window();
            return;
        };
        let raw = hwnd.0 as isize;
        PREVIEW_HWND.store(raw, Ordering::Relaxed);
        let _ = clip_win::win_frame::configure_paper_frame(window);
        let _ = clip_win::win_frame::center_on_monitor(window, card_w, card_h);
        let _ = clip_win::win_frame::set_topmost(window);
        let _ = clip_win::win_frame::disable_window_edge_shadow(window);
        let _ = clip_win::app_icon::set_window_icon(window);
        window.on_next_frame(move |_, cx| {
            // 回调之后 GPUI 才提交首帧；下一轮 UI 任务再显示原生窗口。
            cx.spawn(async move |cx| {
                let _ = handle.update(cx, |_root, window, _cx| {
                    if open_hwnd() == Some(raw) {
                        let _ = clip_win::win_frame::show_window(window);
                        window.activate_window();
                    }
                });
            }).detach();
        });
        clip_win::win_frame::request_paint(window);
    });
    // 打开瞬间的几下点击（用户常常一点就动）：别被「点绳子外面」收掉绳子。
    clip_win::global_click::keep_open_for(800);
}

#[cfg(test)]
mod tests {
    use super::{
        bucket, card_size, clamp_pan, MIN_CARD_H, MIN_CARD_W, SCREEN_FIT,
    };

    /// 解码目标量化到 64px：连续缩放不会每滚一格换一张纹理。
    #[test]
    fn decode_target_is_bucketed() {
        assert_eq!(bucket(64.0), 64);
        assert_eq!(bucket(65.0), 128);
        assert_eq!(bucket(128.0), 128);
        assert_eq!(bucket(-5.0), 64, "下界托底到 64");
    }

    /// 卡尺寸：大图占工作区的 78%；小图被放大到能装下面板（评审第 2 条）。
    #[test]
    fn card_size_fits_big_and_grows_small() {
        let work = (2048.0, 1280.0);
        // 5120×2880 的图：按宽度顶到 78%。
        let (w, h) = card_size((5120, 2880), work);
        assert!((w - 2048.0 * SCREEN_FIT).abs() < 1.0, "宽应为工作区的 78%：{w}");
        assert!((w / h - 5120.0 / 2880.0).abs() < 0.01, "比例不能变");
        // 120×80 的截图卡：放大到最小卡。
        let (w, h) = card_size((120, 80), work);
        assert!(w >= MIN_CARD_W - 0.5 && h >= MIN_CARD_H - 0.5, "小图要放大到 {}×{}：{w}×{h}", MIN_CARD_W, MIN_CARD_H);
        assert!((w / h - 120.0 / 80.0).abs() < 0.01, "放大也要保持比例");
        // 40:1 的极端长条：放大倍率被工作区封顶，不许跑到屏幕外。
        let (w, h) = card_size((4000, 100), work);
        assert!(w <= work.0 * 0.94 + 0.5 && h <= work.1 * 0.94 + 0.5, "长条不能超出工作区：{w}×{h}");
    }

    #[test]
    fn pan_keeps_a_grabbable_strip() {
        assert_eq!(clamp_pan((50.,-50.),(100.,100.),(100.,100.)), (50.,-50.));
        assert_eq!(clamp_pan((999.,-999.),(200.,200.),(100.,100.)), (118.,-118.));
    }

    #[test]
    fn wheel_preserves_fractional_input() {
        let half = super::wheel_target(1.,60.,false);
        assert!(half > 1. && half < 1.25);
        assert!((super::wheel_target(half,60.,false)-1.25).abs()<0.00001);
        assert_eq!(super::wheel_target(1.,-120.,false),1.);
    }
}
