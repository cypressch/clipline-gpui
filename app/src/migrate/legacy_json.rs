//! 上一代 `data.json` 的定位与规模预览。
//!
//! 真正的解析与导入在 `migrate` 模块里（`read_old_data_file` / `preview_file` /
//! `import_file`），这里只做两件事：找候选位置、给提示窗一份 `Preview`。
//!
//! 旧文件顶层键是 `clips`，每条 id 是「毫秒-随机数」字符串，因此**不能**解成 `ClipItem`：
//! 早前就是按 `items` + `ClipItem` 解的，结果每一份都被解成 0 条（提示窗显示 0 张卡片，
//! 导入报「data.json 里没有卡片」），而同一条路在自动检测那边却是好的——那边用的是
//! `OldData` 结构。现在两边共用同一份解析。

use std::path::{Path, PathBuf};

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

/// 找出待导入的 `data.json`：便携目录优先，其次 %APPDATA% 的旧目录。
pub fn pending() -> Option<PathBuf> {
    let mut candidates = vec![clip_store::paths::data_dir().join("data.json")];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        candidates.push(
            PathBuf::from(appdata)
                .join("clipline.chenclub.top")
                .join("data.json"),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// 统计待导入内容（提示窗用）。
pub fn preview() -> Option<Preview> {
    pending().as_deref().and_then(preview_of)
}

/// 统计指定文件的内容（用户在提示窗里自己选了一份 data.json 时走这里）。
pub fn preview_of(path: &Path) -> Option<Preview> {
    crate::migrate::preview_file(path)
}
