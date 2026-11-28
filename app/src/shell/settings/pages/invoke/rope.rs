//! 绳段与动效：两笔贝塞尔绳、捕获呼吸、成功落位、失败轻抖。

use std::time::Duration;

use gpui_kit::*;

use crate::shell::theme::{self, Palette};

use super::CAP_TOP;

pub(super) fn rope(palette: Palette) -> impl IntoElement {
    let rope = palette.rope;
    let shade = theme::with_alpha(rope, 120);
    canvas(
        move |bounds, _window, _cx| {
            let w = bounds.size.width.as_f32();
            let (x0, y0) = (bounds.origin.x, bounds.origin.y);
            // 两条 path 只差 2px，用同一个构建闭包生成。
            let build = |width: f32, drop: f32| {
                let mut builder = PathBuilder::stroke(px(width));
                builder.move_to(point(x0, y0 + px(20. + drop)));
                builder.cubic_bezier_to(
                    point(x0 + px(w * 0.26), y0 + px(CAP_TOP + drop)),
                    point(x0 + px(w * 0.05), y0 + px(56. + drop)),
                    point(x0 + px(w * 0.15), y0 + px(CAP_TOP + drop)),
                );
                builder.line_to(point(x0 + px(w * 0.74), y0 + px(CAP_TOP + drop)));
                builder.cubic_bezier_to(
                    point(x0 + px(w), y0 + px(20. + drop)),
                    point(x0 + px(w * 0.85), y0 + px(CAP_TOP + drop)),
                    point(x0 + px(w * 0.95), y0 + px(56. + drop)),
                );
                builder.build().ok()
            };
            (build(4.0, 2.0), build(2.0, 0.0))
        },
        move |_bounds, paths, window, _cx| {
            if let Some(path) = paths.0 {
                window.paint_path(path, shade);
            }
            if let Some(path) = paths.1 {
                window.paint_path(path, rope);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// 木夹：12×20 的小夹子，中缝 + 绳槽，压在键帽顶上。
/// `opened` 用于失败态：夹子往上翘开，读作「夹不住了」。
pub(super) fn breathing(line: Div) -> AnyElement {
    line.with_animation(
        ElementId::Name("invoke-breath".into()),
        Animation::new(Duration::from_millis(2400)).repeat(),
        |el, t| el.mt(px((t * std::f32::consts::TAU).sin() * 1.5)),
    )
    .into_any_element()
}

/// 成功：新键帽从上方落位。
pub(super) fn dropping(caps: Div, hotkey: &str) -> AnyElement {
    caps.with_animation(
        ElementId::Name(format!("invoke-drop-{hotkey}").into()),
        Animation::new(Duration::from_millis(260)).with_easing(|t| 1.0 - (1.0 - t).powi(3)),
        |el, t| el.top(px(CAP_TOP - 9.0 * (1.0 - t))).opacity(t),
    )
    .into_any_element()
}

/// 失败：整段绳轻抖两下。
pub(super) fn shaking(line: Div, status: &str) -> AnyElement {
    line.with_animation(
        ElementId::Name(format!("invoke-bad-{status}").into()),
        Animation::new(Duration::from_millis(260)),
        |el, t| {
            el.ml(px(-2.0
                * (t * std::f32::consts::TAU * 2.0).sin()
                * (1.0 - t)))
        },
    )
    .into_any_element()
}
