use gpui_kit::*;

use crate::line::clip::{mix, peg_element, ClipStyle};
use crate::shell::app_state;
use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::{rope_slider, row, row_desc, row_desc_with_hint, segmented, switch_track};
use crate::shell::theme::{self, Palette, ThemeId};
use crate::storage;
use crate::storage::Settings;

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
            let name = match lang {
                Lang::Zh => match theme {
                    ThemeId::Pink => "粉色（默认）",
                    ThemeId::Soft => "柔彩日常",
                    ThemeId::Silver => "经典银灰",
                    ThemeId::Linen => "棉麻木夹",
                    ThemeId::Porcelain => "奶白轻盈",
                    ThemeId::Graphite => "石墨金属",
                },
                Lang::En => match theme {
                    ThemeId::Pink => "Pink",
                    ThemeId::Soft => "Soft",
                    ThemeId::Silver => "Silver",
                    ThemeId::Linen => "Linen",
                    ThemeId::Porcelain => "Porcelain",
                    ThemeId::Graphite => "Graphite",
                },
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
                        .rounded_tl(px(3.))
                        .rounded_tr(px(3.))
                        .rounded_bl(px(3.))
                        .rounded_br(px(3.))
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
                        .rounded_tl(px(3.))
                        .rounded_tr(px(3.))
                        .rounded_bl(px(3.))
                        .rounded_br(px(3.))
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
                        .rounded_tl(px(2.))
                        .rounded_tr(px(2.))
                        .rounded_bl(px(2.))
                        .rounded_br(px(2.)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(16.))
                        .left(px(106.))
                        .w(px(5.))
                        .h(px(12.))
                        .bg(palette.peg_bottom)
                        .rounded_tl(px(2.))
                        .rounded_tr(px(2.))
                        .rounded_bl(px(2.))
                        .rounded_br(px(2.)),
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
                    .rounded_tl(px(10.))
                    .rounded_tr(px(10.))
                    .rounded_bl(px(10.))
                    .rounded_br(px(10.))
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
                        if let Err(err) = storage::save_settings(&updated) {
                            eprintln!("保存主题失败：{err}");
                        }
                    })),
            );
        }
        // ── 夹子：五款卡片夹（17×34 同尺寸，只换造型）──
        // 卡宽 134、间距 10（134×5 + 10×4 = 710 ≤ 内容列 720），高 88 = 预览 58 + 标签 30。
        let (clip_title, clip_note) = if matches!(lang, Lang::Zh) {
            (
                "夹子",
                "晾衣绳上的每张卡由它夹住；预览卡用的是另一枚专属夹子，不跟随此项。",
            )
        } else {
            (
                "Clips",
                "Every card is held by it; the preview card uses its own clip and ignores this.",
            )
        };
        let clip_names = if matches!(lang, Lang::Zh) {
            [
                "木夹（默认）",
                "金属长尾夹",
                "塑料弹簧夹",
                "皮质挂扣",
                "回形针",
            ]
        } else {
            ["Wood (default)", "Binder", "Spring", "Leather", "Paperclip"]
        };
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
                        .rounded_tl(px(3.))
                        .rounded_tr(px(3.))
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
                    .rounded_tl(px(10.))
                    .rounded_tr(px(10.))
                    .rounded_bl(px(10.))
                    .rounded_br(px(10.))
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
                        if let Err(err) = storage::save_settings(&updated) {
                            eprintln!("保存夹子款式失败：{err}");
                        }
                    })),
            );
        }
        let accent_label = if matches!(lang, Lang::Zh) {
            "强调色"
        } else {
            "Accent"
        };
        let accent_desc = if matches!(lang, Lang::Zh) {
            "按钮、选中态与收藏星的主色；默认跟随主题。"
        } else {
            "Primary color for buttons and selections."
        };
        let accent_keys = [
            ("theme", "跟随主题", 0xC0352B),
            ("terracotta", "陶土橙", 0xB4693C),
            ("mint", "薄荷绿", 0x4A7C59),
            ("sky", "晴空蓝", 0x2B6CB0),
            ("navy", "深海蓝", 0x1F3A5F),
        ];
        let mut accent_control = div().flex().items_center().gap_2();
        for (key, label, color) in accent_keys {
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
                            .rounded_tl(px(999.))
                            .rounded_tr(px(999.))
                            .rounded_bl(px(999.))
                            .rounded_br(px(999.))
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
                            .child(label),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let updated = app_state::update(cx, |s| s.accent = key_owned.clone());
                        let _ = storage::save_settings(&updated);
                        crate::platform::tray::refresh_icon(&updated.accent);
                    })),
            );
        }
        let tray_label = if matches!(lang, Lang::Zh) {
            "托盘图标"
        } else {
            "Tray icon"
        };
        let tray_desc = if matches!(lang, Lang::Zh) {
            "跟随强调色；窗口/托盘同步换色。"
        } else {
            "Follows the accent color."
        };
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
                    .rounded_tl(px(8.))
                    .rounded_tr(px(8.))
                    .rounded_bl(px(8.))
                    .rounded_br(px(8.))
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
                            .rounded_tl(px(2.))
                            .rounded_tr(px(2.))
                            .rounded_bl(px(2.))
                            .rounded_br(px(2.)),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let updated = app_state::update(cx, |s| s.accent = key.clone());
                        let _ = storage::save_settings(&updated);
                        crate::platform::tray::refresh_icon(&updated.accent);
                    })),
            );
        }
        let font_label = if matches!(lang, Lang::Zh) {
            "字体"
        } else {
            "Font"
        };
        let font_desc = if matches!(lang, Lang::Zh) {
            "晾衣绳文字整体换字体。"
        } else {
            "Font family for the rope UI."
        };
        let current_font = if settings.font_family == "system" {
            "跟随系统".to_string()
        } else {
            settings.font_family.clone()
        };
        let mut font_control = div()
            .relative()
            .w(px(280.))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(ElementId::Name("font-trigger".into()))
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(palette.card)
                    .border_1()
                    .border_color(theme::with_alpha(palette.ink_soft, 40))
                    .rounded_tl(px(8.))
                    .rounded_tr(px(8.))
                    .rounded_bl(px(8.))
                    .rounded_br(px(8.))
                    .text_size(px(12.))
                    .text_color(palette.ink)
                    .cursor_pointer()
                    .gap_2()
                    .child(div().min_w(px(0.)).flex_1().truncate().child(current_font))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(palette.ink_soft)
                            .child("⌄"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.font_menu_open = !this.font_menu_open;
                        cx.notify();
                    })),
            );
        let _ = &mut font_control;
        let font_scale_label = if matches!(lang, Lang::Zh) {
            "字号"
        } else {
            "Text size"
        };
        let font_scale_desc = if matches!(lang, Lang::Zh) {
            "整体按百分比缩放，每处文字保持原有相对大小。"
        } else {
            "Scales every text size by the same percentage."
        };
        let font_scale_control = rope_slider(
            "font-scale",
            settings.font_scale,
            90,
            130,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.font_scale = value);
                let _ = storage::save_settings(&updated);
            }),
        );
        let radius_label = if matches!(lang, Lang::Zh) {
            "圆角"
        } else {
            "Radius"
        };
        let radius_desc = if matches!(lang, Lang::Zh) {
            "卡片、胶囊与按钮的圆角整体按百分比缩放。"
        } else {
            "Scales every corner radius by percentage."
        };
        let radius_control = rope_slider(
            "radius-scale",
            settings.radius_scale,
            50,
            200,
            palette,
            std::rc::Rc::new(|value, _window, cx| {
                let updated = app_state::update(cx, |s| s.radius_scale = value);
                let _ = storage::save_settings(&updated);
            }),
        );
        // 偶发阵风开关：总闸（减少动效）开着时只画轨道、不挂点击。
        let gust_switch = switch_track("wind-gusts", settings.wind_gusts, palette);
        let gust_switch = if settings.reduced_motion {
            gust_switch
        } else {
            gust_switch.on_click(cx.listener(|this, _, _, cx| {
                let on = !app_state::read(cx).settings.wind_gusts;
                let updated = app_state::update(cx, |s| s.wind_gusts = on);
                let _ = storage::save_settings(&updated);
                this.status = None;
                cx.notify();
            }))
        };
        content = content
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child(i18n::t(lang, "theme_hint")),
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
            .child(row_desc(radius_label, radius_desc, radius_control))
            // 风与动效：顺序与设计稿一致（偶发阵风在上、减少动效在下）。
            // 「减少动效」是总闸：它开着时阵风行整行降到 50% 并摘掉点击回调，
            // 否则用户点了没反应，就是死控件。
            .child(row_desc_with_hint(
                i18n::t(lang, "wind_gusts"),
                if settings.reduced_motion {
                    Some(i18n::t(lang, "gust_hint"))
                } else {
                    None
                },
                i18n::t(lang, "wind_gusts_desc"),
                gust_switch,
                settings.reduced_motion,
            ))
            .child(row_desc(
                i18n::t(lang, "reduced_motion"),
                i18n::t(lang, "reduced_motion_desc"),
                switch_track("reduced-motion", settings.reduced_motion, palette).on_click(
                    cx.listener(|this, _, _, cx| {
                        let on = !app_state::read(cx).settings.reduced_motion;
                        let updated = app_state::update(cx, |s| s.reduced_motion = on);
                        let _ = storage::save_settings(&updated);
                        this.status = None;
                        cx.notify();
                    }),
                ),
            ))
            // 字体放最后：下拉菜单向上展开时能盖住上面的滑杆行。
            .child(row_desc(font_label, font_desc, font_control));
        // 分类与备注：四行分段（P3）
        let card_style = segmented(
            "category-card-style",
            vec![
                ("band".into(), i18n::t(lang, "category_style_band").to_string()),
                ("label".into(), i18n::t(lang, "category_style_label").to_string()),
                ("tint".into(), i18n::t(lang, "category_style_tint").to_string()),
            ],
            settings.category_card_style.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |s| s.category_card_style = value);
                let _ = storage::save_settings(&updated);
            },
        );
        let note_style = segmented(
            "note-card-style",
            vec![
                ("strip".into(), i18n::t(lang, "note_style_strip").to_string()),
                ("ticket".into(), i18n::t(lang, "note_style_ticket").to_string()),
                ("stub".into(), i18n::t(lang, "note_style_stub").to_string()),
            ],
            // 书签 / 右缘页签 / 顶部高亮三款已下线（2026-11-28 修订 4）：
            // 旧值一律高亮成「纸底便签」，与 NoteStyle::from_key 的回落一致，不做数据迁移。
            match settings.note_card_style.as_str() {
                "ticket" => "ticket".to_string(),
                "stub" => "stub".to_string(),
                _ => "strip".to_string(),
            },
            |value, _window, cx| {
                let updated = app_state::update(cx, |s| s.note_card_style = value);
                let _ = storage::save_settings(&updated);
            },
        );
        let note_editor = segmented(
            "note-editor",
            vec![
                ("paper".into(), i18n::t(lang, "note_editor_paper").to_string()),
                ("receipt".into(), i18n::t(lang, "note_editor_receipt").to_string()),
            ],
            settings.note_editor.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, |s| s.note_editor = value);
                let _ = storage::save_settings(&updated);
            },
        );
        content = content
            .child(
                div()
                    .mt_4()
                    .mb_1()
                    .text_size(gpui_kit::px(12.))
                    .text_color(palette.ink_soft)
                    .child(i18n::t(lang, "category_section")),
            )
            .child(row(i18n::t(lang, "category_card_style"), card_style))
            .child(row(i18n::t(lang, "note_card_style"), note_style))
            .child(row(i18n::t(lang, "note_editor"), note_editor));
        content
    }
}
