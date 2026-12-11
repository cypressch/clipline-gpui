//! 把应用窗口连接到 Win32 屏幕刷新率查询。

use gpui_kit::Window;

/// 查询窗口所在屏幕的刷新率。
pub(crate) fn window_hz(window: &Window) -> Option<u32> {
    clip_win::win_frame::hwnd_of(window).ok().and_then(clip_win::motion::screen_hz)
}
