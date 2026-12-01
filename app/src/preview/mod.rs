//! 无边框单图预览卡：一扇独立窗口，图铺满窗口、左上角叠信息面板、可缩放可平移。
//!
//! 为什么是独立窗口：绳子窗口只有 427 逻辑高，图在里面怎么都只能缩着看；而且它是
//! `WS_EX_NOACTIVATE`，滚轮消息根本到不了（见 16.32），缩放没法做。
//!
//! 结构照 16.35 / 16.36 踩过的坑：
//! - 关闭层用 `absolute inset_0 + occlude`，与按钮、面板是**兄弟**关系；
//!   滚轮/拖拽这类「铺满整卡」的手势两边都挂一份——只挂根的话，
//!   最上层那块 occlude 的关闭层会把它们挡在外面（评审实测：三种注入都收不到）；
//! - 入场用 `on_next_frame` 预约帧（漏了只有一帧、opacity≈0.05 的脏灰，见 16.31）；
//! - 图片一律走 `peekimg`（显示尺寸 ×2 解码、有预算、关窗即随窗口释放）；
//! - 卡片尺寸固定（GPUI 的逻辑视口不跟外部改尺寸，见 16.36），放大靠裁切 + 平移。

use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use gpui_kit::*;

use crate::line::peekimg;
use crate::line::{fs, rs};
use crate::shell::app_state;
use crate::shell::theme::Palette;

/// 当前开着的预览窗口句柄（0 = 没开）。给 Esc 链与「点外面收绳子」的豁免用。
static PREVIEW_HWND: AtomicIsize = AtomicIsize::new(0);

/// 预览卡上的拖拽平移事件（屏幕物理像素坐标）。
///
/// 为什么也走钩子：预览窗没拿到焦点时，第一下左键会被系统当成「激活窗口」吞掉，
/// gpui 的 on_mouse_down / pressed_button 全都不动（实机 + 注入双证）。
/// 低级鼠标钩子能看到所有左键，与焦点无关。
pub enum PanEvent {
    /// 按下：记下起点。
    Start(f32, f32),
    /// 拖动到某点。
    Move(f32, f32),
    /// 松手。
    End,
}

/// 待处理的平移事件。
static PAN_QUEUE: std::sync::Mutex<Vec<PanEvent>> = std::sync::Mutex::new(Vec::new());

/// 低级鼠标钩子线程调用：把一个平移事件交给预览卡。
pub fn queue_pan(event: PanEvent) {
    if let Ok(mut queue) = PAN_QUEUE.lock() {
        queue.push(event);
    }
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
/// 所以由低级鼠标钩子截住、丢进这个队列，窗口这边每 60ms 取一次。
static WHEEL_QUEUE: std::sync::Mutex<Vec<(f32, bool)>> = std::sync::Mutex::new(Vec::new());

/// 低级鼠标钩子线程调用：把一次滚轮交给预览卡。
pub fn queue_wheel(delta: f32, ctrl: bool) {
    if let Ok(mut queue) = WHEEL_QUEUE.lock() {
        queue.push((delta, ctrl));
    }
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
    PREVIEW_HWND.load(Ordering::Relaxed) != 0
}

/// 预览窗口的原生句柄（0 = 没开）。绳子上来时用它把预览重新抬到最上层。
pub fn open_hwnd() -> Option<isize> {
    let raw = PREVIEW_HWND.load(Ordering::Relaxed);
    (raw != 0).then_some(raw)
}

/// 关掉预览窗口（Esc 链 / 右键菜单等外部入口）。
///
/// 走 `WM_CLOSE` 而不是 `DestroyWindow`：让 GPUI 按正常流程收窗口、把图片缓存一起释放。
pub fn close() {
    let raw = PREVIEW_HWND.swap(0, Ordering::Relaxed);
    if raw != 0 {
        crate::platform::win_frame::close_window(raw);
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
/// 面板 − / + 按钮一档走多少。
const ZOOM_STEP_BUTTON: f32 = 1.25;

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

/// 信息面板宽度（逻辑 px）。值列 = 300 − 20（左右内边距）− 56（标签列）− 8（缝）= 216。
const PANEL_W: f32 = 300.0;
/// 面板离卡片边缘的内边距：16 让面板左上直角离开 r12 的圆角弧。
const PANEL_INSET: f32 = 16.0;
/// 标签列宽。
const PANEL_LABEL_W: f32 = 56.0;
/// 面板底：0xC4（比原 0xB8 亮一档），白图下标签更好读。
const PANEL_BG: u32 = 0x141210C4;
/// 标签色：0xD0（原 0xA0 在白图上只有 4.12:1，改后 5.71:1）。
const PANEL_LABEL_INK: u32 = 0xFFFFFFD0;
/// 卡片圆角。
const CARD_RADIUS: f32 = 12.0;
/// 卡片自绘 1px 边界色（白图落在浅桌面上时唯一的边界）。
const CARD_EDGE: u32 = 0x14121033;

/// 缩放提示：首帧后 1.5s 露出，停 2s，再 0.3s 淡出（纯 opacity，不动布局）。
const HINT_DELAY: f32 = 1.5;
/// 提示停留时长。
const HINT_HOLD: f32 = 2.0;
/// 提示淡出时长。
const HINT_FADE: f32 = 0.3;

/// 打开预览要的信息：图片路径 + 卡片上那几项元数据。
pub struct Target {
    /// 要显示的图片文件（落盘路径或原始文件路径）。
    pub path: PathBuf,
    /// 卡片正文里的名字（`item.text`，例如 `xxx.jpg`）；空时回退成文件名。
    pub name: String,
    /// 来源应用名。
    pub source: Option<String>,
    /// 最近复制时间（Unix 毫秒）。
    pub ts: i64,
    /// 粘贴次数。
    pub paste_count: u64,
}

impl Target {
    /// 图片卡（`Kind::Image`）：路径取落盘原图，名字取 `item.text`。
    pub fn of_item(item: &crate::clipboard::ClipItem) -> Option<Self> {
        let path = item.image_path.clone()?;
        Some(Self {
            path,
            name: item.text.clone(),
            source: item.source.clone(),
            ts: item.ts,
            paste_count: item.paste_count,
        })
    }

    /// 多图网格里的某一格：路径是原始文件，名字取文件自己的。
    pub fn of_cell(item: &crate::clipboard::ClipItem, path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        Self {
            path,
            name,
            source: item.source.clone(),
            ts: item.ts,
            paste_count: item.paste_count,
        }
    }
}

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

/// 平移夹取：图只在「比卡大」的那个方向能拖，最多拖到边缘对齐。
pub fn clamp_pan(pan: (f32, f32), image: (f32, f32), card: (f32, f32)) -> (f32, f32) {
    let max_x = ((image.0 - card.0) / 2.0).max(0.0);
    let max_y = ((image.1 - card.1) / 2.0).max(0.0);
    (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
}

/// 缩放提示的透明度：露出前 0，停 2s，再 0.3s 线性淡出。
pub fn hint_opacity(elapsed: f32) -> f32 {
    let visible = elapsed - HINT_DELAY;
    if visible <= 0.0 {
        0.0
    } else if visible <= HINT_HOLD {
        1.0
    } else if visible <= HINT_HOLD + HINT_FADE {
        1.0 - (visible - HINT_HOLD) / HINT_FADE
    } else {
        0.0
    }
}

/// 预览卡视图。
pub struct PreviewCard {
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
    /// 放大后的平移偏移（逻辑 px，右/下为正）。
    pan: (f32, f32),
    /// 拖拽起点：光标逻辑坐标 + 当时的 pan（钩子给的物理像素会先除以 scale）。
    drag_origin: Option<(f32, f32, (f32, f32))>,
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
}

impl PreviewCard {
    /// 按目标信息建视图：只读文件头拿尺寸，不解像素。
    fn new(target: Target, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (width, height) = image::image_dimensions(&target.path).unwrap_or((0, 0));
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
        // 适配与居中都用同一份工作区（逻辑像素）。
        let base = card_size((width, height), crate::platform::win_frame::primary_work_area_logical());
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // 取滚轮队列：窗口活着的时候每 60ms 看一次（钩子线程写、这里取），
        // 窗口一关 this.update 失败，循环自己结束。
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let pending = take_wheel();
            // 键盘缩放也在这里取：预览窗不一定有焦点，键是低级键盘钩子截下来的。
            let key = crate::platform::esc_hook::take_preview_key();
            // 拖拽平移同样来自钩子（窗口自己的 on_mouse_down 在没焦点时根本不来）。
            let pans = take_pan();
            if pending.is_empty() && key.is_none() && pans.is_empty() {
                continue;
            }
            let alive = this
                .update(cx, |view, cx| {
                    for (delta, ctrl) in pending {
                        view.on_wheel(delta, ctrl, cx);
                    }
                    if let Some(vk) = key {
                        view.on_zoom_vk(vk, cx);
                    }
                    for event in pans {
                        view.on_pan_event(event, cx);
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();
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
            pan: (0.0, 0.0),
            drag_origin: None,
            scale: window.scale_factor(),
            images: peekimg::ImageCache::new(peekimg::DEFAULT_BUDGET),
            opened_at: Instant::now(),
            hint_at: None,
            focus,
        }
    }

    /// 卡片尺寸：固定成适应窗口那一档（缩放不改窗口，见文件头的说明）。
    fn window_size(&self) -> (f32, f32) {
        self.base
    }

    /// 图片画多大：缩放后不封顶（卡片装不下就裁，靠平移看边角）。
    fn image_size(&self) -> (f32, f32) {
        (self.base.0 * self.zoom, self.base.1 * self.zoom)
    }

    /// 解码目标：显示尺寸 × 2（给 150%/200% 缩放留余量），再卡像素上限、量化到 64px。
    fn decode_target(&self) -> (u32, u32) {
        let (image_w, image_h) = self.image_size();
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

    /// 真实显示比例：**画出来的像素 / 原图像素**。
    ///
    /// 面板里同一行还写着 5120×2880，所以这里必须给真比例（35%），
    /// 不能给「适应窗口 = 100%」那种自说自话的数（评审第 4 条）。
    fn real_percent(&self) -> f32 {
        if self.image_size.0 == 0 || self.image_size.1 == 0 {
            return self.zoom * 100.0;
        }
        self.base.0 * self.zoom / self.image_size.0 as f32 * 100.0
    }

    /// 面板里「缩放」这一行显示的文字；适应那一档额外注明，免得和像素尺寸打架。
    fn zoom_label(&self, lang: crate::shell::i18n::Lang) -> String {
        let percent = self.real_percent().round() as i32;
        if (self.zoom - 1.0).abs() < f32::EPSILON {
            format!(
                "{}%（{}）",
                percent,
                crate::shell::i18n::t(lang, "fit_window")
            )
        } else {
            format!("{percent}%")
        }
    }

    /// 缩放一格：`dir` 为 −1 放大、+1 缩小。
    ///
    /// 只改「自己画多大」，**不改窗口尺寸**：GPUI 的视口在窗口被外部改尺寸后
    /// 不会跟着更新（实测：SetWindowPos 把窗口拉大了，画面还是只画原来那块）。
    fn zoom_by(&mut self, dir: i32, step: f32, source: &str, cx: &mut Context<Self>) {
        let factor = if dir < 0 { step } else { 1.0 / step };
        let next = (self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX);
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
            self.zoom_label(crate::shell::i18n::resolve(&app_state::read(cx).settings.lang)),
            self.real_percent().round() as i32
        );
        cx.notify();
    }

    /// 回 100%（适应窗口），平移归零。
    fn zoom_reset(&mut self, cx: &mut Context<Self>) {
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
        PREVIEW_HWND.store(0, Ordering::Relaxed);
        self.images.clear();
        window.remove_window();
    }

    /// 左上角信息面板：名称在最上面，其余六行跟在后面；「缩放」行带 − / + 两个按钮。
    fn info_panel(
        &mut self,
        lang: crate::shell::i18n::Lang,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |key: &'static str| crate::shell::i18n::t(lang, key).to_string();
        let source = self.source.clone().unwrap_or_else(|| "—".to_string());
        let size = if self.image_size.0 > 0 {
            format!(
                "{} · {}×{}",
                human_size(self.file_bytes),
                self.image_size.0,
                self.image_size.1
            )
        } else {
            human_size(self.file_bytes)
        };
        let time = crate::storage::timefmt::day_and_time(self.ts);
        let pastes = format!("{} 次", self.paste_count);
        let name = self.name.clone();
        let format = self.format.clone();
        let zoom_label = self.zoom_label(lang);
        let zoom_active = (self.zoom - 1.0).abs() > 1e-4;

        let mut panel = div()
            .id(ElementId::Name("preview-panel".into()))
            .absolute()
            .left(px(PANEL_INSET))
            .top(px(PANEL_INSET))
            .w(px(PANEL_W))
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .bg(rgba(PANEL_BG))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .occlude();

        // 第一行：名称（12px + 半粗），值列与其余行对齐。
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(PANEL_LABEL_W))
                        .flex_none()
                        .text_size(fs(10.))
                        .text_color(rgba(PANEL_LABEL_INK))
                        .child(label("info_name")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFFFFFF))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                ),
        );

        // 其余五行：普通行。
        for (key, value) in [
            (label("info_source"), source),
            (label("info_format"), format),
            (label("info_size"), size),
        ] {
            panel = panel.child(info_row(key, value));
        }

        // 缩放行：值可点（回 100%），右侧 − / + 各 20×20。
        let mut zoom_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(PANEL_LABEL_W))
                    .flex_none()
                    .text_size(fs(10.))
                    .text_color(rgba(PANEL_LABEL_INK))
                    .child(label("info_zoom")),
            )
            .child(
                div()
                    .id(ElementId::Name("preview-zoom-reset".into()))
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(fs(12.))
                    // 放大了才用强调色：一眼看出「现在是放大状态」。
                    .text_color(if zoom_active { palette.accent } else { rgb(0xFFFFFF) })
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .cursor_pointer()
                    .hover(|style| style.text_color(palette.accent))
                    .child(zoom_label)
                    .on_click(cx.listener(|this, _event, _window, cx| this.zoom_reset(cx))),
            );
        for (glyph, dir, step) in [("−", 1, ZOOM_STEP_BUTTON), ("+", -1, ZOOM_STEP_BUTTON)] {
            zoom_row = zoom_row.child(
                div()
                    .id(ElementId::Name(format!("preview-zoom-{glyph}").into()))
                    .w(px(20.))
                    .h(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0xFFFFFF1A))
                    .rounded(rs(6.))
                    .text_size(fs(12.))
                    .text_color(rgb(0xFFFFFFE6))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgba(0xFFFFFF2E)).text_color(palette.accent))
                    .child(glyph)
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.zoom_by(dir, step, "面板按钮", cx)
                    })),
            );
        }
        panel = panel.child(zoom_row);

        for (key, value) in [
            (label("info_time"), time),
            (label("info_paste"), pastes),
        ] {
            panel = panel.child(info_row(key, value));
        }
        panel.into_any_element()
    }
}

/// 面板里的一行「标签 值」。
fn info_row(key: String, value: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(PANEL_LABEL_W))
                .flex_none()
                .text_size(fs(10.))
                .text_color(rgba(PANEL_LABEL_INK))
                .child(key),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(fs(11.))
                .text_color(rgb(0xFFFFFF))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value),
        )
        .into_any_element()
}

/// 把解码目标量化到 64px 的整数倍：连续滚轮缩放不会每滚一格就换一张纹理。
fn bucket(value: f32) -> u32 {
    let value = value.max(64.0) as u32;
    value.div_ceil(64) * 64
}

/// 文件字节数转人话：`1.42 MB` / `312 KB` / `900 B`。
fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{:.2} MB", value / (KB * KB))
    }
}

impl PreviewCard {
    /// 缩放手势的公共入口：滚轮、Ctrl+滚轮都走这里。
    fn on_wheel(&mut self, delta_y: f32, fine: bool, cx: &mut Context<Self>) {
        let dir = if delta_y > 0.0 {
            -1
        } else if delta_y < 0.0 {
            1
        } else {
            0
        };
        if dir == 0 {
            return;
        }
        let (step, source) = if fine {
            (ZOOM_STEP_FINE, "Ctrl+滚轮")
        } else {
            (ZOOM_STEP, "滚轮")
        };
        self.zoom_by(dir, step, source, cx);
    }

    /// 低级键盘钩子截到的键（虚拟键码）：0xBB `=` / 0xBD `-` / 0x30 `0` / 方向键平移。
    fn on_zoom_vk(&mut self, vk: i32, cx: &mut Context<Self>) {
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

    /// 钩子送来的拖拽平移：屏幕物理像素 → 逻辑像素，按起点位移 1:1 走。
    ///
    /// 为什么不用窗口自己的 on_mouse_down：预览窗没焦点时，第一下左键会被系统拿去
    /// 「激活窗口」，gpui 收不到按下、move 里的 pressed_button 也一直是 None
    /// （实机与注入都是这个症状，主人报的「按住左键拖不动」就是它）。
    fn on_pan_event(&mut self, event: PanEvent, cx: &mut Context<Self>) {
        let scale = if self.scale > 0.1 { self.scale } else { 1.0 };
        match event {
            PanEvent::Start(x, y) => {
                self.drag_origin = Some((x / scale, y / scale, self.pan));
            }
            PanEvent::Move(x, y) => {
                let Some((origin_x, origin_y, pan0)) = self.drag_origin else {
                    return;
                };
                let next = clamp_pan(
                    (pan0.0 + x / scale - origin_x, pan0.1 + y / scale - origin_y),
                    self.image_size(),
                    self.window_size(),
                );
                if (next.0 - self.pan.0).abs() > 0.01 || (next.1 - self.pan.1).abs() > 0.01 {
                    self.pan = next;
                    cx.notify();
                }
            }
            PanEvent::End => {
                if self.drag_origin.take().is_some() {
                    println!("PREVIEW 平移（鼠标拖）→ {:.0},{:.0}", self.pan.0, self.pan.1);
                }
            }
        }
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

impl Render for PreviewCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::shell::theme::palette_with_accent(
            crate::shell::theme::ThemeId::from_key(&app_state::read(cx).settings.theme),
            &app_state::read(cx).settings.accent,
        );
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        // 入场 120ms 淡入：期间逐帧预约，之后自己停（静态零重绘）。
        let alpha = (self.opened_at.elapsed().as_secs_f32() / 0.12).clamp(0.0, 1.0);
        if alpha < 1.0 {
            let weak = cx.weak_entity();
            window.on_next_frame(move |_window, app| {
                let _ = weak.update(app, |_view, cx| cx.notify());
            });
        }
        let (card_w, card_h) = self.window_size();
        let (image_w, image_h) = self.image_size();
        let (target_w, target_h) = self.decode_target();
        let key: peekimg::Key = (self.path.clone(), target_w, target_h);
        let data = self
            .images
            .render_get(key, |view: &mut Self| &mut view.images, cx);
        let mut root = div()
            .id(ElementId::Name("preview-card".into()))
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(card_w))
            .h(px(card_h))
            .opacity(alpha)
            .overflow_hidden()
            .rounded(rs(CARD_RADIUS))
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    // 低级键盘钩子比这扇窗先看到 Esc，会把「关一层」的请求留给界面线程；
                    // 这里既然自己处理了，就把那份请求取走，否则同一个 Esc 会把绳子也收掉。
                    let _ = crate::platform::esc_hook::take_escape();
                    this.close(window, cx);
                    return;
                }
                // `=` / `-` / `0`：与滚轮、面板按钮同一套缩放逻辑（评审第 1 条要求三条入口）。
                this.on_zoom_key(key, cx);
            }))
            // 滚轮缩放：根上也挂一份（手势落在子元素上时照样冒泡到这里）。
            // 注：根其实被关闭层 occlude 掉了，这条是冗余保险；真正生效的是关闭层那一份。
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                let fine = event.modifiers.control || event.modifiers.platform;
                let delta_y = match event.delta {
                    ScrollDelta::Lines(point) => point.y,
                    ScrollDelta::Pixels(point) => point.y.as_f32(),
                };
                this.on_wheel(delta_y, fine, cx);
            }));

        // 图片：默认居中，放大后按平移偏移摆；卡片装不下的部分被裁掉。
        root = root.child(
            div()
                .absolute()
                .left(px((card_w - image_w) / 2.0 + self.pan.0))
                .top(px((card_h - image_h) / 2.0 + self.pan.1))
                .w(px(image_w))
                .h(px(image_h))
                .child(match data {
                    Some(data) => img(data)
                        .w(px(image_w))
                        .h(px(image_h))
                        .object_fit(ObjectFit::Fill)
                        .rounded(rs(CARD_RADIUS))
                        .into_any_element(),
                    None if self.image_size.0 == 0 => div()
                        .w(px(image_w))
                        .h(px(image_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(0xF3F0EE))
                        .text_size(fs(13.))
                        .text_color(palette.ink_soft)
                        .child(crate::shell::i18n::t(lang, "cannot_preview"))
                        .into_any_element(),
                    None => div()
                        .w(px(image_w))
                        .h(px(image_h))
                        .bg(rgb(0xF3F0EE))
                        .rounded(rs(CARD_RADIUS))
                        .into_any_element(),
                }),
        );
        // 关闭层：透明、铺满整张卡，并且**画在图片之后**。
        // 图片元素自己也有 hitbox：如果关闭层画在图片之前，点图会先命中图片、
        // 事件沿元素树往上冒泡（关闭层是兄弟，收不到），拖拽平移就永远不触发。
        // 放在图片之后 + .occlude()，它就是图上唯一的手势层；
        // 面板/✕/胶囊再画在它之上并各自 .occlude()，照样优先。
        root = root.child(
            div()
                .id(ElementId::Name("preview-close-layer".into()))
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w_full()
                .h_full()
                .occlude()
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                    let fine = event.modifiers.control || event.modifiers.platform;
                    let delta_y = match event.delta {
                        ScrollDelta::Lines(point) => point.y,
                        ScrollDelta::Pixels(point) => point.y.as_f32(),
                    };
                    this.on_wheel(delta_y, fine, cx);
                }))


        );
        // 左上角信息面板。
        root = root.child(self.info_panel(lang, &palette, cx));
        // 右上角 ✕（28×28，125% 下 35 物理 px）。
        root = root.child(
            div()
                .id(ElementId::Name("preview-close".into()))
                .absolute()
                .right(px(PANEL_INSET))
                .top(px(PANEL_INSET))
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x141210A6))
                .rounded(rs(999.))
                .text_size(fs(14.))
                .text_color(rgb(0xFFFFFF))
                .cursor_pointer()
                .hover(|style| style.bg(rgba(0x141210E6)))
                .occlude()
                .child("✕")
                .on_click(cx.listener(|this, _event, window, cx| this.close(window, cx))),
        );
        // 缩放提示：首帧后 1.5s 露出，停 2s 再 0.3s 淡出（纯 opacity，不碰布局）。
        // hint_opacity 的口径是「开窗以来过了多少秒」：1.5s 前是 0，靠定时器把这一帧叫醒。
        let hint = if self.hint_at.is_some() {
            hint_opacity(self.opened_at.elapsed().as_secs_f32())
        } else {
            0.0
        };
        if hint > 0.0 {
            root = root.child(
                div()
                    .absolute()
                    .right(px(PANEL_INSET))
                    .bottom(px(PANEL_INSET + if self.large { 38.0 } else { 0.0 }))
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .bg(rgba(PANEL_BG))
                    .rounded(rs(999.))
                    .text_size(fs(12.))
                    .text_color(rgba(PANEL_LABEL_INK))
                    .opacity(hint)
                    .occlude()
                    .child(crate::shell::i18n::t(lang, "preview_hint")),
            );
            // 淡出要逐帧画：只有这一段会预约帧，结束后回到静态零重绘。
            let weak = cx.weak_entity();
            window.on_next_frame(move |_window, app| {
                let _ = weak.update(app, |_view, cx| cx.notify());
            });
        }
        // 大图才露的「用系统看图器打开」：应用内最多 3M 像素，要看 1:1 就走外壳。
        if self.large {
            let path = self.path.clone();
            root = root.child(
                div()
                    .id(ElementId::Name("preview-system".into()))
                    .absolute()
                    .right(px(PANEL_INSET))
                    .bottom(px(PANEL_INSET))
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgba(0xFFFFFFF2))
                    .border_1()
                    // 边框跟主题走（原来的 #E4DAD1 在深色主题里发脏）。
                    .border_color(palette.ink.opacity(0.12))
                    .rounded(rs(999.))
                    .shadow_sm()
                    .text_size(fs(12.))
                    .text_color(palette.ink)
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0xFFFFFF)).text_color(palette.accent))
                    .occlude()
                    .child(div().text_size(fs(11.)).text_color(palette.accent).child("⧉"))
                    .child(crate::shell::i18n::t(lang, "open_in_viewer"))
                    .on_click(cx.listener(move |_this, _event, _window, _cx| {
                        // 看图器立刻抢前台，用户下一步就是点它：这几下不算「点绳子外面」。
                        crate::platform::global_click::keep_open_for(1500);
                        if let Err(err) = crate::platform::shell_open::open_image(&path) {
                            eprintln!("用系统看图器打开失败：{err}");
                        }
                    })),
            );
        }
        // 1px 自绘边界：白图落在浅桌面上时，这是唯一能看出卡边的线
        // （窗口自身的边影是关掉的；用内描边而不是 BoxShadow spread，避免被窗口边缘裁掉）。
        root = root.child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w_full()
                .h_full()
                .rounded(rs(CARD_RADIUS))
                .border_1()
                .border_color(rgba(CARD_EDGE)),
        );
        root
    }
}

/// 打开无边框预览卡（同一时刻只留一扇：已开着就先关掉）。
pub fn open(target: Target, cx: &mut App) {
    close();
    // 只读文件头算初始尺寸，窗口一出来就是对的（不在左上角先闪一下再跳）。
    let (width, height) = image::image_dimensions(&target.path).unwrap_or((0, 0));
    let (card_w, card_h) = card_size(
        (width, height),
        crate::platform::win_frame::primary_work_area_logical(),
    );
    let (origin_x, origin_y) = crate::platform::win_frame::centered_origin(card_w, card_h);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(origin_x), px(origin_y)),
            size: size(px(card_w), px(card_h)),
        })),
        titlebar: None,
        // 允许拿焦点：滚轮缩放与键盘缩放要靠它。
        focus: true,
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
        let view = cx.new(|cx| PreviewCard::new(target, window, cx));
        cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
    });
    let Ok(handle) = result else {
        eprintln!("打开预览窗口失败");
        return;
    };
    let _ = handle.update(cx, |root, window, cx| {
        if let Ok(hwnd) = crate::platform::win_frame::hwnd_of(window) {
            PREVIEW_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        let _ = crate::platform::win_frame::center_on_monitor(window, card_w, card_h);
        let _ = crate::platform::win_frame::set_topmost(window);
        let _ = crate::platform::win_frame::disable_window_edge_shadow(window);
        let _ = crate::platform::app_icon::set_window_icon(window);
        let _ = &root;
        let _ = cx;
    });
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(40))
            .await;
        let _ = handle.update(cx, |_root, window, _cx| {
            let _ = crate::platform::win_frame::center_on_monitor(window, card_w, card_h);
            let _ = crate::platform::win_frame::show_window(window);
            window.activate_window();
        });
    })
    .detach();
    // 打开瞬间的几下点击（用户常常一点就动）：别被「点绳子外面」收掉绳子。
    crate::platform::global_click::keep_open_for(800);
}

#[cfg(test)]
mod tests {
    use super::{
        bucket, card_size, clamp_pan, hint_opacity, human_size, HINT_DELAY, HINT_FADE, HINT_HOLD,
        MIN_CARD_H, MIN_CARD_W, SCREEN_FIT,
    };

    /// 解码目标量化到 64px：连续缩放不会每滚一格换一张纹理。
    #[test]
    fn decode_target_is_bucketed() {
        assert_eq!(bucket(64.0), 64);
        assert_eq!(bucket(65.0), 128);
        assert_eq!(bucket(128.0), 128);
        assert_eq!(bucket(-5.0), 64, "下界托底到 64");
    }

    /// 字节数转人话的三档。
    #[test]
    fn human_size_three_ranges() {
        assert_eq!(human_size(900), "900 B");
        assert_eq!(human_size(1024 * 312), "312 KB");
        assert_eq!(human_size(1024 * 1024 * 3 / 2), "1.50 MB");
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

    /// 平移夹取：没放大就不能拖；放大后最多拖到边缘对齐。
    #[test]
    fn pan_is_clamped_to_image_edges() {
        assert_eq!(clamp_pan((50.0, -50.0), (100.0, 100.0), (100.0, 100.0)), (0.0, 0.0), "1:1 时不准拖");
        // 图 200、卡 100：单边最多 ±50。
        assert_eq!(clamp_pan((80.0, -80.0), (200.0, 200.0), (100.0, 100.0)), (50.0, -50.0));
        assert_eq!(clamp_pan((30.0, 10.0), (200.0, 200.0), (100.0, 100.0)), (30.0, 10.0));
    }

    /// 缩放提示：1.5s 才露、停 2s、0.3s 淡出后彻底消失。
    #[test]
    fn hint_appears_holds_and_fades() {
        assert_eq!(hint_opacity(0.0), 0.0);
        assert_eq!(hint_opacity(HINT_DELAY - 0.1), 0.0);
        assert_eq!(hint_opacity(HINT_DELAY + 0.1), 1.0);
        assert_eq!(hint_opacity(HINT_DELAY + HINT_HOLD), 1.0);
        let mid = hint_opacity(HINT_DELAY + HINT_HOLD + HINT_FADE / 2.0);
        assert!((mid - 0.5).abs() < 0.02, "淡出中点应约为 0.5：{mid}");
        assert_eq!(hint_opacity(HINT_DELAY + HINT_HOLD + HINT_FADE + 0.1), 0.0);
    }
}
