//! 绳段与动效：两笔贝塞尔绳、捕获呼吸、成功落位、失败轻抖。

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

pub(super) fn breathing(line: Div, elapsed: f32) -> AnyElement {
    line.mt(px((elapsed / 2.4 * std::f32::consts::TAU).sin() * 1.5))
        .into_any_element()
}

/// 成功：新键帽从上方落位。
pub(super) fn dropping(caps: Div, elapsed: f32) -> AnyElement {
    let t = 1.0 - (1.0 - (elapsed / 0.26).min(1.0)).powi(3);
    caps.top(px(CAP_TOP - 9.0 * (1.0 - t))).opacity(t).into_any_element()
}

/// 失败：整段绳轻抖两下。
pub(super) fn shaking(line: Div, elapsed: f32) -> AnyElement {
    let t = (elapsed / 0.26).min(1.0);
    line.ml(px(-2.0 * (t * std::f32::consts::TAU * 2.0).sin() * (1.0 - t)))
        .into_any_element()
}
