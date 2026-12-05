//! Win32 平台集成层：窗口对齐、全局快捷键与钩子、单实例、托盘、OLE 拖拽与拖拽图像。
//!
//! 这一层只负责与系统打交道，业务状态通过参数或 crate 内公开接口传入。

pub mod app_icon;
pub mod clock;
pub mod drag_out;
pub mod esc_hook;
pub mod fonts;
pub mod ghost;
pub mod global_click;
pub mod hotkey;
pub mod hotkey_capture;
pub mod log_file;
pub mod shell_open;
pub mod single_instance;
pub mod tray;
pub mod update;
pub mod win_frame;
