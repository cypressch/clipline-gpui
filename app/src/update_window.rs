//! 更新说明纸窗独立于通知横幅，下载和重启复用更新状态。

use crate::shell::update::{self, State};
use clip_win::{floating, update::{Available, RELEASES}, win_frame::{self, WindowFrame}};
use gpui_kit::base::{Root, Scrollbar, ScrollbarMode};
use gpui_kit::*;
use ui_kit::{app_state, corners::paper_face, i18n, theme, widgets::{self, ActionTone}};

struct Popup(Option<WindowHandle<Root>>);
impl Global for Popup {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Popup>().is_some_and(|popup| popup.0.is_some())
}

pub fn close_current(cx: &mut App) {
    if let Some(handle) = cx.try_global::<Popup>().and_then(|popup| popup.0) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        cx.set_global(Popup(None));
    }
}

fn docked_frame(monitor: &floating::Monitor) -> WindowFrame {
    let (x, y, work_width, work_height) = monitor.work;
    let margin = (16. * monitor.scale).round() as i32;
    let margin = margin.min(work_width.min(work_height) / 4);
    let width = ((580. * monitor.scale).round() as i32).min(work_width - 2 * margin);
    let height = ((460. * monitor.scale).round() as i32).min(work_height - 2 * margin);
    WindowFrame {
        x: x + work_width - margin - width,
        y: y + work_height - margin - height,
        width,
        height,
        client_width: width,
        client_height: height,
    }
}

#[cfg(test)]
mod tests {
    use super::{docked_frame, floating};

    #[test]
    fn update_paper_stays_inside_scaled_secondary_work_area() {
        let monitor = floating::Monitor {
            raw: 0, id: String::new(), work: (-1280, -30, 1280, 800), scale: 2.,
        };
        let frame = docked_frame(&monitor);
        assert_eq!((frame.width, frame.height), (1160, 736));
        assert_eq!((frame.x + frame.width, frame.y + frame.height), (-32, 738));
        assert_eq!(frame.y, 2);
    }
}

pub fn open(release: Available, cx: &mut App) -> bool {
    let cursor = win_frame::cursor_screen_pos().unwrap_or((0, 0));
    let Some(monitor) = floating::at_point(cursor) else { return false; };
    close_current(cx);
    let frame = docked_frame(&monitor);
    let logical = |value: i32| px(value as f32 / monitor.scale);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(logical(frame.x), logical(frame.y)),
            size: size(logical(frame.width), logical(frame.height)),
        })),
        titlebar: None,
        window_decorations: Some(WindowDecorations::Client),
        kind: WindowKind::PopUp,
        show: false,
        focus: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let Ok(handle) = cx.open_window(options, |window, cx| {
        let paper = cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            cx.observe_global::<update::Updates>(|_, cx| cx.notify()).detach();
            cx.observe_global::<app_state::AppState>(|_, cx| cx.notify()).detach();
            Paper { release, focus, scroll: ScrollHandle::new() }
        });
        cx.new(|cx| Root::new(paper, window, cx).bg(transparent_black()))
    }) else { return false; };
    cx.set_global(Popup(Some(handle)));
    let _ = handle.update(cx, |_, window, cx| {
        window.set_window_title("ClipLine Update");
        window.on_window_should_close(cx, |_, cx| {
            cx.set_global(Popup(None));
            true
        });
        let _ = win_frame::configure_paper_frame(window);
        if let Ok(hwnd) = win_frame::hwnd_of(window) {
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
    true
}

struct Paper {
    release: Available,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

fn close(window: &mut Window, cx: &mut App) {
    cx.set_global(Popup(None));
    window.remove_window();
}

impl Render for Paper {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &app_state::read(cx).settings;
        let lang = i18n::resolve(&settings.lang);
        let t = |key| i18n::t(lang, key);
        let p = theme::palette_with_accent(theme::ThemeId::from_key(&settings.theme), &settings.accent);
        let action = |id, tone, enabled| widgets::paper_action(id, p, tone, enabled).h(px(34.));
        let release = self.release.clone();
        let available = release.can_download();
        let state = &update::read(cx).state;
        let ready = matches!(state, State::Ready(..));
        let busy = matches!(state, State::Downloading(..) | State::Restarting);
        let label = match state {
            State::Ready(..) => "settings.about.restart_and_update",
            State::Downloading(..) => "settings.about.downloading",
            State::Restarting => "settings.about.restart_and_update",
            _ if available => "update.install_now",
            _ => "settings.about.open_downloads",
        };
        let status = match state {
            State::Downloading(_, bytes) => {
                let total = release.size().unwrap_or(1).max(1);
                Some(format!("{} · {:.0}%", t("settings.about.downloading"), (*bytes as f64 / total as f64 * 100.).min(100.)))
            }
            State::Error(_, details) => Some(details.clone()),
            _ => None,
        };
        let entry = |note: SharedString| div().w_full().min_w_0()
            .pb(px(8.)).mb(px(8.)).border_b_1()
            .border_color(theme::with_alpha(p.rope, 74))
            .text_size(px(13.)).line_height(px(22.)).child(note);
        let notes = div().id("update-notes-scroll").size_full().min_w_0()
            .overflow_y_scroll().track_scroll(&self.scroll)
            .pl(px(16.)).pr(px(22.)).py(px(12.))
            .children(release.notes.is_empty().then(|| entry(t("update.no_notes").into())))
            .children(release.notes.iter().map(|note| entry(note.clone().into())));
        let content = div().relative().flex_1().min_h_0().min_w_0()
            .bg(p.card).border_1().border_color(p.rope).rounded(theme::rs(6.))
            .overflow_hidden().child(notes)
            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always).styles(|styles| {
                styles.track(|s| s.width(px(10.)).bg(theme::with_alpha(p.rope, 32).into()))
                    .thumb(|s| s.width(px(6.)).inset(px(2.)).radius(theme::rs(3.)).min_length(px(22.)).bg(p.rope))
                    .thumb_hover(|s| s.bg(p.peg_bottom))
                    .thumb_active(|s| s.bg(p.accent))
            }));
        div().track_focus(&self.focus).size_full().relative().flex().flex_col()
            .p(px(21.)).gap(px(12.)).text_color(p.ink)
            .child(paper_face(theme::rs(12.), p.panel, Some(p.rope)))
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    close(window, cx);
                    cx.stop_propagation();
                }
            })
            .child(div().flex().items_start().justify_between()
                .child(div().flex().flex_col().gap(px(4.))
                    .child(div().text_size(px(21.)).font_weight(FontWeight::SEMIBOLD).child(t("settings.about.new_version")))
                    .child(div().flex().gap(px(10.)).text_size(px(12.)).text_color(p.ink_soft)
                        .child(div().font_family("Consolas").child(format!("v{}", release.version)))
                        .children((!release.date.is_empty()).then(|| release.date.clone()))))
                .child(div().id("update-close").size(px(26.)).rounded_full()
                    .flex().items_center().justify_center().bg(p.card).text_color(p.ink_soft)
                    .hover(move |s| s.bg(theme::with_alpha(p.accent, 64)).text_color(p.ink))
                    .active(move |s| s.bg(p.accent)).cursor_pointer()
                    .child("×").on_click(|_, window, cx| close(window, cx))))
            .child(div().relative().h(px(2.)).bg(p.rope)
                .children([20., 36.].map(|left| div().absolute().left(px(left)).top(px(-4.))
                    .w(px(7.)).h(px(11.)).rounded(theme::rs(2.)).bg(p.peg_bottom)
                    .child(div().h(px(4.)).bg(p.peg_top)))))
            .child(content)
            .children(status.map(|status| div().text_size(px(12.)).text_color(p.ink_soft).child(status)))
            .child(div().flex().justify_end().gap(px(8.))
                .child(action("update-later", ActionTone::Paper, true).child(t("update.remind_later"))
                    .on_click(|_, window, cx| close(window, cx)))
                .child(action("update-now", ActionTone::Primary, !busy).child(t(label))
                    .on_click(move |_, window, cx| {
                        if ready { update::restart(cx); }
                        else if !busy && available { update::download(cx, release.clone()); }
                        else if !busy {
                            close(window, cx);
                            cx.open_url(RELEASES);
                        }
                    })))
    }
}
