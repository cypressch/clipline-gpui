//! 字体选择区跟随设置正文滚动，不覆盖触发按钮或其他设置行。

use gpui_kit::component::{Sizable, input::Input};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::SettingsView;
use super::widgets::{ActionTone, paper_action};
use crate::shell::{app_state, i18n::Lang, theme::{self, Palette, rs}};
use crate::storage;

impl SettingsView {
    pub(super) fn font_options(&self, lang: Lang, palette: Palette, cx: &mut Context<Self>) -> Div {
        let zh = matches!(lang, Lang::Zh);
        let system = if zh { "跟随系统" } else { "Follow system" };
        let current = &app_state::read(cx).settings.font_family;
        let query = self.font_input.read(cx).value().to_lowercase();
        let fonts: Vec<_> = std::iter::once(("system", system))
            .chain(crate::platform::fonts::system_fonts().iter().map(|name| (name.as_str(), name.as_str())))
            .filter(|(key, label)| key.to_lowercase().contains(&query) || label.to_lowercase().contains(&query))
            .collect();
        let per_page = 6;
        let pages = fonts.len().div_ceil(per_page).max(1);
        let page = self.font_page.min(pages - 1);
        let active = current.clone();
        let mut panel = div().w_full().flex().flex_col().gap_1().p_2()
            .rounded(rs(10.)).border_1().border_color(palette.rope).bg(palette.card)
            .child(Input::new(&self.font_input).xsmall().w_full());
        for &(key, label) in fonts.iter().skip(page * per_page).take(per_page) {
            let selected = active.eq_ignore_ascii_case(key);
            panel = panel.child(div().id(ElementId::Name(format!("font-option-{key}").into()))
                .h(px(26.)).px_2().flex().items_center().gap_2().rounded(rs(6.))
                .text_size(px(12.)).text_color(palette.ink).cursor_pointer()
                .when(selected, |d| d.bg(theme::with_alpha(palette.accent, 48)))
                .hover(move |s| s.bg(theme::with_alpha(palette.accent, 35)))
                .active(|s| s.opacity(0.75))
                .child(div().flex_1().min_w_0().truncate().child(label.to_owned()))
                .children(selected.then(|| div().flex_shrink_0().child("✓")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let updated = app_state::update(cx, |s| s.font_family = key.to_owned());
                    let _ = storage::save_settings(&updated);
                    this.font_menu_open = false;
                    cx.notify();
                })));
        }
        if fonts.is_empty() {
            panel = panel.child(div().p_2().text_xs().text_color(palette.ink_soft)
                .child(if zh { "没有匹配的字体" } else { "No matching fonts" }));
        }
        if pages > 1 {
            let pager = |id, label, target, enabled, cx: &mut Context<Self>| {
                paper_action(id, palette, ActionTone::Paper, enabled).child(label)
                    .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| {
                        this.font_page = target;
                        cx.notify();
                    })))
                    .opacity(if enabled { 1. } else { 0.55 })
            };
            panel = panel.child(div().flex().flex_wrap().items_center().justify_between().gap_1()
                .child(pager("font-prev", if zh { "‹ 上一页" } else { "‹ Prev" }, page.saturating_sub(1), page > 0, cx))
                .child(div().text_xs().child(format!("{}/{}", page + 1, pages)))
                .child(pager("font-next", if zh { "下一页 ›" } else { "Next ›" }, page + 1, page + 1 < pages, cx)));
        }
        panel
    }
}
