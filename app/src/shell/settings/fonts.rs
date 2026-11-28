//! 字体选择浮层：字体列表、搜索与翻页。
//!
//! 浮层画在面板最上层，避免被后面的滑杆/滚动区遮住。

use gpui_kit::component::Sizable;
use gpui_kit::*;

use crate::shell::app_state;
use crate::shell::i18n::Lang;
use crate::shell::settings::SettingsView;
use crate::shell::theme;
use crate::storage;

impl SettingsView {
    /// 字体下拉浮层；没展开时返回 None。
    pub(crate) fn font_overlay(
        &mut self,
        lang: Lang,
        palette: theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let settings = app_state::read(cx).settings.clone();
        let _ = lang;
        // 字体选择浮层：画在面板最上层，避免被后面的滑杆/滚动区遮住。
        let mut font_overlay: Option<AnyElement> = None;
        if self.font_menu_open {
            let query = self.font_input.read(cx).value().to_string().to_lowercase();
            let fonts = crate::platform::fonts::system_fonts();
            let filtered: Vec<&String> = fonts
                .iter()
                .filter(|name| query.is_empty() || name.to_lowercase().contains(&query))
                .collect();
            let per_page = 10usize;
            let pages = filtered.len().div_ceil(per_page).max(1);
            let page = self.font_page.min(pages - 1);
            let mut list = div().flex().flex_col().h(px(280.));
            for name in filtered.iter().skip(page * per_page).take(per_page) {
                let n = (*name).clone();
                let active = settings.font_family.eq_ignore_ascii_case(name);
                list = list.child(
                    div()
                        .id(ElementId::Name(format!("font-pick-{name}").into()))
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_tl(px(6.))
                        .rounded_tr(px(6.))
                        .rounded_bl(px(6.))
                        .rounded_br(px(6.))
                        .text_size(px(12.))
                        .text_color(if active {
                            palette.accent
                        } else {
                            palette.ink_soft
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::with_alpha(palette.ink_soft, 18)))
                        .child(n.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let updated = app_state::update(cx, |s| s.font_family = n.clone());
                            let _ = storage::save_settings(&updated);
                            this.font_menu_open = false;
                            cx.notify();
                        })),
                );
            }
            if filtered.is_empty() {
                list = list.child(
                    div()
                        .px_2()
                        .py_3()
                        .text_size(px(11.))
                        .text_color(palette.ink_soft)
                        .child("没有匹配的字体"),
                );
            }
            let mut pager = div().flex().items_center().justify_between().pt(px(4.));
            if pages > 1 {
                let prev_page = page.saturating_sub(1);
                let next_page = (page + 1).min(pages - 1);
                pager = pager
                    .child(
                        div()
                            .id(ElementId::Name("font-prev".into()))
                            .px_2()
                            .py_1()
                            .rounded_tl(px(6.))
                            .rounded_tr(px(6.))
                            .rounded_bl(px(6.))
                            .rounded_br(px(6.))
                            .text_size(px(11.))
                            .text_color(palette.ink_soft)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::with_alpha(palette.ink_soft, 18)))
                            .child("‹ 上一页")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.font_page = prev_page;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.ink_soft)
                            .child(format!("{}/{}", page + 1, pages)),
                    )
                    .child(
                        div()
                            .id(ElementId::Name("font-next".into()))
                            .px_2()
                            .py_1()
                            .rounded_tl(px(6.))
                            .rounded_tr(px(6.))
                            .rounded_bl(px(6.))
                            .rounded_br(px(6.))
                            .text_size(px(11.))
                            .text_color(palette.ink_soft)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::with_alpha(palette.ink_soft, 18)))
                            .child("下一页 ›")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.font_page = next_page;
                                cx.notify();
                            })),
                    );
            }
            let card = div()
                .absolute()
                .right(px(24.))
                .top(px(96.))
                .w(px(320.))
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .bg(palette.card)
                .border_1()
                .border_color(theme::with_alpha(palette.ink_soft, 40))
                .rounded_tl(px(10.))
                .rounded_tr(px(10.))
                .rounded_bl(px(10.))
                .rounded_br(px(10.))
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, _| {})
                .child(
                    gpui_kit::component::input::Input::new(&self.font_input)
                        .appearance(false)
                        .bordered(false)
                        .xsmall()
                        .w_full(),
                )
                .child(list)
                .child(pager);
            font_overlay = Some(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(0.))
                    .bottom(px(0.))
                    .child(card)
                    .into_any_element(),
            );
        }
        font_overlay
    }
}
