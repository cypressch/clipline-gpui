//! 晾衣绳和独立窗口共用的预览数据与通知分类。

use std::path::PathBuf;

pub enum NotifyClass {
    Result,
    Warning,
    Error,
}

/// 打开预览要的信息：图片路径 + 卡片上那几项元数据。
pub struct PreviewTarget {
    /// 要显示的图片文件（落盘路径或原始文件路径）。
    pub path: PathBuf,
    /// 卡片正文里的名字（`item.text`，例如 `xxx.jpg`）；空时回退成文件名。
    pub name: String,
    /// 来源应用名。
    pub source: Option<String>,
    /// 最近复制时间（Unix 毫秒）。
    pub ts: i64,
    /// 粘贴次数。
    pub paste_count: u64,
}

impl PreviewTarget {
    /// 图片卡（`Kind::Image`）：路径取落盘原图，名字取 `item.text`。
    pub fn of_item(item: &clip_core::model::ClipItem) -> Option<Self> {
        let path = item.image_path.clone()?;
        Some(Self {
            path,
            name: item.text.clone(),
            source: item.source.clone(),
            ts: item.ts,
            paste_count: item.paste_count,
        })
    }

    /// 多图网格里的某一格：路径是原始文件，名字取文件自己的。
    pub fn of_cell(item: &clip_core::model::ClipItem, path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        Self {
            path,
            name,
            source: item.source.clone(),
            ts: item.ts,
            paste_count: item.paste_count,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SyncTab {
    Lan,
    Dav,
}
