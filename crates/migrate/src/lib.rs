//! 旧版数据迁移（P-05）。
//!
//! 旧版（Tauri 版）把数据分在两处：
//! - 配置：%APPDATA%\com.clipline.app\settings.json，其中 data_dir 字段指向数据目录；
//! - 数据：data_dir（本机为 E:\ClipLine），含 data.json（顶层键 clips）与 images/。
//!
//! 迁移规则：
//! - 旧目录**只读**，绝不写入、不移动、不删除；
//! - 冲突策略由用户在提示窗里选：覆盖 / 跳过 / 合并（默认合并）；
//! - 导入成功或用户选「以后不再提示」后写 .migrate.json，避免每次启动都弹窗。

mod fs;
mod import;
pub mod legacy_json;
mod map;
mod plan;

use std::path::PathBuf;

pub use import::import;
pub use plan::{has_pending, mark_skipped, preview, prompt_skipped};

/// 导入冲突策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// 覆盖：同一条记录以旧数据为准，旧卡片排在前面。
    Overwrite,
    /// 跳过：只补充新目录没有的内容，重复内容一律不导入。
    Skip,
    /// 合并：新旧都保留、按内容去重（同一条旧记录只导一次），新数据优先（默认）。
    Merge,
}

impl Conflict {
    /// 给界面用的一句话说明。
    pub fn hint(self) -> &'static str {
        match self {
            Conflict::Overwrite => "覆盖：同一条记录以旧数据为准，旧卡片排在前面",
            Conflict::Skip => "跳过：只补充新目录没有的内容，重复内容不导入",
            Conflict::Merge => "合并：新旧卡片都保留，同一张卡只导一次，新数据优先",
        }
    }
}

/// 迁移结果统计。
#[derive(Default, Debug)]
pub struct Report {
    /// 是否写入了设置文件。
    pub settings_written: bool,
    /// 导入的卡片条数。
    pub items_added: u32,
    /// 因冲突或拿不到图片而跳过的条数。
    pub items_skipped: u32,
    /// 复制过来的图片张数。
    pub images_copied: u32,
}

/// 迁移预览信息，供提示窗展示。
#[derive(Debug)]
pub struct Preview {
    /// 旧数据目录（可能是 settings.json 里自定义的 data_dir）。
    pub data_dir: PathBuf,
    /// 旧卡片数量。
    pub clips: usize,
    /// 旧图片数量。
    pub images: usize,
    /// 旧配置是否存在。
    pub settings: bool,
}
