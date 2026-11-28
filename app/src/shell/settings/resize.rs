//! 设置窗的自绘边框拖拽（拖边缘 / 拖角改大小）。
//!
//! 为什么不用系统原生那套：设置窗是 `WindowKind::PopUp`，GPUI 创建时给的样式位是 0，
//! `WindowOptions::is_resizable` 对它不生效。手动补 `WS_THICKFRAME` 能把系统的边缘
//! 拖拽打通（实测左右上下都能拖），但那种原生改大小跑在模态消息循环里，
//! gpui 的 resize 回调期间进不来——window 外框变成 1600×1100 了，画面还停在旧视图
//! （1380×960），松手、点页面都不刷新。而同样的尺寸改动走 `SetWindowPos`（非模态）
//! 时 gpui 能正常收到 `WM_SIZE` 并重排。
//!
//! 所以这里自绘：8 条透明热区贴着面板边缘，按下记起点，拖动时按「鼠标屏幕位移」
//! 算新外框，再 `SetWindowPos` 一次性写回去；对边钉死、最小尺寸夹紧，
//! 光标按边/角换成 `ResizeUpDown` / `ResizeLeftRight` / 两个斜向箭头。

use gpui_kit::*;

use crate::platform::win_frame;

use super::SettingsView;

/// 边框热区厚度（逻辑像素）。
const GRIP: f32 = 6.0;
/// 四角热区边长（比边厚一点，好抓）。
const CORNER: f32 = 14.0;
/// 最小客户区尺寸：与设计稿一致，再小内容会挤。
const MIN_CLIENT_WIDTH: f32 = 920.0;
/// 最小客户区尺寸：与设计稿一致，再小内容会挤。
const MIN_CLIENT_HEIGHT: f32 = 640.0;

/// 一条可拖拽的边或角。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Edge {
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
    fn place(self, grip: Stateful<Div>, viewport: Size<Pixels>) -> Stateful<Div> {
        let (full_w, full_h) = (viewport.width, viewport.height);
        let edge = px(GRIP);
        let corner = px(CORNER);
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
pub(super) struct ResizeDrag {
    /// 正在拖哪条边 / 哪个角。
    edge: Edge,
    /// 按下时的鼠标屏幕坐标（物理像素）。
    cursor: (i32, i32),
    /// 按下时的窗口外框（物理像素）。
    frame: win_frame::WindowFrame,
    /// 设置窗原生句柄：跟随循环里只有句柄，拿不到 `&mut Window`。
    hwnd: isize,
    /// 按下时的缩放比（150% 屏就是 1.5），把最小客户区换成物理像素。
    scale: f32,
}

impl SettingsView {
    /// 按下边框热区：记下起点，然后开一个只活到松手的跟随循环。
    ///
    /// 为什么不用 `on_mouse_move`：gpui 只给「当前 hover 中的 hitbox」派发鼠标移动，
    /// 而拖边缘时窗口就在光标底下动、光标还会跑到客户区外，hover 一断事件就没了。
    /// 这里 16ms 直接读系统光标位置 + 左键状态，拖拽期间才跑，不影响空闲 CPU。
    pub(super) fn begin_resize(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        let (Ok(cursor), Ok(frame), Ok(hwnd)) = (
            win_frame::cursor_screen_pos(),
            win_frame::window_frame(window),
            win_frame::hwnd_of(window),
        ) else {
            return;
        };
        self.resize = Some(ResizeDrag {
            edge,
            cursor,
            frame,
            hwnd: hwnd.0 as isize,
            scale: window.scale_factor(),
        });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                // 先跟一步尺寸，再问左键；左键松了就收工。
                let keep_going = this.update(cx, |view, _cx| {
                    if view.resize.is_none() {
                        return false;
                    }
                    view.drag_resize();
                    win_frame::left_button_down()
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
            let _ = this.update(cx, |view, _cx| view.end_resize());
        })
        .detach();
    }

    /// 拖动中：按屏幕位移算新外框，对边钉死、最小尺寸夹紧，再一次写回窗口。
    pub(super) fn drag_resize(&mut self) {
        let Some((edge, start_cursor, start_frame, hwnd, scale)) = self
            .resize
            .as_ref()
            .map(|drag| (drag.edge, drag.cursor, drag.frame, drag.hwnd, drag.scale))
        else {
            return;
        };
        let Ok((cursor_x, cursor_y)) = win_frame::cursor_screen_pos() else {
            return;
        };
        let (dx, dy) = (cursor_x - start_cursor.0, cursor_y - start_cursor.1);
        // 光标没动就别发 SetWindowPos，省掉一次整窗重排。
        if dx == 0 && dy == 0 {
            return;
        }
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
        let min_width = (MIN_CLIENT_WIDTH * scale).round() as i32 + frame_width;
        let min_height = (MIN_CLIENT_HEIGHT * scale).round() as i32 + frame_height;
        let width = frame.width.max(min_width);
        let height = frame.height.max(min_height);
        // 拖左/上边缘时右/下边缘必须钉死，所以位置要按钉住的一侧重算。
        if edge.drags_left() {
            frame.x = start_frame.x + start_frame.width - width;
        }
        if edge.drags_top() {
            frame.y = start_frame.y + start_frame.height - height;
        }
        frame.width = width;
        frame.height = height;
        let _ = win_frame::apply_window_frame_raw(hwnd, frame);
    }

    /// 松手：结束这轮拖拽。
    pub(super) fn end_resize(&mut self) {
        self.resize = None;
    }
}

/// 生成 8 条热区元素；调用方把它们放在面板之后（z 序最上层）。
///
/// `viewport` 是当前客户区尺寸：热区位置靠它算，窗口改大小后重排会重新建一遍。
pub(super) fn grips(cx: &mut Context<SettingsView>, viewport: Size<Pixels>) -> Vec<Stateful<Div>> {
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
                        this.begin_resize(edge, window, cx);
                    }),
                );
            Edge::place(edge, grip, viewport)
        })
        .collect()
}
