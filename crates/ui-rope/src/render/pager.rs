//! 横绳底栏的页码纸签。

use super::*;
use gpui_kit::{component::Sizable, prelude::FluentBuilder};

impl LineView {
    pub(super) fn render_pager(&self, frame: &Frame, cx: &Context<Self>) -> Option<AnyElement> {
        let pages = self.page_count();
        if pages < 2 { return None; }
        let page = self.page;
        let p = frame.palette;
        let lang = frame.lang;
        let button = |id, glyph, key, target, enabled| {
            div().id(id).h(px(22.)).w(px(19.)).flex_none().flex().items_center().justify_center()
                .rounded(rs(5.)).opacity(if enabled { 1. } else { 0.42 })
                .tooltip(move |_, cx| cx.new(|_| multi::Hint(ui_kit::i18n::t(lang, key).into())).into())
                .when(enabled, |d| d.cursor_pointer().hover(move |d| d.bg(p.card).text_color(p.accent))
                    .active(|d| d.opacity(0.72))
                    .on_click(cx.listener(move |this, _, _, cx| this.goto_page(target, cx))))
                .child(glyph)
        };
        let current = div().id("rope-page-current").relative().h(px(21.)).px(px(6.))
            .flex_none().flex().items_center().justify_center().rounded(rs(4.)).bg(p.card)
            .border_b_2().border_color(p.accent).text_color(p.accent).font_weight(FontWeight::BOLD)
            .cursor_pointer().active(|d| d.opacity(0.72))
            .tooltip(move |_, cx| cx.new(|_| multi::Hint(ui_kit::i18n::t(lang, "rope.pager.jump").into())).into())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.page_editing = true;
                let _ = clip_win::win_frame::activate_visible_rope(window);
                this.page_input.update(cx, |input, cx| input.set_value("", window, cx));
                this.page_input.read(cx).focus_handle(cx).focus(window, cx);
                cx.notify();
            }))
            .child(div().absolute().top(px(-2.)).left(px(5.)).w(px(7.)).h(px(3.))
                .rounded(rs(1.)).bg(p.peg_bottom))
            .child(format!("{} / {pages}", page + 1));
        let field = if self.page_editing {
            div().h(px(22.)).flex_none().flex().items_center().gap(px(3.)).child(
                Input::new(&self.page_input).appearance(false).xsmall().w(px(18.)).px_0(),
            ).child(format!("/ {pages}")).into_any_element()
        } else { current.into_any_element() };
        Some(div().id("rope-pager").h(px(24.)).flex_none().flex().items_center()
            .rounded(rs(9.)).bg(p.panel).text_color(p.ink_soft).text_size(px(11.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(button("rope-page-first", "«", "rope.pager.first", 0, page > 0))
            .child(button("rope-page-prev", "‹", "rope.pager.prev", page.saturating_sub(1), page > 0))
            .child(field)
            .child(button("rope-page-next", "›", "rope.pager.next", page + 1, page + 1 < pages))
            .child(button("rope-page-last", "»", "rope.pager.last", pages - 1, page + 1 < pages))
            .into_any_element())
    }
}
