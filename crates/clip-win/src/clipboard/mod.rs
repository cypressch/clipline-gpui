//! Windows 剪贴板的监听与写回入口。

mod cache;
pub(crate) use cache::{next_id, now_ms};
mod listener;
mod read;
mod selection;
pub(crate) mod source;
mod write;

pub use cache::{
    add_files, move_items_to_trash, record_copy, remove_item, remove_items, set_topped_many, toggle_pin,
    update_text, update_text_checked,
};
pub use listener::{set_clipboard_listening, start, start_backfill};
pub(crate) use selection::{paste_target, remember_target};
pub use selection::{submit_selection, summon_target};
pub use write::{copy_files, copy_image, copy_text};
