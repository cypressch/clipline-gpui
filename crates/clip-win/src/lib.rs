//! Win32 平台集成层：窗口对齐、全局快捷键与钩子、单实例、托盘、OLE 拖拽与拖拽图像。
//!
//! 这一层只负责与系统打交道，业务状态通过参数或 crate 内公开接口传入。

pub mod app_icon;
pub mod open_apps;
pub mod autostart;
mod clipboard;
pub use clipboard::{
    add_files, copy_files, copy_image, copy_text, move_items_to_trash, record_copy, remove_item, remove_items,
    set_topped_many, start, start_backfill, submit_selection, summon_target,
    toggle_pin, update_text, update_text_checked, set_clipboard_listening,
};
pub mod clock;
pub mod drag_out;
pub mod esc_hook;
pub mod fonts;
mod ghost;
pub use ghost::Ghost as DragGhost;
mod hooks;
pub mod memory;
pub mod motion;
pub mod network;
pub mod rope;
pub mod timefmt;
pub use hooks::{Hooks, NotifyClass, PanEvent, register_hooks};
pub mod global_click;
pub mod hotkey;
pub mod hotkey_capture;
pub mod input_wake;
pub mod locale;
pub mod log_file;
pub mod manual_media;
pub mod shell_open;
pub mod single_instance;
pub mod tray;
pub mod update;
pub mod win_frame;
pub mod floating;
pub mod resize;
