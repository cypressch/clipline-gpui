//! 托盘右键菜单：夹在短绳上的操作札，由 GPUI 界面线程展示。

use std::time::Instant;

use clip_win::{floating, rope::{self, RopeEvent}, win_frame::{self, WindowFrame}};
use gpui_kit::*;
use ui_kit::{app_state, corners::paper_face, i18n, theme, widgets::{self, ActionTone}};

const GUTTER: f32 = 6.;
const PANEL_WIDTH: f32 = 188.;
const PANEL_HEIGHT: f32 = 216.;
const WIDTH: f32 = PANEL_WIDTH + 2. * GUTTER;
const HEIGHT: f32 = PANEL_HEIGHT + 2. * GUTTER;
const OPEN_SECONDS: f32 = 0.15;

fn open_ease(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

#[derive(Clone, Copy)]
enum Action { Rope, Listen, Settings, Data, Quit }

const ACTIONS: [Action; 5] = [Action::Rope, Action::Listen, Action::Settings, Action::Data, Action::Quit];

fn action_icon(action: Action, shown: bool, listening: bool, color: Rgba) -> impl IntoElement {
    let strokes: &[&[(f32, f32)]] = match action {
        Action::Rope if shown => &[&[(2., 2.), (10., 2.)], &[(3., 7.), (6., 4.), (9., 7.)], &[(6., 4.), (6., 10.)]],
        Action::Rope => &[&[(2., 2.), (10., 2.)], &[(3., 7.), (6., 10.), (9., 7.)], &[(6., 4.), (6., 10.)]],
        Action::Listen if listening => &[&[(4., 2.), (4., 10.)], &[(8., 2.), (8., 10.)]],
        Action::Listen => &[&[(3., 2.), (10., 6.), (3., 10.), (3., 2.)]],
        Action::Settings => &[
            &[(1., 3.), (4., 3.)], &[(6., 3.), (11., 3.)], &[(4., 1.), (4., 5.)],
            &[(1., 9.), (7., 9.)], &[(9., 9.), (11., 9.)], &[(7., 7.), (7., 11.)],
        ],
        Action::Data => &[&[(1., 10.), (1., 2.), (5., 2.), (6., 4.), (11., 4.), (11., 10.), (1., 10.)]],
        Action::Quit => &[
            &[(6., 2.), (2., 2.), (2., 10.), (6., 10.)],
            &[(5., 6.), (11., 6.)], &[(8., 3.), (11., 6.), (8., 9.)],
        ],
    };
    canvas(|_, _, _| (), move |bounds, (), window, _| {
        let mut path = PathBuilder::stroke(px(1.));
        for points in strokes {
            for (index, &(x, y)) in points.iter().enumerate() {
                let point = bounds.origin + point(px(x), px(y));
                if index == 0 { path.move_to(point); } else { path.line_to(point); }
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }).size(px(12.)).flex_none()
}

struct TrayWindow(WindowHandle<base::Root>);
impl Global for TrayWindow {}

/// 按光标所在屏幕计算菜单落点，靠边时向内翻转。
fn menu_frame(cursor: (i32, i32), monitor: &floating::Monitor) -> WindowFrame {
    let (left, top, width, height) = monitor.work;
    let w = (WIDTH * monitor.scale).round() as i32;
    let h = (HEIGHT * monitor.scale).round() as i32;
    let place = |anchor: i32, edge: i32, extent: i32, size: i32| {
        let limit = edge + (extent - size).max(0);
        let start = if anchor + 5 <= limit { anchor + 5 } else { anchor - size - 5 };
        start.clamp(edge, limit)
    };
    WindowFrame { x: place(cursor.0, left, width, w), y: place(cursor.1, top, height, h),
        width: w, height: h, client_width: w, client_height: h }
}

/// 隐藏创建菜单并准备首帧，只有完成绘制后才显示和取焦点。
pub fn open(cursor: (i32, i32), cx: &mut App) {
    let Some(monitor) = floating::at_point(cursor) else { return; };
    if let Some(handle) = cx.try_global::<TrayWindow>().map(|entry| entry.0) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    let frame = menu_frame(cursor, &monitor);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(frame.x as f32 / monitor.scale), px(frame.y as f32 / monitor.scale)),
            size: size(px(WIDTH), px(HEIGHT)),
        })),
        titlebar: None,
        window_decorations: Some(WindowDecorations::Client),
        kind: WindowKind::PopUp,
        show: false,
        focus: false,
        is_resizable: false,
        is_movable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let Ok(handle) = cx.open_window(options, |window, cx| {
        let menu = cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            cx.observe_window_activation(window, |menu: &mut Menu, window, cx| {
                if window.is_window_active() {
                    menu.active = true;
                    menu.opened_at = Some(Instant::now());
                    cx.notify();
                } else if menu.active {
                    Menu::close(window);
                }
            }).detach();
            Menu { focus, active: false, selected: None, opened_at: None }
        });
        cx.new(|cx| base::Root::new(menu, window, cx).bg(transparent_black()))
    }) else { return; };
    cx.set_global(TrayWindow(handle));
    let _ = handle.update(cx, |_, window, _| {
        window.set_window_title("ClipLine Tray Menu");
        let _ = win_frame::configure_paper_frame(window);
        if let Ok(hwnd) = win_frame::hwnd_of(window) {
            clip_win::tray::set_menu_hwnd(hwnd.0 as isize);
            let _ = win_frame::apply_window_frame_raw(hwnd.0 as isize, frame);
        }
        let _ = win_frame::set_topmost(window);
        window.on_next_frame(move |_, cx| {
            cx.spawn(async move |cx| {
                let _ = handle.update(cx, |_, window, _| {
                    let _ = win_frame::show_window(window);
                    window.activate_window();
                });
            }).detach();
        });
        win_frame::request_paint(window);
    });
}

struct Menu {
    focus: FocusHandle,
    active: bool,
    selected: Option<usize>,
    opened_at: Option<Instant>,
}

impl Menu {
    /// 关闭菜单并归还键盘钩子的菜单优先级。
    fn close(window: &mut Window) {
        clip_win::tray::set_menu_hwnd(0);
        window.remove_window();
    }

    /// 先收菜单，再执行会切换焦点或改变监听状态的动作。
    fn run(action: Action, window: &mut Window, cx: &mut Context<Self>) {
        Self::close(window);
        match action {
            Action::Rope => { rope::send(RopeEvent::Toggle); }
            Action::Listen => {
                let mut settings = app_state::read(cx).settings.clone();
                settings.clipboard_listening = !settings.clipboard_listening;
                match clip_store::settings::save_settings(&settings) {
                    Ok(()) => crate::shell::install_settings(cx, settings),
                    Err(err) => ui_overlay::notify::notice(ui_overlay::notify::Class::Error, "app.notify.settings_error", err),
                }
            }
            Action::Settings => ui_settings::open(cx),
            Action::Data => {
                if let Err(err) = clip_win::shell_open::open_path(&clip_store::paths::data_dir()) {
                    eprintln!("打开数据目录失败：{err}");
                }
            }
            Action::Quit => crate::quit_windows(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{floating, menu_frame, open_ease};

    #[test]
    fn popup_flips_inside_scaled_secondary_work_area() {
        let monitor = floating::Monitor { raw: 0, id: String::new(), work: (-1920, 40, 1920, 1040), scale: 1.5 };
        let frame = menu_frame((-2, 1078), &monitor);
        assert_eq!((frame.width, frame.height), (300, 342));
        assert_eq!((frame.x + frame.width, frame.y + frame.height), (-7, 1073));
        let corner = menu_frame((-1920, 40), &monitor);
        assert_eq!((corner.x, corner.y), (-1915, 45));
    }

    #[test]
    fn opening_ease_finishes_without_overshoot() {
        assert_eq!(open_ease(-0.1), 0.);
        assert_eq!(open_ease(0.5), 0.875);
        assert_eq!(open_ease(1.2), 1.);
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &app_state::read(cx).settings;
        let lang = i18n::resolve(&settings.lang);
        let t = |key| i18n::t(lang, key);
        let p = theme::palette_with_accent(theme::ThemeId::from_key(&settings.theme), &settings.accent);
        let enabled = settings.clipboard_listening;
        let shown = win_frame::rope_intent_shown();
        let labels = [
            if shown { "tray.hide" } else { "tray.show" },
            if enabled { "tray.listening" } else { "tray.paused" },
            "tray.settings", "tray.data", "tray.quit",
        ];
        let progress = if settings.reduced_motion {
            1.
        } else {
            self.opened_at.map_or(0., |start| open_ease(start.elapsed().as_secs_f32() / OPEN_SECONDS))
        };
        if self.active && progress < 1. {
            window.request_animation_frame();
        }
        let radius = theme::rs(12.);
        let mut panel = div().track_focus(&self.focus).absolute().left(px(GUTTER))
            .top(px(GUTTER + 3. * (1. - progress))).w(px(PANEL_WIDTH)).h(px(PANEL_HEIGHT))
            .opacity(progress).rounded(radius).shadow_sm().flex().flex_col()
            .p(px(8.)).text_color(p.ink).line_height(px(16.))
            .child(paper_face(radius, p.panel, Some(p.rope)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => Self::close(window),
                    "down" => this.selected = Some(this.selected.map_or(0, |index| (index + 1) % ACTIONS.len())),
                    "up" => this.selected = Some(this.selected.map_or(ACTIONS.len() - 1, |index| (index + ACTIONS.len() - 1) % ACTIONS.len())),
                    "enter" => {
                        if let Some(index) = this.selected {
                            Self::run(ACTIONS[index], window, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }));
        for (index, (action, label)) in ACTIONS.into_iter().zip(labels).enumerate() {
            if index == 2 || index == 4 {
                panel = panel.child(div().flex_none().mx(px(4.)).my(px(4.)).h(px(1.))
                    .bg(theme::with_alpha(p.rope, 140)));
            }
            let selected = self.selected == Some(index);
            let quit = matches!(action, Action::Quit);
            let tone = if self.selected == Some(index) { ActionTone::Selected }
                else if quit { ActionTone::Warning } else { ActionTone::Paper };
            let icon_color = if quit { p.accent } else { p.ink_soft };
            let icon = action_icon(action, shown, enabled, icon_color);
            panel = panel.child(widgets::paper_action_with_icon(("tray-action", index), p, tone, true, icon)
                .w_full().h(px(32.)).px(px(8.)).gap(px(8.)).flex_none().justify_start()
                .rounded(theme::rs(5.)).border_0()
                .bg(if selected { theme::with_alpha(p.accent, 32) } else { rgba(0) })
                .text_color(if quit { p.accent } else { p.ink }).text_size(px(12.))
                .child(t(label)).on_click(cx.listener(move |_, _, window, cx| Self::run(action, window, cx))));
        }
        div().relative().size_full().child(panel.child(
            div().h(px(22.)).flex_none().flex().items_center().justify_center()
                .text_size(px(10.)).text_color(p.ink_soft)
                .child(concat!("ClipLine v", env!("CARGO_PKG_VERSION"))),
        ))
    }
}
