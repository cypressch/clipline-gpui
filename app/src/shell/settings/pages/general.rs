use gpui_kit::*;

use crate::shell::app_state;
use crate::shell::autostart;
use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::{rope_slider, row_desc, segmented, switch};
use crate::shell::theme::Palette;
use crate::storage;
use crate::storage::Settings;

impl SettingsView {
    /// general 页。
    pub(crate) fn page_general(
        &mut self,
        content: Div,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let language = segmented(
            "lang",
            vec![
                ("auto".into(), i18n::t(lang, "lang_auto").to_string()),
                ("zh".into(), i18n::t(lang, "lang_zh").to_string()),
                ("en".into(), "English".to_string()),
            ],
            settings.lang.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |settings| settings.lang = value);
                if let Err(err) = storage::save_settings(&updated) {
                    eprintln!("保存语言失败：{err}");
                }
            },
        );
        let display = segmented(
            "line-display",
            vec![
                ("cursor".into(), i18n::t(lang, "display_cursor").to_string()),
                ("top".into(), i18n::t(lang, "display_top").to_string()),
            ],
            settings.line_display.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |settings| settings.line_display = value);
                if let Err(err) = storage::save_settings(&updated) {
                    eprintln!("保存晾衣绳位置失败：{err}");
                }
            },
        );
        let (fps_title, fps_desc, screen) = match lang {
            Lang::Zh => ("动画帧率限制", "限制呼出、收回和其他动画的帧率；也可跟随当前屏幕。", "屏幕刷新率"),
            Lang::En => ("Animation frame rate limit", "Caps window and UI animations, or follows the current display.", "Display refresh rate"),
        };
        let fps = div()
            .flex().flex_wrap().gap(px(4.)).pt(px(4.)).relative()
            .child(div().absolute().left_0().right_0().top(px(4.)).h(px(2.)).bg(palette.rope))
            .children([(60, "60"), (90, "90"), (120, "120"), (0, screen)].map(|(value, label)| {
                let selected = value == settings.animation_fps;
                div()
                    .id(ElementId::Name(format!("animation-fps-{value}").into()))
                    .relative().mt(px(3.)).px(px(8.)).h(px(25.))
                    .flex().items_center().rounded(px(4.)).border_1()
                    .border_color(if selected { palette.accent } else { palette.rope })
                    .bg(if selected { crate::shell::theme::with_alpha(palette.accent, 32) } else { palette.card })
                    .text_color(palette.ink).text_size(px(12.))
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .cursor_pointer().hover(move |tag| tag.border_color(palette.accent))
                    .active(|tag| tag.opacity(0.8))
                    .child(div().absolute().top(px(-6.)).left(px(9.)).w(px(9.)).h(px(7.))
                        .rounded(px(2.)).bg(if selected { palette.accent } else { palette.peg_top }))
                    .child(label)
                    .on_click(move |_, _, cx| {
                        let updated = app_state::update(cx, |s| s.animation_fps = value);
                        if let Err(err) = storage::save_settings(&updated) {
                            eprintln!("保存动画帧率失败：{err}");
                        }
                    })
            }));
        let autostart_on = self.autostart_enabled;
        let opacity = rope_slider(
            "dock-opacity",
            settings.dock_opacity,
            60,
            100,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.dock_opacity = value);
                let _ = storage::save_settings(&updated);
            }),
        );
        let lang_desc = match lang {
            Lang::Zh => "界面文案跟随系统，也可以在这里手动切换中英文。",
            Lang::En => "Follows the system language, or pick one manually.",
        };
        let display_desc = match lang {
            Lang::Zh => "跟随鼠标：在哪块屏幕顶边呼出，就在哪块屏幕放下；选定屏未连接时用主屏。",
            Lang::En => "Follow the cursor, or pin to the primary display.",
        };
        let autostart_desc = match lang {
            Lang::Zh => "登录系统后自动在后台待命，不占任务栏。",
            Lang::En => "Start in the background after sign-in.",
        };
        content
            .child(row_desc(i18n::t(lang, "lang"), lang_desc, language))
            .child(row_desc(
                i18n::t(lang, "line_display"),
                display_desc,
                display,
            ))
            .child(row_desc(fps_title, fps_desc, fps))
            .child(row_desc(
                if matches!(lang, Lang::Zh) {
                    "胶囊透明度"
                } else {
                    "Capsule opacity"
                },
                if matches!(lang, Lang::Zh) {
                    "控制底部胶囊与右下角设置按钮的透明度；越低越透出背后的内容。"
                } else {
                    "Opacity of the bottom capsule and the settings button."
                },
                opacity,
            ))
            .child(row_desc(
                i18n::t(lang, "autostart"),
                autostart_desc,
                switch("autostart", autostart_on, palette, cx.listener(|this, _, _, cx| {
                        let target = !this.autostart_enabled;
                        match autostart::set(target) {
                            Ok(()) => {
                                this.autostart_enabled = autostart::enabled();
                                this.status = None;
                            }
                            Err(err) => {
                                let lang = i18n::resolve(&app_state::read(cx).settings.lang);
                                this.status =
                                    Some(format!("{}：{err}", i18n::t(lang, "autostart_failed")));
                            }
                        }
                        cx.notify();
                    })),
            ))
            .child(div().text_xs().child(i18n::t(lang, "tray_hint")))
            .child(match &self.status {
                Some(status) => div().text_sm().child(status.clone()),
                None => div(),
            })
    }
}
