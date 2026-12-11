//! 纸票与工作区定位；只在入场/退场时请求动画帧。
use super::Class;
use ui_card::{fileicon, peekimg};
use clip_win::win_frame;
use ui_kit::{i18n::{self, Lang}, theme::{Palette, rs}};
use clip_core::model::{ClipItem, Kind};
use gpui_kit::*;
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::*,
    System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IBindCtx},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Shell::{
            DefSubclassProc, IShellItemImageFactory, RemoveWindowSubclass,
            SHCreateItemFromParsingName, SIIGBF_INCACHEONLY, SIIGBF_THUMBNAILONLY,
            SetWindowSubclass,
        },
        WindowsAndMessaging::*,
    },
};

const PAPER_WIDTH: f32 = 320.;
// 给圆角抗锯齿和纸边阴影留出透明空间，不贴着窗口裁切。
const GUTTER: f32 = 6.;
const PAPER_TOP: f32 = 12.;
const WIDTH: f32 = PAPER_WIDTH + 2. * GUTTER;
const THUMB: f32 = 40.;

#[derive(Clone, PartialEq)]
pub(super) enum Preview {
    Image(PathBuf),
    File(PathBuf, fileicon::Family),
}
impl Preview {
    pub fn from_item(item: &ClipItem) -> Option<Self> {
        match item.kind {
            Kind::Image => item
                .thumb_path
                .as_ref()
                .or(item.image_path.as_ref())
                .cloned()
                .map(Self::Image),
            Kind::File => item.files.first().map(|path| {
                Self::File(
                    path.clone(),
                    fileicon::Family::of_path(
                        path,
                        item.dir_flags.first().copied().unwrap_or(false),
                    ),
                )
            }),
            _ => None,
        }
    }
}

/// 只读资源管理器已有的缩略图，不启动文档预览处理器。
fn cached_file_thumbnail(path: &Path, edge: u32) -> Option<Arc<RenderImage>> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = (|| {
            let item: IShellItemImageFactory = SHCreateItemFromParsingName(
                windows::core::PCWSTR(path.as_ptr()),
                None::<&IBindCtx>,
            )
            .ok()?;
            let side = edge as i32;
            let bitmap = item
                .GetImage(
                    SIZE { cx: side, cy: side },
                    SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY,
                )
                .ok()?;
            let image = (|| {
                let mut bm = BITMAP::default();
                if GetObjectW(
                    bitmap.into(),
                    size_of::<BITMAP>() as i32,
                    Some((&mut bm as *mut BITMAP).cast()),
                ) == 0
                {
                    return None;
                }
                let (w, h) = (bm.bmWidth, bm.bmHeight);
                if !(1..=side).contains(&w) || !(1..=side).contains(&h) {
                    return None;
                }
                let mut info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut pixels = vec![0; (w * h * 4) as usize];
                let dc = GetDC(None);
                let rows = GetDIBits(
                    dc,
                    bitmap,
                    0,
                    h as u32,
                    Some(pixels.as_mut_ptr().cast()),
                    &mut info,
                    DIB_RGB_COLORS,
                );
                let _ = ReleaseDC(None, dc);
                if rows != h {
                    return None;
                }
                // 有些缓存位图没有 alpha 通道，整张都是 0 时按不透明像素处理。
                if pixels.iter().skip(3).step_by(4).all(|&a| a == 0) {
                    for alpha in pixels.iter_mut().skip(3).step_by(4) {
                        *alpha = 255;
                    }
                }
                let bgra = image::RgbaImage::from_raw(w as u32, h as u32, pixels)?;
                Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])))
            })();
            let _ = DeleteObject(bitmap.into());
            image
        })();
        CoUninitialize();
        result
    }
}

// GPUI 默认对 WM_MOUSEACTIVATE 返回 MA_ACTIVATE，需截住但保留鼠标点击。
unsafe extern "system" fn no_activate(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(no_activate), id);
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct WorkArea {
    pub monitor: isize,
    rect: RECT,
    pub scale: f32,
    horizontal: i32,
    vertical: i32,
}
impl WorkArea {
    /// 使用目标屏工作区物理坐标，支持任务栏和负坐标副屏。
    pub fn under_cursor(position: &str) -> Option<Self> {
        let (x, y) = win_frame::cursor_screen_pos().ok()?;
        let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetMonitorInfoW(monitor, &mut info) }.ok().ok()?;
        let (mut dpi, mut ydpi) = (96, 96);
        let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut ydpi) };
        let (horizontal, vertical) = match position {
            "top-left" => (-1, -1),
            "top" => (0, -1),
            "left" => (-1, 0),
            "right" => (1, 0),
            "bottom-left" => (-1, 1),
            "bottom" => (0, 1),
            "bottom-right" => (1, 1),
            _ => (1, -1),
        };
        Some(Self {
            monitor: monitor.0 as isize,
            rect: info.rcWork,
            scale: dpi as f32 / 96.,
            horizontal,
            vertical,
        })
    }
    /// 新窗在隐藏创建前取得初始落点。
    pub fn anchor(self, h: f32) -> (i32, i32) {
        self.position(&[h], 0, h)
    }
    /// 按各票高度和 8px 间距排列，侧边以整组中线居中。
    fn position(self, heights: &[f32], slot: usize, h: f32) -> (i32, i32) {
        let s = self.scale;
        let width = (WIDTH * s).round() as i32;
        let height = (h * s).round() as i32;
        let margin = (16. * s).round() as i32;
        let offset =
            ((heights.iter().take(slot).sum::<f32>() + slot as f32 * 8.) * s).round() as i32;
        let total = ((heights.iter().sum::<f32>() + heights.len().saturating_sub(1) as f32 * 8.)
            * s)
            .round() as i32;
        let r = self.rect;
        let x = match self.horizontal {
            -1 => r.left + margin,
            0 => r.left + (r.right - r.left - width) / 2,
            _ => r.right - margin - width,
        };
        let y = match self.vertical {
            -1 => r.top + margin + offset,
            0 => r.top + (r.bottom - r.top - total) / 2 + offset,
            _ => r.bottom - margin - height - offset,
        };
        (
            x.clamp(r.left, (r.right - width).max(r.left)),
            y.clamp(r.top, (r.bottom - height).max(r.top)),
        )
    }
    /// 按物理像素定位透明客户区，不预留系统边框，也不激活窗口。
    pub fn place(self, window: &Window, heights: &[f32], slot: usize, h: f32) {
        let Ok(hwnd) = win_frame::hwnd_of(window) else {
            return;
        };
        let (x, y) = self.position(heights, slot, h);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                (WIDTH * self.scale).round() as i32,
                (h * self.scale).round() as i32,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

pub(super) struct Ticket {
    frames: ui_kit::motion::FrameClock,
    pub class: Class,
    pub updated: Instant,
    pub closing: bool,
    title: String,
    detail: String,
    preview: Option<Preview>,
    thumbnail: Option<Arc<RenderImage>>,
    loading_thumbnail: Option<Task<()>>,
    palette: Palette,
    lang: Lang,
    reduced: bool,
    hovered: bool,
    remaining: Option<Duration>,
    deadline: Option<Instant>,
    timer: Option<Task<()>>,
    opened: Option<Instant>,
    exit: Option<Instant>,
    handle: Option<WindowHandle<Self>>,
}
impl Ticket {
    /// 初始化还未显示的票；计时从 show 开始。
    pub fn new(
        class: Class,
        title: String,
        detail: String,
        preview: Option<Preview>,
        duration: Option<Duration>,
        palette: Palette,
        lang: Lang,
        reduced: bool,
    ) -> Self {
        Self {
            frames: Default::default(),
            class,
            title,
            detail,
            preview,
            thumbnail: None,
            loading_thumbnail: None,
            palette,
            lang,
            reduced,
            updated: Instant::now(),
            closing: false,
            hovered: false,
            remaining: duration,
            deadline: None,
            timer: None,
            opened: None,
            exit: None,
            handle: None,
        }
    }
    /// 复制票有正文时高 76；上方另留 12 给木夹。
    pub fn height(&self) -> f32 {
        PAPER_TOP + GUTTER + self.paper_height()
    }

    fn paper_height(&self) -> f32 {
        if self.detail.is_empty() && self.preview.is_none() {
            56.
        } else {
            76.
        }
    }

    fn load_thumbnail(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.clone() else {
            return;
        };
        // 每票只持有一张小纹理，替换或关闭即回收，不交给 GPUI 的路径缓存。
        let edge = (THUMB * 2.) as u32;
        let decode = cx.background_executor().spawn(async move {
            match preview {
                Preview::Image(path) => peekimg::decode(&path, edge, edge),
                Preview::File(path, _) => cached_file_thumbnail(&path, edge),
            }
        });
        self.loading_thumbnail = Some(cx.spawn(async move |this, cx| {
            let decoded = decode.await;
            let _ = this.update(cx, |ticket, cx| {
                ticket.thumbnail = decoded;
                cx.notify();
            });
        }));
    }

    fn clear_thumbnail(&mut self, window: &mut Window) {
        self.loading_thumbnail = None;
        if let Some(image) = self.thumbnail.take() {
            let _ = window.drop_image(image);
        }
    }

    pub fn close(&mut self, window: &mut Window) {
        self.clear_thumbnail(window);
        window.remove_window();
    }
    /// 小窗不进任务栏，隐藏创建且不抢焦点。
    pub fn options(&self, x: i32, y: i32, scale: f32) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(x as f32 / scale), px(y as f32 / scale)),
                size: size(px(WIDTH), px(self.height())),
            })),
            kind: WindowKind::PopUp,
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            show: false,
            focus: false,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        }
    }
    /// 显式指定 WS_POPUP，避免 GPUI 的零样式被 Windows 当成有框的 WS_OVERLAPPED。
    pub fn prepare_frame(window: &Window) {
        if let Ok(hwnd) = win_frame::hwnd_of(window) {
            unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, WS_POPUP.0 as isize) };
        }
    }

    /// 沿用迁移窗的首帧顺序；这里用 SW_SHOWNOACTIVATE，不转移输入焦点。
    pub fn show(
        &mut self,
        handle: WindowHandle<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle = Some(handle);
        self.load_thumbnail(cx);
        let _ = win_frame::disable_window_edge_shadow(window);
        let Ok(hwnd) = win_frame::hwnd_of(window) else {
            window.remove_window();
            return;
        };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
            if !SetWindowSubclass(hwnd, Some(no_activate), 1, 0).as_bool()
                || PostMessageW(Some(hwnd), WM_PAINT, Default::default(), Default::default())
                    .is_err()
            {
                window.remove_window();
                return;
            }
        }
        cx.notify();
        window.on_next_frame(move |_, cx| {
            cx.spawn(async move |cx| {
                let _ = handle.update(cx, |ticket, window, cx| {
                    if let Ok(hwnd) = win_frame::hwnd_of(window) {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        }
                    }
                    ticket.opened = Some(Instant::now());
                    ticket.arm(cx);
                    cx.notify();
                });
            })
            .detach();
        });
    }
    /// 连续复制更新同一张票，停表状态不变。
    pub fn replace(
        &mut self,
        title: String,
        detail: String,
        preview: Option<Preview>,
        duration: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.title = title;
        self.detail = detail;
        if self.preview != preview {
            self.clear_thumbnail(window);
            self.preview = preview;
            self.load_thumbnail(cx);
        }
        self.updated = Instant::now();
        self.remaining = duration;
        self.timer = None;
        self.deadline = None;
        if self.opened.is_some() && !self.hovered {
            self.arm(cx);
        }
        cx.notify();
    }
    /// 定时器可取消，hover 停表时保存剩余时间而不是重置倒计时。
    fn arm(&mut self, cx: &mut Context<Self>) {
        let Some(wait) = self.remaining else { return };
        self.deadline = Some(Instant::now() + wait);
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |state, cx| state.dismiss(cx));
        }));
    }
    /// 既处理元素 hover 也处理跨 HWND 离开；常驻票没有计时器。
    fn hover(&mut self, hover: bool, cx: &mut Context<Self>) {
        if self.hovered == hover || self.closing {
            return;
        }
        self.hovered = hover;
        if hover {
            if let Some(deadline) = self.deadline.take() {
                self.remaining = Some(deadline.saturating_duration_since(Instant::now()));
            }
            self.timer = None;
        } else {
            self.arm(cx);
        }
        cx.notify();
    }
    /// 退场动画结束后关窗，剩余票重新排列。
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let Some(handle) = self.handle else { return };
        self.closing = true;
        self.exit = Some(Instant::now());
        let duration = if self.reduced {
            Duration::ZERO
        } else {
            Duration::from_millis(140)
        };
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(duration).await;
            cx.update(|cx| super::remove(handle, cx));
        })
        .detach();
        cx.notify();
    }
}
impl Render for Ticket {
    /// 320px 纸票、陶土木夹、一截绳；只有票型图标和左色条使用分类色。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hovered && !window.is_window_hovered() {
            self.hover(false, cx);
        }
        let p = self.palette;
        let dark = p.card.r < 0.45;
        let (shade, icon) = match self.class {
            Class::Copy => (if dark { 0x77C88B } else { 0x27743E }, "✓"),
            Class::Warning => (if dark { 0xF0C66A } else { 0x986011 }, "△"),
            Class::Error => (if dark { 0xFF9184 } else { 0xB73932 }, "×"),
            _ => (if dark { 0x9EBEFA } else { 0x365E9B }, "→"),
        };
        let line = rgb(if dark { 0x68625F } else { 0xE5E1DE });
        let (offset, opacity) = if self.reduced {
            (0., 1.)
        } else if let Some(start) = self.exit {
            let t = (start.elapsed().as_secs_f32() / 0.140).min(1.);
            if t < 1. {
                self.frames.request(window, cx, clip_win::motion::window_hz);
            }
            (-6. * t, 1. - t)
        } else if let Some(start) = self.opened {
            let t = (start.elapsed().as_secs_f32() / 0.120).min(1.);
            if t < 1. {
                self.frames.request(window, cx, clip_win::motion::window_hz);
            }
            (-8. * (1. - t).powi(3), 1. - (1. - t).powi(3))
        } else {
            (-8., 0.)
        };
        let paper_h = self.paper_height();
        let preview = self.preview.as_ref().map(|preview| {
            let frame = div()
                .absolute()
                .left(px(27.))
                .top(px((paper_h - THUMB) / 2.))
                .size(px(THUMB))
                .flex()
                .justify_center()
                .items_center()
                .rounded(rs(5.))
                .border_1()
                .border_color(line)
                .bg(p.panel);
            match (preview, &self.thumbnail) {
                (_, Some(image)) => frame.child(
                    img(image.clone())
                        .size(px(THUMB - 4.))
                        .object_fit(ObjectFit::Contain),
                ),
                (Preview::Image(_), None) => {
                    frame.child(fileicon::row_icon(fileicon::Family::Image))
                }
                (Preview::File(_, family), None) => frame.child(fileicon::row_icon(*family)),
            }
        });
        let mut content = div()
            .absolute()
            .left(px(if preview.is_some() { 77. } else { 51. }))
            .right(px(34.))
            .top_0()
            .bottom_0()
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(self.title.clone()),
            );
        if !self.detail.is_empty() {
            content = content.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .max_h(px(36.))
                    .overflow_hidden()
                    .text_color(p.ink_soft)
                    .child(self.detail.clone()),
            );
        }
        let mut paper = div()
            .absolute()
            .top(px(PAPER_TOP))
            .left(px(GUTTER))
            .w(px(PAPER_WIDTH))
            .h(px(paper_h))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .border_1()
            .border_color(line)
            .bg(p.card)
            .shadow_sm()
            .text_color(p.ink)
            .child(
                div()
                    .absolute()
                    .left(px(14.))
                    .top(px(10.))
                    .w(px(3.))
                    .h(px(paper_h - 20.))
                    .rounded(rs(2.))
                    .bg(rgb(shade)),
            )
            .child(preview.unwrap_or_else(|| {
                div()
                    .absolute()
                    .left(px(27.))
                    .top(px((paper_h - 20.) / 2.))
                    .w(px(16.))
                    .text_size(px(16.))
                    .text_color(rgb(shade))
                    .child(icon)
            }))
            .child(content)
            .child(
                div()
                    .absolute()
                    .right(px(10.))
                    .top(px((paper_h - 30.) / 2.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .children((0..3).map(|_| div().w(px(1.)).h(px(8.)).bg(line))),
            );
        if self.hovered {
            let lang = self.lang;
            paper = paper.child(
                div()
                    .id("ticket-close")
                    .group("ticket-close")
                    .absolute()
                    .right(px(4.))
                    .top(px(4.))
                    .size(px(20.))
                    .rounded(rs(10.))
                    .border_1()
                    .border_color(line)
                    .bg(p.panel)
                    .text_color(p.ink_soft)
                    .text_size(px(14.))
                    .line_height(px(16.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |x| x.border_color(p.rope).text_color(p.ink))
                    .child("×")
                    // GPUI 浮层仍受本窗口裁切，把说明固定在按钮左边的纸面内。
                    .child(
                        div()
                            .absolute()
                            .right(px(24.))
                            .top_0()
                            .w(px(120.))
                            .whitespace_nowrap()
                            .px(px(6.))
                            .h(px(20.))
                            .flex()
                            .justify_center()
                            .items_center()
                            .rounded(rs(5.))
                            .border_1()
                            .border_color(line)
                            .bg(p.panel)
                            .text_color(p.ink)
                            .text_size(px(11.))
                            .invisible()
                            .group_hover("ticket-close", |s| s.visible())
                            .child(i18n::t(lang, "app.notify.close")),
                    )
                    .on_click(cx.listener(|state, _, _, cx| state.dismiss(cx))),
            );
        }
        div()
            .id("ticket")
            .size_full()
            .on_hover(cx.listener(|state, hovered, _, cx| state.hover(*hovered, cx)))
            .on_mouse_move(cx.listener(|state, _, window, cx| {
                if window.is_window_hovered() {
                    state.hover(true, cx);
                }
            }))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(offset))
                    .h(px(self.height()))
                    .opacity(opacity)
                    .child(
                        div()
                            .absolute()
                            .left(px((WIDTH - 56.) / 2.))
                            .top(px(PAPER_TOP - 2.))
                            .w(px(56.))
                            .h(px(2.))
                            .rounded(rs(1.))
                            .bg(p.rope),
                    )
                    .child(paper)
                    .child(
                        div()
                            .absolute()
                            .left(px((WIDTH - 18.) / 2.))
                            .top_0()
                            .w(px(18.))
                            .h(px(20.))
                            .rounded(rs(3.))
                            .bg(rgb(0xC0553B))
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .w_full()
                                    .h(px(4.))
                                    .bg(rgb(0x9E3C27)),
                            ),
                    ),
            )
    }
}

