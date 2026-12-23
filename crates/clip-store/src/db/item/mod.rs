//! `item` / `item_file` / `item_note` 三张表的读写。
//!
//! 一次剪贴板事件只写一行（外加文件卡的多行路径），不做全库重写；
//! 去重靠 `(kind, content_hash)` 索引，保留期与上限都是「先查要删的 id，再按 id 删」，
//! 这样内存列表才能同步减掉被清掉的卡片。

/// 列表摘要保留的字符数：卡片最多显示 24 字，留 160 足够覆盖预览标题。
pub const PREVIEW_CHARS: usize = 160;

mod crud;
#[cfg(test)]
mod note;
mod query;
mod retention;
mod search;
mod top;
pub(super) mod trash;
pub use trash::TrashCard;

#[cfg(test)]
mod tests;
