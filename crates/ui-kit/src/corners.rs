//! 纸面轮廓由两段三次曲线组成，直边与曲线接点的曲率为零。

use gpui_kit::*;

/// 视觉半径和过渡宽度使用同一个外观百分比。
pub fn paper_face(radius: Pixels, fill: Rgba, edge: Option<Rgba>) -> impl IntoElement {
    let midpoint = blend(super::theme::radius_percent());
    canvas(|_, _, _| (), move |bounds, (), window, _| {
        let inset = if edge.is_some() { px(0.5) } else { px(0.) };
        let mut path = PathBuilder::fill();
        outline(&mut path, bounds, inset, radius, midpoint);
        if let Ok(path) = path.build() {
            window.paint_path(path, fill);
        }
        if let Some(edge) = edge {
            let mut border = PathBuilder::stroke(px(1.));
            outline(&mut border, bounds, inset, radius, midpoint);
            if let Ok(border) = border.build() {
                window.paint_path(border, edge);
            }
        }
    })
    .absolute()
    .inset_0()
}

fn blend(percent: u8) -> f32 {
    0.79 - 0.055 * (f32::from(percent) - 50.) / 150.
}

fn corner(m: f32) -> [[(f32, f32); 4]; 2] {
    let first = [(0., 0.), (0.32, 0.), (2. * m - 1., 0.), (m, 1. - m)];
    let second = [first[3], first[2], first[1], first[0]].map(|(x, y)| (1. - y, 1. - x));
    [first, second]
}

fn outline(path: &mut PathBuilder, bounds: Bounds<Pixels>, inset: Pixels, radius: Pixels, m: f32) {
    let left = bounds.origin.x + inset;
    let top = bounds.origin.y + inset;
    let right = (bounds.right() - inset).max(left);
    let bottom = (bounds.bottom() - inset).max(top);
    let span = (radius * 1.23).min((right - left).min(bottom - top) / 2.);
    path.move_to(point(left + span, top));
    for (origin, incoming, outgoing) in [
        (point(right - span, top), (1., 0.), (0., 1.)),
        (point(right, bottom - span), (0., 1.), (-1., 0.)),
        (point(left + span, bottom), (-1., 0.), (0., -1.)),
        (point(left, top + span), (0., -1.), (1., 0.)),
    ] {
        path.line_to(origin);
        if span > px(0.) {
            let at = |(x, y): (f32, f32)| point(
                origin.x + span * (incoming.0 * x + outgoing.0 * y),
                origin.y + span * (incoming.1 * x + outgoing.1 * y),
            );
            // 两段关于角平分线镜像。外侧三个控制点共线，接入直边时曲率为零。
            // 接点两侧切向量相同，法向加速度相同，故拼接处满足 G2。
            for [_, a, b, end] in corner(m) {
                path.cubic_bezier_to(at(end), at(a), at(b));
            }
        }
    }
    path.close();
}

#[cfg(test)]
mod tests {
    use super::{blend, corner};

    fn curvature(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (ex, ey) = (c.0 - b.0, c.1 - b.1);
        2. * (dx * ey - dy * ex) / (3. * dx.hypot(dy).powi(3))
    }

    #[test]
    fn curvature_matches_at_the_edges_and_blend_for_every_slider_value() {
        for percent in 50..=200 {
            let [[a, b, c, d], [e, f, g, h]] = corner(blend(percent));
            assert_eq!(curvature(a, b, c), 0.);
            assert_eq!(curvature(h, g, f), 0.);
            let left = -curvature(d, c, b);
            let right = curvature(e, f, g);
            assert!((left - right).abs() < 0.00001);
        }
    }
}
