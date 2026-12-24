use ui_kit::theme::rs;
use gpui_kit::*;

use ui_kit::app_state;
use clip_win::autostart;
use ui_kit::i18n::{self, Lang};
use crate::settings::SettingsView;
use ui_kit::widgets::{rope_slider, row_desc, segmented, switch};
use ui_kit::theme::Palette;
use clip_store::settings::{PreviewPosition, Settings};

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
                ("auto".into(), i18n::t(lang, "settings.general.lang_auto").to_string()),
                ("zh".into(), i18n::t(lang, "settings.general.lang_zh").to_string()),
                ("en".into(), "English".to_string()),
            ],
            settings.lang.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |settings| settings.lang = value);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存语言失败：{err}");
                }
            },
        );
        let display = segmented(
            "line-display",
            vec![
                ("cursor".into(), i18n::t(lang, "settings.invoke.display_cursor").to_string()),
                ("top".into(), i18n::t(lang, if settings.line_layout == clip_core::vertical::Layout::Vertical { "settings.general.main_display" } else { "settings.invoke.display_top" }).to_string()),
            ],
            settings.line_display.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |settings| settings.line_display = value);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存晾衣绳位置失败：{err}");
                }
            },
        );
        use clip_core::vertical::Layout;
        let layout = segmented(
            "line-layout",
            [(Layout::Horizontal, "settings.general.layout_horizontal"), (Layout::Vertical, "settings.general.layout_vertical")]
                .map(|(value, key)| (value, i18n::t(lang, key).to_owned())),
            settings.line_layout,
            |value, _, cx| {
                let updated = app_state::update(cx, |settings| settings.line_layout = value);
                if let Err(error) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存晾衣绳方向失败：{error}");
                }
            },
        );
        let preview_position = segmented(
            "preview-position",
            [(PreviewPosition::Center, "preview.center"), (PreviewPosition::Cursor, "preview.cursor")]
                .map(|(value, key)| (value, i18n::t(lang, key).to_owned())),
            settings.preview_position,
            |value, _, cx| {
                let updated = app_state::update(cx, |settings| settings.preview_position = value);
                if let Err(error) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存预览位置失败：{error}");
                }
            },
        );
        let (fps_title, fps_desc, screen) = (ui_kit::i18n::t(lang, "settings.general.animation_frame_rate_limit"), ui_kit::i18n::t(lang, "settings.general.caps_window_and_ui_animations_or"), ui_kit::i18n::t(lang, "settings.general.display_refresh_rate"));
        let fps = segmented(
            "animation-fps",
            [(60, "60"), (90, "90"), (120, "120"), (0, screen)]
                .map(|(value, label)| (value, label.to_owned())),
            settings.animation_fps,
            |value, _, cx| {
                let updated = app_state::update(cx, |s| s.animation_fps = value);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存动画帧率失败：{err}");
                }
            },
        );
        let autostart_on = self.autostart_enabled;
        let memory_saver = segmented(
            "memory-saver-delay",
            [
                (0u8, "settings.general.memory_saver_now"),
                (1, "settings.general.memory_saver_1m"),
                (5, "settings.general.memory_saver_5m"),
                (10, "settings.general.memory_saver_10m"),
                (30, "settings.general.memory_saver_30m"),
            ]
            .map(|(value, key)| (value, i18n::t(lang, key).to_owned())),
            settings.memory_saver_delay,
            |value, _, cx| {
                let updated = app_state::update(cx, |s| s.memory_saver_delay = value);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存最小化内存延迟失败：{err}");
                }
            },
        );
        let memory_badge = switch(
            "memory-badge",
            settings.show_memory_badge,
            palette,
            |_, _, cx| {
                let updated = app_state::update(cx, |s| s.show_memory_badge = !s.show_memory_badge);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存内存纸签开关失败：{err}");
                }
            },
        );
        let memory_refresh = segmented(
            "memory-badge-refresh",
            [
                (1u8, "settings.general.memory_badge_1s"),
                (3, "settings.general.memory_badge_3s"),
                (5, "settings.general.memory_badge_5s"),
                (10, "settings.general.memory_badge_10s"),
            ]
            .map(|(value, key)| (value, i18n::t(lang, key).to_owned())),
            settings.memory_badge_refresh_seconds() as u8,
            |value, _, cx| {
                let updated = app_state::update(cx, |s| s.memory_badge_refresh = value);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存内存纸签刷新间隔失败：{err}");
                }
            },
        );
        let opacity = rope_slider(
            "dock-opacity",
            settings.dock_opacity,
            60,
            100,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.dock_opacity = value);
                let _ = clip_store::settings::save_settings(&updated);
            }),
        );
        use clip_core::scale;
        let set_scale = |value: u8, _: &mut Window, cx: &mut App| {
            let value = value.clamp(scale::MIN, scale::MAX);
            if app_state::read(cx).settings.card_scale != value {
                let updated = app_state::update(cx, |s| s.card_scale = value);
                let _ = clip_store::settings::save_settings(&updated);
            }
        };
        let percent = settings.card_scale;
        let (paper_w, paper_h) = scale::dimensions(percent);
        let zoom = div().flex().flex_col().items_center().gap_2()
            .child(rope_slider("card-scale", percent, scale::MIN, scale::MAX, palette, std::rc::Rc::new(set_scale)))
            .child(div().flex().gap_2().children([
                ("−", percent.saturating_sub(1)),
                ("+", percent.saturating_add(1)),
                (ui_kit::i18n::t(lang, "settings.general.reset"), scale::default_percent()),
            ].map(|(label, value)| {
                div().id(ElementId::Name(format!("card-scale-{label}").into()))
                    .px(px(8.)).h(px(24.)).flex().items_center().rounded(rs(8.))
                    .border_1().border_color(palette.rope).cursor_pointer()
                    .hover(move |d| d.border_color(palette.accent)).active(|d| d.opacity(0.8))
                    .child(label).on_click(move |_, window, cx| set_scale(value, window, cx))
            })))
            .child(div().relative().mt(px(12.)).w(px(paper_w)).max_w_full().h(px(paper_h))
                .rounded(rs(10. * percent as f32 / 100.)).bg(palette.card)
                .border_1().border_color(palette.rope).p(px(14.))
                .child(div().absolute().top(px(-12.)).left(relative(0.5)).ml(px(-8.5))
                    .child(ui_card::clip::peg_element(palette, ui_card::clip::ClipStyle::from_key(&settings.clip_style))))
                .child(div().mt(px(16.)).text_color(palette.ink)
                    .text_size(px((13. * percent as f32 * settings.font_scale as f32 / 10000.).clamp(10.5, 20.)))
                    .child(ui_kit::i18n::t(lang, "settings.general.card_size_preview"))));
        let lang_desc = ui_kit::i18n::t(lang, "settings.general.follows_the_system_language_or_pick");
        let display_desc = i18n::t(lang, if settings.line_layout == Layout::Vertical {
            "settings.general.vertical_display_desc"
        } else { "settings.general.follow_the_cursor_or_pin_to" });
        let autostart_desc = ui_kit::i18n::t(lang, "settings.general.start_in_the_background_after_sign");
        content
            .child(row_desc(i18n::t(lang, "settings.general.lang"), lang_desc, language))
            .child(row_desc(
                i18n::t(lang, "settings.invoke.line_display"),
                display_desc,
                display,
            ))
            .child(row_desc(i18n::t(lang, "settings.general.line_layout"), i18n::t(lang, "settings.general.line_layout_desc"), layout))
            .child(row_desc(i18n::t(lang, "preview.position"), i18n::t(lang, "preview.position_desc"), preview_position))
            .child(row_desc(fps_title, fps_desc, fps))
            .child(row_desc(
                ui_kit::i18n::t(lang, "settings.general.card_size"),
                ui_kit::i18n::t(lang, "settings.general.fit_more_cards_or_enlarge_the"),
                zoom,
            ))
            .child(row_desc(
                ui_kit::i18n::t(lang, "settings.general.capsule_opacity"),
                ui_kit::i18n::t(lang, "settings.general.opacity_of_the_bottom_capsule_and"),
                opacity,
            ))
            .child(row_desc(
                i18n::t(lang, "settings.general.memory_saver"),
                i18n::t(lang, "settings.general.memory_saver_desc"),
                memory_saver,
            ))
            .child(row_desc(
                i18n::t(lang, "settings.general.memory_badge"),
                i18n::t(lang, "settings.general.memory_badge_desc"),
                memory_badge,
            ))
            .child(row_desc(
                i18n::t(lang, "settings.general.memory_badge_refresh"),
                i18n::t(lang, "settings.general.memory_badge_refresh_desc"),
                memory_refresh,
            ))
            .child(row_desc(
                i18n::t(lang, "settings.general.autostart"),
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
                                    Some(format!("{}：{err}", i18n::t(lang, "app.autostart_failed")));
                            }
                        }
                        cx.notify();
                    })),
            ))
            .child(div().text_xs().child(i18n::t(lang, "settings.general.tray_hint")))
            .child(match &self.status {
                Some(status) => div().text_sm().child(status.clone()),
                None => div(),
            })
    }
}
