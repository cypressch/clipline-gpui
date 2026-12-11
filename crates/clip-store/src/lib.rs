//! ClipLine 的本地数据层，不依赖应用或界面。

pub mod compress;
pub mod db;
pub mod history;
pub mod hooks;
pub mod maintenance;
pub mod paths;
pub mod repack;
pub mod settings;

mod item_file;
pub use item_file::item_file_invalid;

/// 图片解码缓存的默认预算（字节）。
pub const IMAGE_CACHE_BUDGET: usize = 12 * 1024 * 1024;
