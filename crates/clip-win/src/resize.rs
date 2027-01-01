//! 共用八向自绘缩放热区和外框计算。

use gpui_kit::*;
use crate::win_frame;

const GRIP: f32 = 6.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    /// 上边。
    Top,
    /// 下边。
    Bottom,
    /// 左边。
    Left,
    /// 右边。
    Right,
    /// 左上角。
    TopLeft,
    /// 右上角。
    TopRight,
    /// 左下角。
    BottomLeft,
    /// 右下角。
    BottomRight,
}

impl Edge {
    /// 全部热区，按「边在前、角在后」排列（角压住边，抓角更容易）。
    fn all() -> [Edge; 8] {
        [
            Edge::Top,
            Edge::Bottom,
            Edge::Left,
            Edge::Right,
            Edge::TopLeft,
            Edge::TopRight,
            Edge::BottomLeft,
            Edge::BottomRight,
        ]
    }

    /// 元素 id（每个热区都要独立的交互 id）。
    fn id(self) -> &'static str {
        match self {
            Edge::Top => "resize-top",
            Edge::Bottom => "resize-bottom",
            Edge::Left => "resize-left",
            Edge::Right => "resize-right",
            Edge::TopLeft => "resize-top-left",
            Edge::TopRight => "resize-top-right",
            Edge::BottomLeft => "resize-bottom-left",
            Edge::BottomRight => "resize-bottom-right",
        }
    }

    /// 这个热区是否在拖左边缘。
    fn drags_left(self) -> bool {
        matches!(self, Edge::Left | Edge::TopLeft | Edge::BottomLeft)
    }

    /// 这个热区是否在拖右边缘。
    fn drags_right(self) -> bool {
        matches!(self, Edge::Right | Edge::TopRight | Edge::BottomRight)
    }

    /// 这个热区是否在拖上边缘。
    fn drags_top(self) -> bool {
        matches!(self, Edge::Top | Edge::TopLeft | Edge::TopRight)
    }

    /// 这个热区是否在拖下边缘。
    fn drags_bottom(self) -> bool {
        matches!(self, Edge::Bottom | Edge::BottomLeft | Edge::BottomRight)
    }

    /// 悬停时该显示的系统光标。
    fn cursor(self) -> CursorStyle {
        match self {
            Edge::Top | Edge::Bottom => CursorStyle::ResizeUpDown,
            Edge::Left | Edge::Right => CursorStyle::ResizeLeftRight,
            Edge::TopLeft | Edge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
            Edge::TopRight | Edge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        }
    }

    /// 把热区摆到面板对应的边或角上。
    ///
    /// 坐标全用 left/top + 显式宽高算（不用 right/bottom 内缩）：只有 left/top 这一套
    /// 在 gpui 的绝对布局里稳定，窗口一改大小重排后热区也跟着刷新。
    fn place(self, grip: Stateful<Div>, viewport: Size<Pixels>, corner_size: f32) -> Stateful<Div> {
        let (full_w, full_h) = (viewport.width, viewport.height);
        let edge = px(GRIP);
        let corner = px(corner_size);
        match self {
            Edge::Top => grip
                .left(edge)
                .top(px(0.))
                .w(full_w - edge - edge)
                .h(edge),
            Edge::Bottom => grip
                .left(edge)
                .top(full_h - edge)
                .w(full_w - edge - edge)
                .h(edge),
            Edge::Left => grip
                .left(px(0.))
                .top(corner)
                .w(edge)
                .h(full_h - corner - corner),
            Edge::Right => grip
                .left(full_w - edge)
                .top(corner)
                .w(edge)
                .h(full_h - corner - corner),
            Edge::TopLeft => grip.left(px(0.)).top(px(0.)).w(corner).h(corner),
            Edge::TopRight => grip
                .left(full_w - corner)
                .top(px(0.))
                .w(corner)
                .h(corner),
            Edge::BottomLeft => grip
                .left(px(0.))
                .top(full_h - corner)
                .w(corner)
                .h(corner),
            Edge::BottomRight => grip
                .left(full_w - corner)
                .top(full_h - corner)
                .w(corner)
                .h(corner),
        }
    }
}

/// 一次拖拽的起点：按下时光标在哪、外框多大。
pub struct Drag {
    /// 正在拖哪条边 / 哪个角。
    edge: Edge,
    /// 按下时的鼠标屏幕坐标（物理像素）。
    cursor: (i32, i32),
    /// 按下时的窗口外框（物理像素）。
    frame: win_frame::WindowFrame,
    /// 设置窗原生句柄：跟随循环里只有句柄，拿不到 `&mut Window`。
    pub hwnd: isize,
    /// 按下时的缩放比（150% 屏就是 1.5），把最小客户区换成物理像素。
    scale: f32,
    last_applied: (i32, i32, i32, i32),
}

fn preview_edge((x,y): (i32,i32), (w,h): (i32,i32), scale: f32) -> Option<Edge> {
    let near = |n: i32, size: f32| (n as f32) < size * scale;
    let (r,b) = (w-1-x,h-1-y);
    Some(match (near(x,14.), near(r,14.), near(y,14.), near(b,14.)) {
        (true,_,true,_) => Edge::TopLeft,
        (true,_,_,true) => Edge::BottomLeft,
        (_,true,true,_) => Edge::TopRight,
        (_,true,_,true) => Edge::BottomRight,
        _ if near(x,GRIP) => Edge::Left,
        _ if near(r,GRIP) => Edge::Right,
        _ if near(y,GRIP) => Edge::Top,
        _ if near(b,GRIP) => Edge::Bottom,
        _ => return None,
    })
}

impl Drag {
    pub fn preview(hwnd: isize, cursor: (i32, i32), scale: f32) -> Option<Self> {
        let (x, y, r, b) = win_frame::window_rect_raw(hwnd)?;
        let (width, height) = (r-x, b-y);
        let edge = preview_edge((cursor.0-x, cursor.1-y), (width, height), scale)?;
        let frame = win_frame::WindowFrame { x, y, width, height, client_width: width, client_height: height };
        Some(Self { edge, cursor, frame, hwnd, scale, last_applied: (x,y,width,height) })
    }

    pub fn begin(edge: Edge, window: &impl raw_window_handle::HasWindowHandle, scale: f32) -> Option<Self> {
        let cursor = win_frame::cursor_screen_pos().ok()?;
        let frame = win_frame::window_frame(window).ok()?;
        let hwnd = win_frame::hwnd_of(window).ok()?.0 as isize;
        Some(Self { edge, cursor, frame, hwnd, scale, last_applied: (frame.x, frame.y, frame.width, frame.height) })
    }

    /// 按屏幕位移算新外框，对边钉死、最小尺寸夹紧。
    pub fn next_frame(&mut self, min: (f32, f32), max: Option<(f32, f32)>) -> Option<win_frame::WindowFrame> {
        self.frame_at(win_frame::cursor_screen_pos().ok()?, min, max)
    }

    fn frame_at(&mut self, (x, y): (i32, i32), min: (f32, f32), max: Option<(f32, f32)>) -> Option<win_frame::WindowFrame> {
        let (edge, start_frame, scale) = (self.edge, self.frame, self.scale);
        let (dx, dy) = (x - self.cursor.0, y - self.cursor.1);
        let mut frame = start_frame;
        if edge.drags_left() {
            frame.x += dx;
            frame.width -= dx;
        }
        if edge.drags_right() {
            frame.width += dx;
        }
        if edge.drags_top() {
            frame.y += dy;
            frame.height -= dy;
        }
        if edge.drags_bottom() {
            frame.height += dy;
        }
        // 最小客户区换算成最小外框：边框厚度在这轮拖拽里是固定的。
        let frame_width = start_frame.frame_width();
        let frame_height = start_frame.frame_height();
        let min_width = (min.0 * scale).round() as i32 + frame_width;
        let min_height = (min.1 * scale).round() as i32 + frame_height;
        let (max_width, max_height) = max.map_or((i32::MAX, i32::MAX), |(w, h)| (
            ((w * scale).round() as i32 + frame_width).max(min_width),
            ((h * scale).round() as i32 + frame_height).max(min_height),
        ));
        let width = frame.width.clamp(min_width, max_width);
        let height = frame.height.clamp(min_height, max_height);
        // 拖左/上边缘时右/下边缘必须钉死，所以位置要按钉住的一侧重算。
        if edge.drags_left() {
            frame.x = start_frame.x + start_frame.width - width;
        }
        if edge.drags_top() {
            frame.y = start_frame.y + start_frame.height - height;
        }
        frame.width = width;
        frame.height = height;
        let target = (frame.x, frame.y, frame.width, frame.height);
        if target == self.last_applied {
            return None;
        }
        self.last_applied = target;
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::{Edge, Drag, win_frame};

    #[test]
    fn preview_grips_follow_dpi_and_leave_center_for_pan() {
        let hit = |x,y| super::preview_edge((x,y), (800,600), 2.);
        assert_eq!(hit(11,300), Some(Edge::Left));
        assert_eq!(hit(12,300), None);
        assert_eq!(hit(780,580), Some(Edge::BottomRight));
        assert_eq!(hit(400,599), Some(Edge::Bottom));
    }

    #[test]
    fn resize_keeps_opposite_corner_fixed_and_can_return_to_start() {
        let mut drag = Drag {
            edge: Edge::TopLeft,
            cursor: (100, 50),
            frame: win_frame::WindowFrame {
                x: 100, y: 50, width: 1500, height: 1000,
                client_width: 1500, client_height: 1000,
            },
            hwnd: 0,
            scale: 1.5,
            last_applied: (100, 50, 1500, 1000),
        };
        assert!(drag.frame_at((100, 50), (920., 640.), None).is_none());
        let clamped = drag.frame_at((500, 500), (920., 640.), None).unwrap();
        assert_eq!((clamped.width, clamped.height), (1380, 960));
        assert_eq!((clamped.x + clamped.width, clamped.y + clamped.height), (1600, 1050));
        assert!(drag.frame_at((600, 600), (920., 640.), None).is_none());
        let restored = drag.frame_at((100, 50), (920., 640.), None).unwrap();
        assert_eq!((restored.x, restored.y, restored.width, restored.height), (100, 50, 1500, 1000));
    }
}

/// 生成 8 条热区元素；调用方把它们放在面板之后（z 序最上层）。
///
/// `viewport` 是当前客户区尺寸：热区位置靠它算，窗口改大小后重排会重新建一遍。
pub fn grips<V: 'static>(cx: &mut Context<V>, viewport: Size<Pixels>, corner: f32, start: fn(&mut V, Edge, &mut Window, &mut Context<V>)) -> Vec<Stateful<Div>> {
    Edge::all()
        .into_iter()
        .map(|edge| {
            let grip = div()
                .id(ElementId::Name(edge.id().into()))
                .absolute()
                .cursor(edge.cursor())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        // 别让按下事件再冒泡到标题栏的整窗拖拽。
                        cx.stop_propagation();
                        start(this, edge, window, cx);
                    }),
                );
            Edge::place(edge, grip, viewport, corner)
        })
        .collect()
}
