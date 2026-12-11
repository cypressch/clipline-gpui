//! 上一代 `data.json` 的规模预览。

use std::path::PathBuf;

pub use super::plan::{preview_file as preview_of, preview_legacy_json as preview};

/// 一个待迁移的 JSON 源。
#[derive(Clone, Debug)]
pub struct Preview {
    /// 源文件路径（`data.json`）。
    pub path: PathBuf,
    /// 卡片条数。
    pub clips: usize,
    /// 能数到的图片文件数（旧 `images/` 目录）。
    pub images: usize,
}
