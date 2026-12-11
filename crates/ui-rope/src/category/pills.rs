//! 底栏分类胶囊与新增入口。

use super::color_of;
use crate::{fs, rs};
use clip_core::model::Category;
use gpui_kit::*;
use ui_kit::theme::{Palette, with_alpha};

/// 底栏里的一颗分类胶囊：色点 + 名字，选中 = 分类色实底 + 白字。
pub(crate) fn pill(
    id: String,
    category: &Category,
    count: i64,
    selected: bool,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let base = rgb(color_of(category.color));
    let panel = palette.panel;
    let ink_soft = palette.ink_soft;
    div()
        .id(ElementId::Name(id.into()))
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(rs(12.))
        .bg(if selected { base } else { with_alpha(panel, 0) })
        .text_size(fs(11.))
        .text_color(if selected { rgb(0xFFFFFF) } else { ink_soft })
        .cursor_pointer()
        .hover(move |style| {
            if selected {
                style.bg(base).text_color(rgb(0xFFFFFF))
            } else {
                style.bg(with_alpha(base, 26)).text_color(rgb(0x2E2A2C))
            }
        })
        .child(
            div()
                .w(px(6.))
                .h(px(6.))
                .rounded(rs(3.))
                .bg(if selected { rgb(0xFFFFFF) } else { base }),
        )
        .child(category.name.clone())
        // 计数只在悬停时露出来，平时不挤位置。
        .child(div().text_color(with_alpha(if selected { rgb(0xFFFFFF) } else { ink_soft }, 160)).child(format!("{count}")))
        .on_click(on_click)
}

/// 「＋ 分类」虚线胶囊：打开分类管理。
pub(crate) fn add_pill(
    lang: ui_kit::i18n::Lang,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let accent = palette.accent;
    div()
        .id(ElementId::Name("category-add".into()))
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(rs(12.))
        .bg(rgba(0x00000000))
        .border_1()
        .border_color(with_alpha(accent, 90))
        .text_size(fs(11.))
        .text_color(accent)
        .cursor_pointer()
        .hover(move |style| style.bg(with_alpha(accent, 26)))
        .child(div().text_size(fs(10.)).child("＋"))
        .child(ui_kit::i18n::t(lang, "rope.category.category"))
        .on_click(on_click)
}
