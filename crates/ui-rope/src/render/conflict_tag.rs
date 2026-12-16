//! 卡片上的同步冲突标签：静态样式与悬停呼吸、抬升动效。

use super::*;
use crate::scale::font as card_font;
use ui_kit::theme::with_alpha;

/// 绘制标签；`phase` 为 `None` 时保持静态，悬停期间由 30fps 帧驱动。
pub(super) fn render(
    uid: String,
    card_id: u64,
    phase: Option<(f32, f32)>,
    amber: Rgba,
    palette: Palette,
    lang: Lang,
    cx: &mut Context<LineView>,
) -> AnyElement {
    let (lift, glow, bright, dot_alpha) = match phase {
        Some((eased, pulse)) => (
            1.6 * eased + 0.8 * pulse,
            1.5 * eased + 1.8 * pulse,
            pulse,
            0.45 + 0.55 * pulse,
        ),
        None => (0., 0., 0., 0.55),
    };
    let mut tag = div().id("card-conflict").relative().top(px(-lift))
        .px(cs(9.)).py(cs(4.)).rounded(rs(6.))
        .bg(if phase.is_some() {
            with_alpha(amber, (22. + 26. * bright) as u8)
        } else {
            palette.panel
        })
        .border_1()
        .border_color(if phase.is_some() {
            with_alpha(amber, (150. + 105. * bright) as u8)
        } else {
            amber
        })
        .text_color(palette.ink).text_size(card_font(11.)).cursor_pointer().occlude()
        .active(|style| style.opacity(0.8))
        .child(
            div().flex().items_center().gap_1()
                .child(div().size(px(6.)).rounded(rs(3.)).bg(amber).opacity(dot_alpha))
                .child(ui_kit::i18n::t(lang, "rope.card.conflict")),
        )
        .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
            if *hovered && window.is_window_hovered() {
                if this.conflict_hover.map(|(id, _)| id) != Some(card_id) {
                    this.conflict_hover = Some((card_id, Instant::now()));
                    cx.notify();
                }
            } else if this.conflict_hover.is_some_and(|(id, _)| id == card_id) {
                this.conflict_hover = None;
                cx.notify();
            }
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            ui_overlay::conflict::open(Some(uid.clone()), cx);
        });
    if phase.is_some() {
        let alpha = (40. + 110. * bright) as u8;
        tag = tag.shadow(vec![
            gpui_kit::BoxShadow::new(
                px(0.),
                px(1. + 2. * glow),
                gpui_kit::Hsla::from(with_alpha(amber, alpha)),
            )
            .blur_radius(px(4. + 6. * glow))
            .spread_radius(px(0.5 + 1.5 * glow)),
        ]);
    } else {
        tag = tag.shadow_sm();
    }
    tag.into_any_element()
}
