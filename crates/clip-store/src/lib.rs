//! ClipLine 的本地数据层，不依赖应用或界面。

pub mod compress;
pub mod db;
pub mod history;
pub mod hooks;
pub mod maintenance;
pub mod paths;
pub mod privacy;
pub mod repack;
pub mod settings;

mod item_file;
pub use item_file::item_file_invalid;

/// 单份图片解码缓存的预算（字节）：绳窗卡片缩略图与独立预览窗各一份。
pub const IMAGE_CACHE_BUDGET: usize = 12 * 1024 * 1024;
/// 进程内图片解码缓存合计预算（两扇窗各 12 MB）。
pub const IMAGE_CACHE_TOTAL_BUDGET: usize = IMAGE_CACHE_BUDGET * 2;
