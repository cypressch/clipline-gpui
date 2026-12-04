//! 设置窗的外壳：标题栏（红绿灯）、侧栏、内容区、底栏与打开动效。
//!
//! 页面正文在 pages/ 下；这里只负责「窗口」和页面切换。

use gpui_kit::*;

use crate::shell::app_state;
use crate::shell::i18n::{self, Lang};
use crate::shell::theme;
use crate::storage;

use super::widgets::set_current_palette;
use super::{Page, SettingsView, TrafficDot};

impl Render for SettingsView {
    /// 渲染设置窗口：左侧页面栏 + 右侧对应页面。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 打开动效：从右下角方向轻微上浮 + 淡入（16ms 一帧，0.28s 完成）。
        if !self.anim_started {
            self.anim_started = true;
            let started = std::time::Instant::now();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(16))
                        .await;
                    let keep = this.update(cx, |view, cx| {
                        let t = (started.elapsed().as_secs_f32() / 0.28).min(1.0);
                        view.enter = 1.0 - (1.0 - t).powi(3);
                        cx.notify();
                        t < 1.0
                    });
                    if !matches!(keep, Ok(true)) {
                        break;
                    }
                }
            })
            .detach();
        }
        let enter = self.enter;
        let maximized = self.restore_frame.is_some();
        let corner = px(if maximized { 0. } else { 14. });
        let current_page = self.page;
        let settings = app_state::read(cx).settings.clone();
        let lang = i18n::resolve(&settings.lang);
        let theme_now = app_state::read(cx).theme;
        let palette = theme::palette_with_accent(theme_now, &settings.accent);
        set_current_palette(palette);

        // 左侧导航：Mac 风格，选中项暖粉底；未实现的两项标「待定」且不可点。
        let pending = match lang {
            Lang::Zh => "待定",
            Lang::En => "Soon",
        };
        let mut sidebar = div()
            .w(px(200.))
            .h_full()
            .flex()
            .flex_col()
            .pt(px(24.))
            .px_2()
            .bg(palette.card)
            .rounded_bl(corner)
            .border_r_1();
        for page in Page::all() {
            let active = page == current_page;
            sidebar = sidebar.child(
                div()
                    .id(ElementId::Name(format!("page-{}", page.title(lang)).into()))
                    .h(px(36.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_tl(px(8.))
                    .rounded_tr(px(8.))
                    .rounded_bl(px(8.))
                    .rounded_br(px(8.))
                    .text_size(px(13.))
                    .bg(if active {
                        theme::with_alpha(palette.accent, 30)
                    } else {
                        rgba(0xFFFFFF00)
                    })
                    .text_color(if active { palette.accent } else { palette.ink })
                    .cursor_pointer()
                    .hover(move |s| if active { s } else { s.bg(theme::with_alpha(palette.ink, 20)) })
                    .child(
                        // 图标用「固定 16×16 外框 + 绝对定位居中」：
                        // 四个字形（⚙/⌘/▤/◐）来自不同字体，主尺寸会被 min-content 撑宽，
                        // 一撑就把后面的文字挤歪；放成绝对定位的子元素后外框恒为 16×16。
                        div()
                            .w(px(16.))
                            .h(px(16.))
                            .flex_shrink_0()
                            .relative()
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family("Segoe UI Symbol")
                                    .text_size(px(12.))
                                    .text_color(if active {
                                        palette.accent
                                    } else {
                                        palette.ink_soft
                                    })
                                    .child(match page {
                                        Page::General => "⚙",
                                        Page::Invoke => "⌘",
                                        Page::Clipboard => "▤",
                                        Page::Notify => "♪",
                                        Page::Look => "◐",
                                        Page::Data => "⛁",
                                    }),
                            ),
                    )
                    .child(page.title(lang))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page = page;
                        cx.notify();
                    })),
            );
        }
        for label in match lang {
            Lang::Zh => ["便签", "关于"],
            Lang::En => ["Notes", "About"],
        } {
            sidebar = sidebar.child(
                div()
                    .h(px(36.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.))
                    .text_color(palette.ink_soft)
                    .child(label)
                    .child(div().flex_1())
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .bg(theme::with_alpha(palette.ink_soft, 18))
                            .rounded_tl(px(999.))
                            .rounded_tr(px(999.))
                            .rounded_bl(px(999.))
                            .rounded_br(px(999.))
                            .text_size(px(11.))
                            .text_color(palette.ink_soft)
                            .child(pending),
                    ),
            );
        }
        sidebar = sidebar.child(div().flex_1()).child(
            div()
                .px_2()
                .pb_4()
                .text_size(px(10.5))
                .text_color(palette.ink_soft)
                .child("晾衣绳主题 · v1.12"),
        );

        // 右侧内容。
        let mut content = div().w_full().min_w(px(0.)).flex().flex_col().gap_3();
        content = match current_page {
            Page::Look => self.page_look(content, &settings, lang, palette, theme_now, cx),
            Page::Clipboard => self.page_clipboard(content, &settings, lang),
            Page::Notify => self.page_notify(content, &settings, lang, palette, cx),
            Page::Data => self.page_data(content, &settings, lang, palette, cx),
            Page::Invoke => self.page_invoke(content, &settings, lang, palette, cx),
            Page::General => self.page_general(content, &settings, lang, palette, cx),
        };

        // 重压进度：跑着的时候每 250ms 刷一帧，跑完自己退。
        if !self.repack_watching && crate::storage::repack::progress().running {
            self.repack_watching = true;
            cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                let keep = this.update(cx, |view, cx| {
                    let running = crate::storage::repack::progress().running;
                    if !running {
                        view.repack_watching = false;
                    }
                    cx.notify();
                    running
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            })
            .detach();
        }
        let page_title = current_page.title(lang);
        let subtitle = match lang {
            Lang::Zh => "修改即时预览；保存保留，取消还原本次修改。",
            Lang::En => "Changes apply immediately. Save keeps them; Cancel reverts them.",
        };
        let titlebar = div()
            .h(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .border_b_1()
            // 最大化时保持贴合工作区，不允许把窗口拖离边界。
            .on_mouse_down(MouseButton::Left, move |_, window, _| {
                if !maximized {
                    let _ = crate::platform::win_frame::begin_window_drag(window);
                }
            })
            .child(
                div()
                    .absolute()
                    .left(px(16.))
                    .top(px(16.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(ElementId::Name("traffic-close".into()))
                            .w(px(12.))
                            .h(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0xFF5F57))
                            .rounded_tl(px(999.))
                            .rounded_tr(px(999.))
                            .rounded_bl(px(999.))
                            .rounded_br(px(999.))
                            .group("traffic-close")
                            .child(dot_glyph(TrafficDot::Close, 0x4C0000, self.hovered_dot))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xFF4A41)))
                            .active(|s| s.opacity(0.7))
                            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                                this.set_dot_hover(TrafficDot::Close, *hovered, cx);
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, window, _| {
                                crate::platform::win_frame::restore_main_window(window);
                                window.remove_window();
                            }),
                    )
                    .child(
                        // 黄灯：最小化到任务栏。
                        div()
                            .id(ElementId::Name("traffic-min".into()))
                            .w(px(12.))
                            .h(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0xFEBC2E))
                            .rounded_tl(px(999.))
                            .rounded_tr(px(999.))
                            .rounded_bl(px(999.))
                            .rounded_br(px(999.))
                            .group("traffic-min")
                            .child(dot_glyph(TrafficDot::Min, 0x985712, self.hovered_dot))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xF0A81E)))
                            .active(|s| s.opacity(0.7))
                            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                                this.set_dot_hover(TrafficDot::Min, *hovered, cx);
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, window, _| window.minimize_window()),
                    )
                    .child(
                        // 绿灯：最大化 / 还原。
                        div()
                            .id(ElementId::Name("traffic-zoom".into()))
                            .w(px(12.))
                            .h(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0x28C840))
                            .rounded_tl(px(999.))
                            .rounded_tr(px(999.))
                            .rounded_bl(px(999.))
                            .rounded_br(px(999.))
                            .group("traffic-zoom")
                            .child(dot_glyph(TrafficDot::Zoom, 0x0B650D, self.hovered_dot))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x1FAF35)))
                            .active(|s| s.opacity(0.7))
                            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                                this.set_dot_hover(TrafficDot::Zoom, *hovered, cx);
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_zoom(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(18.))
                            .h(px(18.))
                            .bg(palette.accent)
                            .rounded_tl(px(5.))
                            .rounded_tr(px(5.))
                            .rounded_bl(px(5.))
                            .rounded_br(px(5.))
                            .relative()
                            .child(
                                div()
                                    .absolute()
                                    .left(px(4.))
                                    .top(px(5.5))
                                    .w(px(10.))
                                    .h(px(9.))
                                    .bg(rgb(0xFFF9F2))
                                    .rounded_tl(px(2.))
                                    .rounded_tr(px(2.))
                                    .rounded_bl(px(2.))
                                    .rounded_br(px(2.)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(7.5))
                                    .top(px(2.5))
                                    .w(px(3.))
                                    .h(px(6.))
                                    .bg(rgb(0xF2CDBB))
                                    .rounded_tl(px(1.))
                                    .rounded_tr(px(1.))
                                    .rounded_bl(px(1.))
                                    .rounded_br(px(1.)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(palette.ink_soft)
                            .child("ClipLine 设置"),
                    ),
            );
        let header = div()
            .px(px(32.))
            .pt(px(26.))
            .child(div().text_size(px(22.)).child(page_title))
            .child(
                div()
                    .pt(px(6.))
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child(subtitle),
            );
        let save_label = match lang {
            Lang::Zh => "保存",
            Lang::En => "Save",
        };
        let cancel_label = match lang {
            Lang::Zh => "取消",
            Lang::En => "Cancel",
        };
        let cancel_btn = div()
            .id(ElementId::Name("cancel-settings".into()))
            .h(px(34.))
            .px(px(20.))
            .flex()
            .items_center()
            .bg(theme::with_alpha(palette.ink_soft, 22))
            .rounded_tl(px(8.))
            .rounded_tr(px(8.))
            .rounded_bl(px(8.))
            .rounded_br(px(8.))
            .text_size(px(13.))
            .text_color(palette.ink)
            .cursor_pointer()
            .hover(|s| s.bg(theme::with_alpha(palette.ink_soft, 30)))
            .child(cancel_label)
            .on_click(cx.listener(|this, _, window, cx| {
                if let Err(err) = this.revert(cx) {
                    this.footer_error = Some(match i18n::resolve(&app_state::read(cx).settings.lang) {
                        Lang::Zh => format!("无法还原设置：{err}"),
                        Lang::En => format!("Could not revert settings: {err}"),
                    });
                    cx.notify();
                    return;
                }
                crate::platform::win_frame::restore_main_window(window);
                window.remove_window();
            }));
        let save_btn = div()
            .id(ElementId::Name("save-settings".into()))
            .h(px(34.))
            .px(px(20.))
            .flex()
            .items_center()
            .bg(palette.accent)
            .rounded_tl(px(8.))
            .rounded_tr(px(8.))
            .rounded_bl(px(8.))
            .rounded_br(px(8.))
            .text_size(px(13.))
            .text_color(rgb(0xFFFFFF))
            .cursor_pointer()
            .hover(|s| s.bg(palette.accent))
            .child(save_label)
            .on_click(cx.listener(|this, _, window, cx| {
                let settings = &app_state::read(cx).settings;
                if let Err(err) = storage::save_settings(settings) {
                    this.footer_error = Some(format!("{}：{err}", i18n::t(i18n::resolve(&settings.lang), "save_failed")));
                    cx.notify();
                    return;
                }
                crate::platform::win_frame::restore_main_window(window);
                window.remove_window();
            }));
        let footer = div()
            .h(px(64.))
            .px(px(24.))
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .border_t_1()
            .children(self.footer_error.as_ref().map(|error| {
                div().flex_1().min_w(px(0.)).text_sm().text_color(palette.ink).child(error.clone())
            }))
            .child(cancel_btn)
            .child(save_btn);
        let content_area = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .mx(px(32.))
                    .mt(px(18.))
                    .h(px(1.))
                    .bg(theme::with_alpha(palette.ink_soft, 40)),
            )
            .child(
                div()
                    .id(ElementId::Name("settings-content".into()))
                    .flex_1()
                    .px(px(32.))
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(footer);
        // 字体选择浮层：画在面板最上层，避免被后面的滑杆/滚动区遮住。
        let font_overlay = self.font_overlay(lang, palette, cx);
        let mut panel = div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.panel)
            // GPUI 的 overflow 只裁矩形，贴外缘的背景层要各自圆角。
            .rounded_tl(corner)
            .rounded_tr(corner)
            .rounded_bl(corner)
            .rounded_br(corner)
            .overflow_hidden()
            .opacity(enter)
            .child(titlebar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(sidebar)
                    .child(content_area),
            );
        if let Some(overlay) = font_overlay {
            panel = panel.child(overlay);
        }
        // 面板铺满窗口，避免窗口边缘出现多余留白。
        // 边缘八条热区最后画：拖拽改大小要在最上层，且不挡面板内部交互。
        let mut root = div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .child(panel);
        // 字体跟「外观」里的字体设置保持一致（跟晾衣绳用同一个口径）。
        if let Some(family) = theme::ui_font_family(&settings) {
            root = root.font_family(family);
        }
        if !maximized {
            for grip in super::resize::grips(cx, window.viewport_size()) {
                root = root.child(grip);
            }
        }
        root
    }
}

/// 交通灯圆点里的图形：鼠标移进这颗点才显出来。
///
/// 用视图状态（`hovered_dot`）而不是 `group_hover`：后者在本项目的透明弹窗里实测不触发，
/// 图形一直是透明的，看起来就是「没有图标」。
fn dot_glyph(dot: TrafficDot, ink: u32, hovered: Option<TrafficDot>) -> Div {
    // 用路径而非字形，悬停时不受可选字体的字宽和基线影响。
    div().size(px(8.)).children((hovered == Some(dot)).then(|| {
        canvas(|_, _, _| (), move |bounds, (), window, _| {
            let mut path = PathBuilder::stroke(px(1.));
            let p = |x, y| bounds.origin + point(px(x), px(y));
            match dot {
                TrafficDot::Close => {
                    path.move_to(p(2., 2.));
                    path.line_to(p(6., 6.));
                    path.move_to(p(6., 2.));
                    path.line_to(p(2., 6.));
                }
                TrafficDot::Min => {
                    path.move_to(p(1.5, 5.5));
                    path.line_to(p(6.5, 5.5));
                }
                TrafficDot::Zoom => {
                    path.move_to(p(1.5, 1.5));
                    path.line_to(p(6.5, 1.5));
                    path.line_to(p(6.5, 6.5));
                    path.line_to(p(1.5, 6.5));
                    path.close();
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(ink));
            }
        }).size_full()
    }))
}
