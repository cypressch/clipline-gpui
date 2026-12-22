//! 托盘右键菜单：夹在短绳上的操作札，由 GPUI 界面线程展示。

use clip_win::{floating, rope::{self, RopeEvent}, win_frame::{self, WindowFrame}};
use gpui_kit::*;
use ui_kit::{app_state, i18n, theme, widgets::{self, ActionTone}};

const WIDTH: f32 = 252.;
const HEIGHT: f32 = 235.;

#[derive(Clone, Copy)]
enum Action { Rope, Listen, Settings, Data, Quit }

const ACTIONS: [Action; 5] = [Action::Rope, Action::Listen, Action::Settings, Action::Data, Action::Quit];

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
            cx.observe_window_activation(window, |menu: &mut Menu, window, _| {
                if window.is_window_active() {
                    menu.active = true;
                } else if menu.active {
                    Menu::close(window);
                }
            }).detach();
            Menu { focus, active: false, selected: None }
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
            Action::Quit => cx.quit(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{floating, menu_frame};

    #[test]
    fn popup_flips_inside_scaled_secondary_work_area() {
        let monitor = floating::Monitor { raw: 0, id: String::new(), work: (-1920, 40, 1920, 1040), scale: 1.5 };
        let frame = menu_frame((-2, 1078), &monitor);
        assert_eq!((frame.x + frame.width, frame.y + frame.height), (-7, 1073));
        let corner = menu_frame((-1920, 40), &monitor);
        assert_eq!((corner.x, corner.y), (-1915, 45));
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &app_state::read(cx).settings;
        let lang = i18n::resolve(&settings.lang);
        let t = |key| i18n::t(lang, key);
        let p = theme::palette_with_accent(theme::ThemeId::from_key(&settings.theme), &settings.accent);
        let enabled = settings.clipboard_listening;
        let labels = [
            if win_frame::rope_intent_shown() { "tray.hide" } else { "tray.show" },
            if enabled { "tray.stop" } else { "tray.start" },
            "tray.settings", "tray.data", "tray.quit",
        ];
        let mut panel = div().track_focus(&self.focus).size_full().flex().flex_col()
            .p(px(10.)).gap(px(4.)).rounded(theme::rs(10.)).border_1().border_color(p.rope)
            .bg(p.panel).text_color(p.ink)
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
            }))
            .child(div().flex().items_center().justify_between().h(px(27.)).px(px(3.))
                .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("ClipLine"))
                .child(div().flex().items_center().gap(px(5.)).text_size(px(11.)).text_color(p.ink_soft)
                    .child(div().size(px(6.)).rounded_full().bg(if enabled { p.accent } else { p.ink_soft }))
                    .child(t(if enabled { "tray.listening" } else { "tray.paused" }))))
            .child(div().h(px(2.)).bg(p.rope));
        for (index, (action, label)) in ACTIONS.into_iter().zip(labels).enumerate() {
            let tone = if self.selected == Some(index) { ActionTone::Selected }
                else if matches!(action, Action::Quit) { ActionTone::Warning } else { ActionTone::Paper };
            panel = panel.child(widgets::paper_action(("tray-action", index), p, tone, true)
                .w_full().h(px(30.)).justify_start().text_size(px(12.))
                .child(t(label)).on_click(cx.listener(move |_, _, window, cx| Self::run(action, window, cx))));
        }
        panel
    }
}
