use ui_kit::theme::rs;
use gpui_kit::*;

use ui_card::clip::{mix, peg_element, ClipStyle};
use ui_kit::app_state;
use ui_kit::i18n::{self, Lang};
use crate::settings::SettingsView;
use ui_kit::widgets::{ActionTone, paper_action, rope_slider, row, row_desc, row_desc_with_hint, segmented, switch_track};
use ui_kit::theme::{self, Palette, ThemeId};
use clip_store::settings::Settings;

impl SettingsView {
    /// look 页。
    pub(crate) fn page_look(
        &mut self,
        content: Div,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        theme_now: ThemeId,
        cx: &mut Context<Self>,
    ) -> Div {
        // 下面要往后追加「分类与备注」一段，所以先拿到可变绑定。
        let mut content = content;
        // 六套主题：设计稿的晾衣绳缩略图卡，点卡即时切换。
        let mut grid = div().flex().flex_wrap().gap_3();
        for theme in [
            ThemeId::Pink,
            ThemeId::Soft,
            ThemeId::Silver,
            ThemeId::Linen,
            ThemeId::Porcelain,
            ThemeId::Graphite,
        ] {
            let name = match theme {
                    ThemeId::Pink => ui_kit::i18n::t(lang, "settings.look.pink"),
                    ThemeId::Soft => ui_kit::i18n::t(lang, "settings.look.soft"),
                    ThemeId::Silver => ui_kit::i18n::t(lang, "settings.look.silver"),
                    ThemeId::Linen => ui_kit::i18n::t(lang, "settings.look.linen"),
                    ThemeId::Porcelain => ui_kit::i18n::t(lang, "settings.look.porcelain"),
                    ThemeId::Graphite => ui_kit::i18n::t(lang, "settings.look.graphite"),
                };
            let palette = theme.palette();
            let selected = theme == theme_now;
            let mini = div()
                .h(px(64.))
                .relative()
                .bg(palette.panel)
                .child(
                    div()
                        .absolute()
                        .top(px(30.))
                        .left(px(0.))
                        .right(px(0.))
                        .h(px(1.5))
                        .bg(palette.rope),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(24.))
                        .left(px(16.))
                        .w(px(46.))
                        .h(px(34.))
                        .bg(palette.card)
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .rounded_bl(rs(3.))
                        .rounded_br(rs(3.))
                        .shadow_sm(),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(24.))
                        .left(px(86.))
                        .w(px(46.))
                        .h(px(34.))
                        .bg(palette.card)
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .rounded_bl(rs(3.))
                        .rounded_br(rs(3.))
                        .shadow_sm(),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(16.))
                        .left(px(36.))
                        .w(px(5.))
                        .h(px(12.))
                        .bg(palette.peg_bottom)
                        .rounded_tl(rs(2.))
                        .rounded_tr(rs(2.))
                        .rounded_bl(rs(2.))
                        .rounded_br(rs(2.)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(16.))
                        .left(px(106.))
                        .w(px(5.))
                        .h(px(12.))
                        .bg(palette.peg_bottom)
                        .rounded_tl(rs(2.))
                        .rounded_tr(rs(2.))
                        .rounded_bl(rs(2.))
                        .rounded_br(rs(2.)),
                );
            grid = grid.child(
                div()
                    .id(ElementId::Name(format!("theme-{}", theme.key()).into()))
                    .w(px(148.))
                    .flex()
                    .flex_col()
                    .bg(palette.card)
                    .border_1()
                    .border_color(if selected {
                        palette.accent
                    } else {
                        theme::with_alpha(palette.ink_soft, 40)
                    })
                    .rounded_tl(rs(10.))
                    .rounded_tr(rs(10.))
                    .rounded_bl(rs(10.))
                    .rounded_br(rs(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|s| s.shadow_md())
                    .child(mini)
                    .child(
                        div()
                            .h(px(34.))
                            .flex()
                            .justify_center()
                            .items_center()
                            .bg(if selected {
                                palette.accent
                            } else {
                                palette.card
                            })
                            .text_size(px(12.))
                            .text_color(if selected { rgb(0xFFFFFF) } else { palette.ink })
                            .child(name),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let updated = app_state::set_theme(cx, theme);
                        if let Err(err) = clip_store::settings::save_settings(&updated) {
                            eprintln!("保存主题失败：{err}");
                        }
                    })),
            );
        }
        // ── 夹子：五款卡片夹（17×34 同尺寸，只换造型）──
        // 卡宽 134、间距 10（134×5 + 10×4 = 710 ≤ 内容列 720），高 88 = 预览 58 + 标签 30。
        let (clip_title, clip_note) = (ui_kit::i18n::t(lang, "settings.look.clips"), ui_kit::i18n::t(lang, "settings.look.every_card_is_held_by_it"));
        let clip_names = [ui_kit::i18n::t(lang, "settings.look.wood_default"), ui_kit::i18n::t(lang, "settings.look.binder"), ui_kit::i18n::t(lang, "settings.look.spring"), ui_kit::i18n::t(lang, "settings.look.leather"), ui_kit::i18n::t(lang, "settings.look.paperclip")];
        let mut clip_grid = div().mt(px(12.)).flex().gap(px(10.));
        for (index, style) in ClipStyle::ALL.into_iter().enumerate() {
            let selected = settings.clip_style == style.key();
            // 预览区：绳 1.5 高在 y22，纸头从 y18 起，夹子 y3（1:1，所见即所得）。
            // 底比纸面略深一档（与稿的 #F6F2EE / #FFFDFB 同关系），否则纸头在纯白底上看不见。
            let mini = div()
                .h(px(58.))
                .relative()
                .overflow_hidden()
                .bg(mix(palette.card, palette.ink_soft, 0.10))
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(22.))
                        .h(px(1.5))
                        .bg(palette.rope),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(39.))
                        .top(px(18.))
                        .w(px(70.))
                        .bottom(px(0.))
                        .bg(palette.card)
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .shadow_sm(),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(58.5))
                        .top(px(3.))
                        .child(peg_element(palette, style)),
                );
            let key = style.key().to_string();
            clip_grid = clip_grid.child(
                div()
                    .id(ElementId::Name(format!("clip-{key}").into()))
                    .w(px(134.))
                    .flex()
                    .flex_col()
                    .bg(palette.card)
                    .border_1()
                    .border_color(if selected {
                        palette.accent
                    } else {
                        theme::with_alpha(palette.ink_soft, 40)
                    })
                    .rounded_tl(rs(10.))
                    .rounded_tr(rs(10.))
                    .rounded_bl(rs(10.))
                    .rounded_br(rs(10.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|s| s.shadow_md())
                    .child(mini)
                    .child(
                        div()
                            .h(px(30.))
                            .flex()
                            .justify_center()
                            .items_center()
                            .bg(if selected {
                                palette.accent
                            } else {
                                palette.card
                            })
                            .text_size(px(11.5))
                            .text_color(if selected { rgb(0xFFFFFF) } else { palette.ink })
                            .child(clip_names[index]),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let key = key.clone();
                        let updated = app_state::update(cx, |s| s.clip_style = key);
                        if let Err(err) = clip_store::settings::save_settings(&updated) {
                            eprintln!("保存夹子款式失败：{err}");
                        }
                    })),
            );
        }
        let accent_label = ui_kit::i18n::t(lang, "settings.look.accent");
        let accent_desc = ui_kit::i18n::t(lang, "settings.look.primary_color_for_buttons_and_selections");
        let accent_keys = [
            ("theme", "settings.look.accent_theme", 0xC0352B),
            ("terracotta", "settings.look.accent_terracotta", 0xB4693C),
            ("mint", "settings.look.accent_mint", 0x4A7C59),
            ("sky", "settings.look.accent_sky", 0x2B6CB0),
            ("navy", "settings.look.accent_navy", 0x1F3A5F),
        ];
        let mut accent_control = div().flex().items_center().gap_2();
        for (key, label_key, color) in accent_keys {
            let selected = settings.accent == key;
            let key_owned = key.to_string();
            accent_control = accent_control.child(
                div()
                    .id(ElementId::Name(format!("accent-{key}").into()))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(20.))
                            .h(px(20.))
                            .bg(rgb(color))
                            .rounded(rs(2.))
                            .border_1()
                            .border_color(if selected {
                                palette.ink
                            } else {
                                theme::with_alpha(palette.ink_soft, 40)
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.ink_soft)
                            .child(ui_kit::i18n::t(lang, label_key)),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let updated = app_state::update(cx, |s| s.accent = key_owned.clone());
                        let _ = clip_store::settings::save_settings(&updated);
                        clip_win::tray::refresh_icon(&updated.accent);
                    })),
            );
        }
        let tray_label = ui_kit::i18n::t(lang, "settings.look.tray_icon");
        let tray_desc = ui_kit::i18n::t(lang, "settings.look.follows_the_accent_color");
        let tray_colors = [0xC0352B, 0xB4693C, 0x4A7C59, 0x2B6CB0, 0x1F3A5F];
        let mut tray_control = div().flex().items_center().gap_2();
        for (idx, color) in tray_colors.into_iter().enumerate() {
            let keys = ["leica", "terracotta", "mint", "sky", "navy"];
            let selected = settings.accent == keys[idx] || (idx == 0 && settings.accent == "theme");
            let key = keys[idx].to_string();
            tray_control = tray_control.child(
                div()
                    .id(ElementId::Name(format!("tray-{idx}").into()))
                    .w(px(28.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(color))
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .border_1()
                    .border_color(if selected {
                        palette.ink
                    } else {
                        theme::with_alpha(palette.ink_soft, 40)
                    })
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(11.))
                            .h(px(12.))
                            .bg(rgb(0xFFF9F2))
                            .rounded_tl(rs(2.))
                            .rounded_tr(rs(2.))
                            .rounded_bl(rs(2.))
                            .rounded_br(rs(2.)),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let updated = app_state::update(cx, |s| s.accent = key.clone());
                        let _ = clip_store::settings::save_settings(&updated);
                        clip_win::tray::refresh_icon(&updated.accent);
                    })),
            );
        }
        let font_label = ui_kit::i18n::t(lang, "settings.look.font");
        let font_desc = ui_kit::i18n::t(lang, "settings.look.font_family_for_the_rope_ui");
        let current_font = if settings.font_family == "system" {
            ui_kit::i18n::t(lang, "settings.look.follow_system").to_string()
        } else {
            settings.font_family.clone()
        };
        let font_control = div()
            .w(px(280.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                paper_action(
                    "font-trigger", palette,
                    if self.font_menu_open { ActionTone::Selected } else { ActionTone::Paper },
                    true,
                )
                    .child(div().min_w(px(0.)).flex_1().truncate().child(current_font))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(palette.ink_soft)
                            .child(if self.font_menu_open { "⌃" } else { "⌄" }),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.font_menu_open = !this.font_menu_open;
                        cx.notify();
                    })),
            );
        let font_scale_label = ui_kit::i18n::t(lang, "settings.look.text_size");
        let font_scale_desc = ui_kit::i18n::t(lang, "settings.look.scales_every_text_size_by_the");
        let font_scale_control = rope_slider(
            "font-scale",
            settings.font_scale,
            90,
            130,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.font_scale = value);
                ui_card::set_font_scale(updated.font_scale);
                let _ = clip_store::settings::save_settings(&updated);
            }),
        );
        let radius_label = ui_kit::i18n::t(lang, "settings.look.radius");
        let radius_desc = ui_kit::i18n::t(lang, "settings.look.scales_every_corner_radius_by_percentage");
        let radius_control = rope_slider(
            "radius-scale",
            settings.radius_scale,
            50,
            200,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.radius_scale = value);
                let _ = clip_store::settings::save_settings(&updated);
            }),
        );
        // 偶发阵风开关：总闸（减少动效）开着时只画轨道、不挂点击。
        let gust_switch = switch_track("wind-gusts", settings.wind_gusts, palette, !settings.reduced_motion);
        let gust_switch = if settings.reduced_motion {
            gust_switch
        } else {
            gust_switch.on_click(cx.listener(|this, _, _, cx| {
                let on = !app_state::read(cx).settings.wind_gusts;
                let updated = app_state::update(cx, |s| s.wind_gusts = on);
                let _ = clip_store::settings::save_settings(&updated);
                this.status = None;
                cx.notify();
            }))
        };
        content = content
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child(i18n::t(lang, "settings.look.theme_hint")),
            )
            .child(grid)
            // 夹子：主题下面、强调色上面。五张 134 宽卡一行排开（134×5 + 10×4 = 710 ≤ 720），
            // 预览里是 1:1 的真夹子（绳 y22 / 纸头 y18 / 夹子 y3），点卡即时生效。
            .child(
                div()
                    .mt(px(14.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink)
                            .child(clip_title),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(12.))
                            .text_color(palette.ink_soft)
                            .child(clip_note),
                    )
                    .child(clip_grid),
            )
            .child(
                div()
                    .h(px(1.))
                    .bg(theme::with_alpha(palette.ink_soft, 40))
                    .mt(px(6.)),
            )
            .child(row_desc(accent_label, accent_desc, accent_control))
            .child(row_desc(tray_label, tray_desc, tray_control))
            .child(row_desc(
                font_scale_label,
                font_scale_desc,
                font_scale_control,
            ))
            .child(row_desc(
                radius_label,
                radius_desc,
                div().flex().items_center().gap(px(12.))
                    .child(div().relative().w(px(56.)).h(px(32.)).flex_shrink_0()
                        .child(ui_kit::corners::paper_face(rs(10.), palette.card, Some(palette.accent))))
                    .child(radius_control),
            ))
            // 风与动效：顺序与设计稿一致（偶发阵风在上、减少动效在下）。
            // 「减少动效」是总闸：它开着时阵风行整行降到 50% 并摘掉点击回调，
            // 否则用户点了没反应，就是死控件。
            .child(row_desc_with_hint(
                i18n::t(lang, "settings.general.wind_gusts"),
                if settings.reduced_motion {
                    Some(i18n::t(lang, "settings.general.gust_hint"))
                } else {
                    None
                },
                i18n::t(lang, "settings.general.wind_gusts_desc"),
                gust_switch,
                settings.reduced_motion,
            ))
            .child(row_desc(
                i18n::t(lang, "settings.general.reduced_motion"),
                i18n::t(lang, "settings.general.reduced_motion_desc"),
                switch_track("reduced-motion", settings.reduced_motion, palette, true).on_click(
                    cx.listener(|this, _, _, cx| {
                        let on = !app_state::read(cx).settings.reduced_motion;
                        let updated = app_state::update(cx, |s| s.reduced_motion = on);
                        let _ = clip_store::settings::save_settings(&updated);
                        this.status = None;
                        cx.notify();
                    }),
                ),
            ))
            .child(row_desc(font_label, font_desc, font_control));
        // 列表占用正文高度，后续设置向下排，不挡住字体入口。
        if self.font_menu_open {
            content = content.child(div().w_full().flex().justify_end()
                .child(div().w(px(280.)).max_w_full().child(self.font_options(lang, palette, cx))));
        }
        // 分类与备注：四行分段（P3）
        let card_style = segmented(
            "category-card-style",
            vec![
                ("band".into(), i18n::t(lang, "settings.look.category_style_band").to_string()),
                ("label".into(), i18n::t(lang, "settings.look.category_style_label").to_string()),
                ("tint".into(), i18n::t(lang, "settings.look.category_style_tint").to_string()),
            ],
            settings.category_card_style.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |s| s.category_card_style = value);
                let _ = clip_store::settings::save_settings(&updated);
            },
        );
        let note_style = segmented(
            "note-card-style",
            vec![
                ("strip".into(), i18n::t(lang, "note.note_style_strip").to_string()),
                ("stub".into(), i18n::t(lang, "note.note_style_stub").to_string()),
            ],
            ui_card::NoteStyle::from_key(&settings.note_card_style)
                .key()
                .into(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |s| s.note_card_style = value);
                let _ = clip_store::settings::save_settings(&updated);
            },
        );
        content = content
            .child(
                div()
                    .mt_4()
                    .mb_1()
                    .text_size(gpui_kit::px(12.))
                    .text_color(palette.ink_soft)
                    .child(i18n::t(lang, "settings.look.category_section")),
            )
            .child(row(i18n::t(lang, "settings.look.category_card_style"), card_style))
            .child(row(i18n::t(lang, "note.note_card_style"), note_style));
        content
    }
}
