//! 独立纸窗共用的几何、拖动和缩放。

use clip_store::settings::{FloatingView, PreviewPosition};
use clip_win::{floating, resize, win_frame};
use gpui_kit::{base::Root, *};
use ui_kit::{app_state, i18n, theme::rs};

const MIN: (f32, f32) = (420., 280.);
const DRAG_HEIGHT: f32 = 28.;
const PAPER_TOP: f32 = 10.;
const PAPER: u32 = 0xFFFDFB;
const PAPER_RADIUS: f32 = 12.;
const DRAG_GROUP: &str = "paper-drag";

fn limits(monitor: &floating::Monitor) -> (f32, f32) {
    let (_, _, w, h) = monitor.work;
    (w as f32 * 0.9 / monitor.scale, h as f32 * 0.9 / monitor.scale)
}

fn dimensions(value: (f32, f32), max: (f32, f32)) -> (f32, f32) {
    (value.0.clamp(MIN.0.min(max.0), max.0), value.1.clamp(MIN.1.min(max.1), max.1))
}

fn frame(monitor: &floating::Monitor, saved: Option<&FloatingView>, default: (f32, f32), cursor: Option<(i32, i32)>) -> win_frame::WindowFrame {
    let (left, top, work_w, work_h) = monitor.work;
    let physical = |v: f32| (v * monitor.scale).round() as i32;
    let valid = saved.filter(|s| {
        if s.monitor_id != monitor.id || ![s.x, s.y, s.w, s.h].iter().all(|v| v.is_finite()) || s.w <= 0. || s.h <= 0. {
            return false;
        }
        let (w, h) = (work_w as f32 / monitor.scale, work_h as f32 / monitor.scale);
        let visible = |origin: f32, size: f32, work: f32| ((origin + size).min(work) - origin.max(0.)).max(0.);
        visible(s.x, s.w, w) * visible(s.y, s.h, h) > s.w * s.h * 0.2
    });
    let (w, h) = dimensions(valid.map_or(default, |s| (s.w, s.h)), limits(monitor));
    let (width, height) = (physical(w), physical(h));
    let (x, y) = if let Some((x, y)) = cursor {
        let place = |pointer: i32, start: i32, extent: i32, size: i32| {
            let pad = physical(8.).min((extent - size).max(0) / 2);
            let offset = physical(12.);
            let upper = start + extent - size - pad;
            let after = pointer + offset;
            (if after <= upper { after } else { pointer - offset - size })
                .clamp(start + pad, upper.max(start + pad))
        };
        (place(x, left, work_w, width), place(y, top, work_h, height))
    } else if let Some(saved) = valid {
        (left + physical(saved.x), top + physical(saved.y))
    } else {
        (left + (work_w - width) / 2, top + (work_h - height) / 2)
    };
    win_frame::WindowFrame { x, y, width, height, client_width: width, client_height: height }
}

fn logical_bounds(frame: win_frame::WindowFrame, scale: f32) -> Bounds<Pixels> {
    let logical = |value: i32| px(value as f32 / scale);
    Bounds::new(
        point(logical(frame.x), logical(frame.y)),
        size(logical(frame.client_width), logical(frame.client_height)),
    )
}

fn remember(window: &Window, cx: &mut App) {
    let Ok(hwnd) = win_frame::hwnd_of(window) else { return };
    let Some(monitor) = floating::for_window(hwnd.0 as isize) else { return };
    let Ok((x, y, width, height)) = win_frame::client_screen_rect(window) else { return };
    let (left, top, _, _) = monitor.work;
    let logical = |px: i32| px as f32 / monitor.scale;
    let value = FloatingView {
        x: logical(x - left), y: logical(y - top),
        w: logical(width), h: logical(height), monitor_id: monitor.id,
    };
    if app_state::read(cx).settings.floating_view.as_ref() != Some(&value) {
        let prefs = app_state::update(cx, |prefs| prefs.floating_view = Some(value));
        if let Err(error) = clip_store::settings::save_settings(&prefs) {
            eprintln!("保存浮窗位置失败：{error}");
        }
    }
}

pub trait Paper: 'static + Sized {
    const SPACE_CLOSE: bool = false;
    fn content(&mut self, size: Size<Pixels>, window: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement;
    fn surface_color(&self, _cx: &App) -> Rgba { rgb(PAPER) }
    fn focus(&self) -> Option<FocusHandle> { None }
    fn escape(&mut self, _cx: &mut Context<Shell<Self>>) -> bool { true }
    fn zoom(&mut self, _by: f32, _cx: &mut Context<Shell<Self>>) {}
    /// 关窗前清掉只属于这张纸的临时资源（例如图片解码纹理）。
    fn closing(&mut self, _window: &mut Window, _cx: &mut App) {}
}

pub struct Shell<P> {
    pub paper: P,
    focus: FocusHandle,
    resize: Option<resize::Drag>,
    moving: bool,
    hwnd: isize,
}

impl<P> Drop for Shell<P> {
    fn drop(&mut self) {
        clip_win::esc_hook::unregister_paper(self.hwnd);
    }
}

impl<P: Paper> Shell<P> {
    pub fn close(&mut self, window: &mut Window, cx: &mut App) {
        remember(window, cx);
        self.paper.closing(window, cx);
        window.remove_window();
    }

    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.moving && self.resize.is_none() && self.paper.escape(cx) {
            self.close(window, cx);
        }
    }
}

impl<P: Paper> Render for Shell<P> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let radius = rs(PAPER_RADIUS);
        let surface_color = self.paper.surface_color(cx);
        // 与设置窗一样，WM_SIZE 更新视口后连同正文一起重排。
        let content = self.paper.content(size(viewport.width, (viewport.height - px(PAPER_TOP + DRAG_HEIGHT)).max(px(0.))), window, cx);
        let lang = i18n::resolve(&app_state::read(cx).settings.lang);
        let mut root = div().size_full().overflow_hidden().track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" || (P::SPACE_CLOSE && this.focus.is_focused(window) && matches!(event.keystroke.key.as_str(), "space" | " ") && !event.is_held) {
                    cx.stop_propagation();
                    this.escape(window, cx);
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if event.modifiers.control && !this.moving && this.resize.is_none() {
                    cx.stop_propagation();
                    this.paper.zoom(event.delta.pixel_delta(px(16.)).y.as_f32(), cx);
                }
            }))
            // 顶栏和关闭按钮以纸顶为共同基准，纸顶上方只留给木夹。
            .child(div().absolute().inset_0().top(px(PAPER_TOP)).overflow_hidden()
                .child(ui_kit::corners::paper_face(radius, surface_color, None))
                .child(div().id(DRAG_GROUP).group(DRAG_GROUP).relative().w_full().h(px(DRAG_HEIGHT))
                    .overflow_hidden().pl(px(14.)).flex().items_center().cursor(CursorStyle::OpenHand)
                    .text_size(px(10.)).text_color(rgb(0x624A36))
                    // 顶栏只显示高亮的上段，避免 GPUI 按栏高的一半缩小上圆角；常态即高亮。
                    .child(div().id("paper-drag-highlight").absolute().top_0().left_0().right_0()
                        .h((px(DRAG_HEIGHT) + radius * 1.23).max(radius * 2.46))
                        .child(ui_kit::corners::paper_face(radius, rgb(0xF3E5D3), None))
                        .group_active(DRAG_GROUP, |s| s.opacity(0.78)))
                    .child(div().child(i18n::t(lang, "preview.drag")))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                        if !this.moving && this.resize.is_none() && win_frame::begin_window_drag(window).is_ok() {
                            clip_win::esc_hook::paper_interacting(true);
                            this.moving = true;
                            follow(window, cx.entity().downgrade());
                        }
                    })))
                .child(content)
                // 按钮覆盖在顶栏上，单独拦截点击，避免触发拖动。
                .child(div().id("paper-close").absolute().top(px((DRAG_HEIGHT - 22.) / 2.)).right(px(8.))
                    .w(px(22.)).h(px(22.)).rounded_full().flex().items_center().justify_center()
                    .bg(rgb(0xF4F1EF)).text_xs().text_color(rgb(0x6F666B)).cursor_pointer().occlude()
                    .hover(|s| s.bg(rgb(0xEDE8E4))).active(|s| s.bg(rgb(0xE2D9D4)))
                    .child("✕")
                    .on_click(cx.listener(|this, _, window, cx| this.escape(window, cx)))))
            .child(wooden_clip(viewport.width));
        for grip in resize::grips(cx, viewport, 6., |this: &mut Self, edge, window, cx| {
            if this.moving || this.resize.is_some() { return; }
            this.resize = resize::Drag::begin(edge, window, window.scale_factor());
            if this.resize.is_some() {
                clip_win::esc_hook::paper_interacting(true);
                follow(window, cx.entity().downgrade());
            }
        }) {
            root = root.child(grip);
        }
        root
    }
}

fn wooden_clip(width: Pixels) -> Div {
    // 木夹从客户区顶边开始绘制，完整露出纸顶上方的部分与孔位。
    div().absolute().left(width / 2. - px(13.)).top(px(0.)).w(px(26.)).h(px(21.))
        .rounded_tl(rs(3.)).rounded_tr(rs(3.)).rounded_bl(rs(6.)).rounded_br(rs(6.))
        .bg(linear_gradient(180., linear_color_stop(rgb(0xDCC08F), 0.), linear_color_stop(rgb(0x8A6C3E), 1.)))
        .shadow_sm()
        .child(div().absolute().left(px(8.)).top(px(4.)).w(px(10.)).h(px(5.))
            .rounded_full().bg(rgb(PAPER)).border_t_1().border_color(rgb(0xB08D57)))
}

fn follow<P: Paper>(window: &mut Window, view: WeakEntity<Shell<P>>) {
    window.on_next_frame(move |window, cx| {
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let pressed = win_frame::left_button_down();
            let Ok(target) = view.update(cx, |view, _| {
                let drag = view.resize.as_mut()?;
                let max = floating::for_window(drag.hwnd).map(|monitor| limits(&monitor));
                let min = max.map_or(MIN, |max| dimensions(MIN, max));
                drag.next_frame(min, max).map(|frame| (drag.hwnd, frame))
            }) else { return; };
            // 与设置窗共用做法：释放 App 借用后再发同步 WM_SIZE。
            let applied = target.is_none_or(|(hwnd, frame)| win_frame::apply_window_frame_raw(hwnd, frame).is_ok());
            if pressed && applied {
                let _ = handle.update(cx, |_, window, _| follow(window, view));
            } else {
                let _ = view.update(cx, |view, _| {
                    view.resize = None;
                    view.moving = false;
                    clip_win::esc_hook::paper_interacting(false);
                });
            }
        }).detach();
    });
}

pub fn open<P: Paper>(default: (f32, f32), cx: &mut App, make: impl FnOnce(&mut Window, &mut Context<Shell<P>>) -> P) -> Option<(WindowHandle<Root>, Entity<Shell<P>>)> {
    let prefs = &app_state::read(cx).settings;
    let saved = prefs.floating_view.as_ref();
    let cursor = win_frame::cursor_screen_pos().ok();
    let use_cursor = prefs.preview_position == PreviewPosition::Cursor;
    let monitor = if use_cursor { cursor.and_then(floating::at_point) }
        else { saved.and_then(|s| floating::by_id(&s.monitor_id)) }
        .or_else(|| floating::at_point((0, 0)))?;
    let frame = frame(&monitor, saved, default, cursor.filter(|_| use_cursor));
    let mut entity = None;
    let handle = cx.open_window(WindowOptions {
        titlebar: None, focus: false, show: false, kind: WindowKind::PopUp,
        is_resizable: false, is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        display_id: Some(DisplayId::new(monitor.raw)),
        window_bounds: Some(WindowBounds::Windowed(logical_bounds(frame, monitor.scale))),
        ..Default::default()
    }, |window, cx| {
        let hwnd = win_frame::hwnd_of(window).map_or(0, |hwnd| hwnd.0 as isize);
        let view = cx.new(|cx| {
            cx.observe_global::<app_state::AppState>(|_, cx| cx.notify()).detach();
            Shell { paper: make(window, cx), focus: cx.focus_handle(), resize: None, moving: false, hwnd }
        });
        entity = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
    }).map_err(|error| eprintln!("打开浮窗失败：{error}")).ok()?;
    let entity = entity?;
    let focus = entity.read(cx).paper.focus().unwrap_or_else(|| entity.read(cx).focus.clone());
    let raw = handle.update(cx, |_, window, cx| {
        let raw = win_frame::hwnd_of(window).ok()?.0 as isize;
        let _ = win_frame::configure_paper_frame(window);
        let _ = win_frame::set_topmost(window);
        let _ = win_frame::disable_window_edge_shadow(window);
        let _ = clip_win::app_icon::set_window_icon(window);
        if cfg!(debug_assertions) && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some() {
            window.set_window_title("ClipLine Paper Popup");
        }
        window.on_window_should_close(cx, {
            let view = entity.downgrade();
            move |window, cx| view.update(cx, |shell, cx| shell.escape(window, cx)).is_err()
        });
        window.focus(&focus, cx);
        Some(raw)
    }).ok().flatten()?;
    cx.spawn(async move |cx| {
        // 先给隐藏窗套上最终矩形。退出 App 借用，保证 WM_SIZE 能更新画布。
        if let Err(error) = win_frame::apply_window_frame_raw(raw, frame) {
            eprintln!("定位浮窗失败：{error}");
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return;
        }
        let _ = handle.update(cx, |_, window, _| {
            window.refresh();
            window.on_next_frame(move |_, cx| {
                cx.spawn(async move |cx| {
                    let _ = handle.update(cx, |_, window, _| {
                        // 首帧之后直接显示并转移焦点。GPUI 的 activate_window
                        // 会再次套用隐藏创建时缓存的 placement，覆盖已绘制的尺寸。
                        let _ = win_frame::show_window(window);
                        clip_win::esc_hook::register_paper(raw);
                        if cfg!(debug_assertions)
                            && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some()
                            && std::env::var_os("CLIPLINE_PAPER_PREVIEW").is_some_and(|value| value == "1")
                        {
                            match win_frame::client_screen_rect(window) {
                                Ok((x, y, w, h)) => eprintln!("PAPER_RECT={w}×{h}@{x},{y}"),
                                Err(error) => eprintln!("读取浮窗实测尺寸失败：{error}"),
                            }
                        }
                    });
                }).detach();
            });
            win_frame::request_paint(window);
        });
    }).detach();
    clip_win::global_click::keep_open_for(800);
    Some((handle, entity))
}

#[cfg(test)]
mod tests {
    use super::{frame, logical_bounds};
    use gpui_kit::{px, size};
    use clip_store::settings::FloatingView;
    use clip_win::floating::Monitor;

    #[test]
    fn first_preview_client_geometry_at_three_dpi_scales() {
        let check = |scale, expected| {
            let monitor = Monitor { raw: 0, id: "primary".into(), work: (0, 0, 1920, 1040), scale };
            let target = frame(&monitor, None, (720., 520.), None);
            assert_eq!(logical_bounds(target, scale).size, size(px(720.), px(520.)));
            let (w, h) = (target.client_width, target.client_height);
            assert_eq!((w, h), expected);
            assert!((2 * target.x + w - 1920).abs() <= 1);
            assert!((2 * target.y + h - 1040).abs() <= 1);
            (w, h)
        };
        assert_eq!(check(1., (720, 520)), (720, 520));
        assert_eq!(check(1.25, (900, 650)), (900, 650));
        assert_eq!(check(1.5, (1080, 780)), (1080, 780));
    }

    #[test]
    fn first_preview_shrinks_to_ninety_percent_of_small_work_area() {
        let monitor = Monitor { raw: 0, id: "small".into(), work: (-600, 50, 600, 400), scale: 1.5 };
        let target = frame(&monitor, None, (720., 520.), None);
        assert_eq!(logical_bounds(target, monitor.scale).size, size(px(360.), px(240.)));
        assert_eq!((target.x, target.y, target.client_width, target.client_height), (-570, 70, 540, 360));
    }

    #[test]
    fn remembered_geometry_uses_logical_pixels_and_rejects_lost_or_offscreen_windows() {
        let monitor = Monitor { raw: 0, id: "left".into(), work: (-1920, 60, 1920, 1080), scale: 1.5 };
        let mut saved = FloatingView { x: 50., y: 40., w: 600., h: 400., monitor_id: "left".into() };
        let default = (720., 520.);
        let placement = |saved: &FloatingView| {
            let f = frame(&monitor, Some(saved), default, None);
            (f.x, f.y, f.width, f.height)
        };
        assert_eq!(placement(&saved), (-1845, 120, 900, 600));
        saved.x = -480.;
        assert_eq!(placement(&saved), (-1500, 210, 1080, 780), "八成越界时使用默认尺寸居中");
        saved.x = 50.;
        saved.monitor_id = "removed".into();
        assert_eq!(placement(&saved), (-1500, 210, 1080, 780));
    }

    #[test]
    fn cursor_placement_flips_at_edges_and_stays_inside_small_work_areas() {
        let monitor = Monitor { raw: 0, id: "left".into(), work: (-1920, 60, 1920, 1080), scale: 1.5 };
        let default = (720., 520.);
        let after = frame(&monitor, None, default, Some((-1800, 100)));
        assert_eq!((after.x, after.y), (-1782, 118));
        let before = frame(&monitor, None, default, Some((-10, 1139)));
        assert_eq!((before.x, before.y), (-1108, 341));
        let tiny = Monitor { work: (0, 0, 128, 100), scale: 2., ..monitor };
        let f = frame(&tiny, None, default, Some((127, 99)));
        assert!(f.x + f.width <= 128 && f.y + f.height <= 100, "光标定位不可把浮窗推出小工作区");
    }
}
