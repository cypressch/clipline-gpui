//! 数据模型：卡片 `ClipItem` 与类型 `Kind`。
//!
//! 放在 storage 层是因为「数据长什么样」属于数据层：数据库行、旧 JSON、界面都围着它转。
//! `clipboard` 仍然对外 `pub use` 这两个类型，其他模块的引用路径不用改。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 卡片类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// 普通文字。
    Text,
    /// 链接。
    Link,
    /// 颜色值。
    Color,
    /// 图片（落盘到 images/）。
    Image,
    /// 文件或文件夹列表。
    File,
}

impl Kind {
    /// 存库用的整数（与 `item.kind` 的 CHECK 约束对齐）。
    pub fn code(self) -> i64 {
        match self {
            Kind::Text => 0,
            Kind::Link => 1,
            Kind::Color => 2,
            Kind::Image => 3,
            Kind::File => 4,
        }
    }

    /// 从库里的整数还原类型；越界值一律当文字，绝不让一行坏数据把整张表读废。
    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Kind::Link,
            2 => Kind::Color,
            3 => Kind::Image,
            4 => Kind::File,
            _ => Kind::Text,
        }
    }

    /// 五个类型按库里的编码顺序列出（概览的类型分布按这个顺序排列）。
    pub fn all() -> [Kind; 5] {
        [Kind::Text, Kind::Link, Kind::Color, Kind::Image, Kind::File]
    }
}

/// 一个自定义分类（名字 + 预设色板序号 + 排序）。
///
/// 界面接线前先 `allow(dead_code)`（P3 设计稿确认后一起接）。
#[allow(dead_code)]
///
/// 颜色只存序号不存色值：色板由主题派生，换主题时分类颜色自动跟着走。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    /// 代理键 → `item.category_id`。
    pub id: i64,
    /// 同步标识。
    pub uid: String,
    /// 显示名。
    pub name: String,
    /// 预设色板序号（0 起）。
    pub color: i64,
    /// 排序（升序）。
    pub sort_order: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DavState {
    #[default]
    Pending,
    Confirmed,
    Attachment,
    Excluded,
    Conflict,
}

impl DavState {
    pub fn from_code(code: i64, conflict: bool) -> Self {
        if conflict { return Self::Conflict; }
        match code {
            1 => Self::Confirmed,
            2 => Self::Attachment,
            3 => Self::Excluded,
            4 => Self::Conflict,
            _ => Self::Pending,
        }
    }
}

/// 一条剪贴板记录。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClipItem {
    /// 唯一 id（毫秒时间戳 + 序号），也是数据库主键。
    pub id: u64,
    /// 同步标识；空串表示「还没入库」，入库时补一个。
    #[serde(default)]
    pub uid: String,
    /// 类型。
    pub kind: Kind,
    /// 列表用的文字：**最多 160 字**（库里就是 `preview` 列，不是全文）。
    ///
    /// P2 内存瘦身：内存里不再留全文，1w 条正文字段从约 10MB 降到约 1.6MB。
    /// 要用全文（复制 / 预览 / 编辑）一律走 `clipboard::full_text(id)` 按需取。
    pub text: String,
    /// 由本机隐私规则从原文派生，不进入同步或导出。
    #[serde(skip)]
    pub sensitive: bool,
    /// 由完整正文识别的 JSON 对象或数组，仅用于本机卡面。
    #[serde(skip)]
    pub json: bool,
    /// 去重指纹（`content_hash(kind, text)`），前端判重用，省一次全表比正文。
    #[serde(default)]
    pub content_hash: u64,
    /// 本机列表摘要：None 是非代码，空串是未知语言。正文协议不序列化此字段。
    #[serde(skip)]
    pub code_language: Option<String>,
    /// 图片卡：落盘后的 PNG 绝对路径（原图，预览与复制用）。
    pub image_path: Option<PathBuf>,
    /// 图片卡：缩略图（宽 ≤300）绝对路径；卡片渲染只读这张，省纹理内存。
    pub thumb_path: Option<PathBuf>,
    /// 图片卡：缩略图对应的 `asset.uid`（存在 `item_image` 侧表里）。
    #[serde(default)]
    pub thumb_uid: String,
    /// 图片卡：原图对应的 `asset.uid`（存在 `item_image` 侧表里，表里不存二进制）。
    #[serde(default)]
    pub image_uid: String,
    /// 文件卡：原始路径列表。
    pub files: Vec<PathBuf>,
    /// 文件卡：与 `files` 一一对应的「这一项是不是目录」。
    ///
    /// 来源是 `item_file.is_dir`（入库时 stat 一次），读回内存后渲染层不用再碰文件系统；
    /// 旧 JSON / 旧行没有这个字段时按空处理（全部当普通文件）。
    #[serde(default)]
    pub dir_flags: Vec<bool>,
    /// 记录时间（Unix 毫秒），用于保留期清理与排序。
    pub ts: i64,
    /// 是否收藏；收藏的卡片不参与保留期清理。
    #[serde(default)]
    pub pinned: bool,
    /// 独立于收藏的置顶顺序。
    #[serde(default)]
    pub topped_at: Option<i64>,
    /// 粘贴次数（复制回剪贴板时 +1）。
    #[serde(default)]
    pub paste_count: u64,
    /// 最后一次粘贴时间（Unix 毫秒）；None = 从未粘贴。
    #[serde(default)]
    pub last_pasted_at: Option<i64>,
    /// 来源应用名（进程名，去掉扩展名）；取不到时为空。
    /// 装载时由 `source_app_id` 查维表填好，渲染直接用。
    #[serde(default)]
    pub source: Option<String>,
    /// 来源应用的图标（PNG 绝对路径）；取不到时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_icon: Option<PathBuf>,
    /// 来源应用 → `source_app.id`；0 = 没有来源（含关掉「显示来源信息」）。
    #[serde(default)]
    pub source_app_id: i64,
    /// 分类 → `category.id`；None = 未分类（P3）。
    #[serde(default)]
    pub category_id: Option<i64>,
    /// 链接备注（只对链接卡有意义）；没有备注时不写入 JSON。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 从本机未裁决留档派生，不进入导出或同步载荷。
    #[serde(skip)]
    pub sync_conflict: bool,
    /// 当前卡片正文／图片版本是否有已登记 WebDAV 库的确认记录。
    pub dav_synced: bool,
    #[serde(skip)]
    pub dav_state: DavState,
    /// 文件卡中已登记、尚未落盘的附件数。
    #[serde(skip)]
    pub pending_files: usize,
}

impl ClipItem {
    /// 造一条「刚剪贴板来的」卡片：收藏 / 粘贴次数 / 同步标识都留空。
    pub fn fresh(
        id: u64,
        kind: Kind,
        text: String,
        image_path: Option<PathBuf>,
        files: Vec<PathBuf>,
        ts: i64,
        source: Option<String>,
        source_icon: Option<PathBuf>,
    ) -> Self {
        Self {
            id,
            uid: String::new(),
            kind,
            content_hash: content_hash(kind, &text),
            code_language: crate::code::detect_language(kind, &text),
            json: recognize_json(kind, &text).is_some(),
            text,
            sensitive: false,
            image_path,
            thumb_path: None,
            thumb_uid: String::new(),
            image_uid: String::new(),
            files,
            dir_flags: Vec::new(),
            ts,
            pinned: false,
            topped_at: None,
            paste_count: 0,
            last_pasted_at: None,
            source,
            source_icon,
            source_app_id: 0,
            category_id: None,
            note: None,
            sync_conflict: false,
            dav_synced: false,
            dav_state: DavState::Pending,
            pending_files: 0,
        }
    }

    /// 文件卡里有多少个目录（`dir_flags` 与 `files` 对齐，比 `files` 短的部分当普通文件）。
    pub fn dir_count(&self) -> usize {
        self.dir_flags.iter().filter(|is_dir| **is_dir).count()
    }

    /// 文件卡的第一项是不是目录（标题用「文件夹」而不是文件名）。
    pub fn first_is_dir(&self) -> bool {
        self.dir_flags.first().copied().unwrap_or(false)
    }
}

/// 去重指纹：对 `kind + '\0' + text` 做 FNV-1a 64 位哈希。
///
/// 用哈希而不是直接比正文，是为了让去重走 `(kind, content_hash)` 索引；
/// 偶然撞号最多是把一张卡当成重复置顶，不会丢内容（正文仍会整体比对）。
pub fn content_hash(kind: Kind, text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |byte: u8| {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    };
    feed(kind.code() as u8);
    feed(0);
    for byte in text.as_bytes() {
        feed(*byte);
    }
    hash
}

pub const MAX_JSON_BYTES: usize = 1024 * 1024;

pub fn recognize_json(kind: Kind, text: &str) -> Option<serde_json::Value> {
    if kind != Kind::Text || text.len() > MAX_JSON_BYTES {
        return None;
    }
    let text = text.trim();
    if !text.starts_with(['{', '[']) {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    (value.is_object() || value.is_array()).then_some(value)
}

/// 卡片列表用的摘要：正文前 `max` 个字，换行与连续空白压成单空格。
pub fn preview(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(max);
    let mut last_space = false;
    for ch in text.chars().take(max) {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out
}

#[cfg(test)]
mod model_tests {
    use super::*;

    /// 摘要要压空白、按字数截断，且不越界切字符。
    #[test]
    fn preview_collapses_whitespace() {
        assert_eq!(preview("a\n\n b\tc  ", 32), "a b c ");
        assert_eq!(preview("一二三四五", 3), "一二三");
        assert_eq!(preview("", 8), "");
    }

    /// 类型码往返，越界值回落文字。
    #[test]
    fn kind_code_roundtrip() {
        for kind in [Kind::Text, Kind::Link, Kind::Color, Kind::Image, Kind::File] {
            assert_eq!(Kind::from_code(kind.code()), kind);
        }
        assert_eq!(Kind::from_code(99), Kind::Text);
        assert_eq!(Kind::from_code(-1), Kind::Text);
    }

    /// 哈希：同内容同值、不同类型不同值、空文本也有稳定值。
    #[test]
    fn content_hash_is_stable() {
        assert_eq!(
            content_hash(Kind::Text, "abc"),
            content_hash(Kind::Text, "abc")
        );
        assert_ne!(
            content_hash(Kind::Text, "abc"),
            content_hash(Kind::Link, "abc")
        );
        assert_ne!(content_hash(Kind::Text, ""), content_hash(Kind::File, ""));
    }
}
