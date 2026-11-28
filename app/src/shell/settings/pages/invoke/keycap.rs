//! 键帽与木夹：28 高的双层键帽、压在上沿的夹子、整组排布。
//!
//! 规范见 design/clipline-rope/invoke-spec.md §2/§3.2。

use gpui_kit::*;

use crate::shell::i18n::Lang;
use crate::shell::theme::{self, Palette};

use super::{CAP_H, Tone, round};

pub(super) fn peg(palette: Palette, ghost: bool, opened: bool) -> Div {
    let body = if ghost {
        round(
            div()
                .w(px(12.))
                .h(px(20.))
                .border_1()
                .border_color(theme::with_alpha(palette.accent, 120)),
            5.,
        )
    } else {
        round(
            div()
                .w(px(12.))
                .h(px(20.))
                .bg(palette.peg_bottom)
                .border_1()
                .border_color(theme::with_alpha(palette.ink_soft, 40))
                .shadow_sm()
                // 绳槽：一道浅色横线，绳子从这儿穿过
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(8.))
                        .h(px(3.))
                        .bg(theme::with_alpha(rgb(0xFFFFFF), 70)),
                )
                // 夹口缝：底部一小条纸色
                .child(
                    div()
                        .absolute()
                        .left(px(5.))
                        .top(px(12.))
                        .w(px(2.))
                        .h(px(8.))
                        .bg(rgb(0xFFFDFB)),
                ),
            5.,
        )
    };
    // 夹子定位在键帽上沿；翘开时整体上移右移一点。
    div()
        .relative()
        .top(px(if opened { -4. } else { 0. }))
        .left(px(if opened { 3. } else { 0. }))
        .child(body)
}

/// 一个键帽：28 高、双层（底面 2px 键程 + 顶面）。
pub(super) fn keycap(
    palette: Palette,
    lang: Lang,
    label: &str,
    bad: bool,
    empty: bool,
    ghost_peg: bool,
) -> Div {
    let soft = palette.ink_soft;
    let face = if empty {
        // 捕获态的空位：浅红底 + 浅描边，「按新键」。
        round(
            div()
                .w(px(62.))
                .h(px(CAP_H))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::with_alpha(palette.accent, 20))
                .border_1()
                .border_color(theme::with_alpha(palette.accent, 130))
                .text_size(px(11.))
                .text_color(palette.accent)
                .child(match lang {
                    Lang::Zh => "按新键",
                    Lang::En => "Press",
                }),
            6.,
        )
    } else {
        round(
            div()
                .h(px(CAP_H))
                .min_w(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(if bad {
                    theme::with_alpha(palette.accent, 24)
                } else {
                    rgb(0xFFFDFB)
                })
                .border_1()
                .border_color(if bad {
                    palette.accent
                } else {
                    theme::with_alpha(soft, 60)
                })
                .text_size(px(12.5))
                .font_family("Consolas")
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if bad { palette.accent } else { palette.ink })
                .shadow_sm()
                .hover(move |s| {
                    s.border_color(theme::with_alpha(soft, 110))
                        .bg(rgb(0xFFFFFF))
                })
                .child(label.to_string()),
            6.,
        )
    };

    let mut key = div().relative();
    if empty {
        key = key.child(face);
    } else {
        key = key
            // 底面：下移 2px，露出来的 2px 就是键程
            .child(round(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(2.))
                    .h(px(CAP_H))
                    .bg(if bad {
                        theme::with_alpha(palette.accent, 60)
                    } else {
                        theme::with_alpha(soft, 30)
                    }),
                6.,
            ))
            .child(face);
    }
    // 木夹压在键帽上沿（空位上是虚线夹位）。
    key.child(
        div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(-10.))
            .flex()
            .justify_center()
            .child(peg(palette, ghost_peg, bad)),
    )
}

/// 键帽组：Ctrl+Shift+V 拆成逐个键帽，最多三段。
pub(super) fn caps_row(palette: Palette, lang: Lang, hotkey: &str, tone: Tone) -> Div {
    let keys: Vec<&str> = hotkey
        .split('+')
        .filter(|part| !part.is_empty())
        .take(3)
        .collect();
    let mut row = div()
        .flex()
        .items_start()
        .justify_center()
        .gap(px(4.))
        .h(px(CAP_H));
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            row = row.child(
                div()
                    .h(px(CAP_H))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child("+"),
            );
        }
        let bad = tone == Tone::Bad && index + 1 == keys.len();
        row = row.child(keycap(palette, lang, key, bad, false, false));
    }
    if tone == Tone::Capturing {
        row = row
            .child(
                div()
                    .h(px(CAP_H))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child("+"),
            )
            .child(keycap(palette, lang, "", false, true, true));
    }
    row
}
