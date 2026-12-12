//! 图片 / 图标 / 缩略图：内容寻址落盘 + `asset` 元数据表。
//!
//! 表里不存二进制，只存相对路径与 sha256：
//! - 同一张图复制两次 = 同一个文件名，天然去重；
//! - 删卡片只减 `ref_count`，文件由后台 GC 收（P2）；
//! - 同步时按 sha256 判断对端缺不缺，缺了才传文件。

use sha2::{Digest, Sha256};

use super::Db;

/// 资源种类，取值与 `asset.kind` 对齐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// 来源应用图标。
    Icon = 0,
    /// 剪贴板图片原图。
    Image = 1,
    /// 卡片缩略图（宽 ≤300）。
    Thumb = 2,
}

impl AssetKind {
    /// 存表用的整数。
    pub fn code(self) -> i64 {
        self as i64
    }
}

/// 一条资源记录里调用方需要的那几个字段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// 同步标识。
    pub uid: String,
    /// 相对数据根目录的路径，如 `data/images/3f/<sha256>.png`。
    pub rel_path: String,
    /// 内容指纹（小写 hex）。
    pub sha256: String,
}

/// 计算内容指纹（小写 hex）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// 要登记的一份资源。
///
/// 平铺成字段而不是九个位置参数：多了压缩相关的三四个之后已经读不动了。
pub struct NewAsset<'a> {
    /// 资源种类。
    pub kind: AssetKind,
    /// 相对子目录，如 `data/images` / `data/icons`。
    pub bucket: &'a str,
    /// 文件字节。
    pub bytes: &'a [u8],
    /// 像素宽。
    pub width: u32,
    /// 像素高。
    pub height: u32,
    /// 落盘扩展名。
    pub ext: &'a str,
    /// `kept` / `lossless` / `lossy`（见 `storage::compress::Codec`）。
    pub codec: &'a str,
    /// 压缩前的字节数；没压就是 0。
    pub orig_bytes: u64,
    /// 压缩前的扩展名；没压就是空串。
    pub orig_ext: &'a str,
    /// 登记时的档案档位，记进 `repack_tier`，重压任务据此跳过。
    pub tier: &'a str,
}

/// 一张待重压的原图。
pub struct RepackRow {
    /// 资源 uid。
    pub uid: String,
    /// 相对路径。
    pub rel_path: String,
    /// 内容指纹。
    pub sha256: String,
    /// 当前扩展名。
    pub ext: String,
    /// 像素宽。
    pub width: u32,
    /// 像素高。
    pub height: u32,
}

/// 缩略图最大宽度：卡片只有一百多像素宽，300 足够 2 倍屏用。
pub const THUMB_WIDTH: u32 = 300;

/// 给一张原图生成缩略图，返回 (asset.uid, 相对路径)。原图不存在时返回 None。
///
/// 缩略图落盘在 `data/images/thumb/<前两位>/<sha256>.png`：内容寻址，
/// 换尺寸标准时内容变了、指纹跟着变，不会拿旧尺寸的图凑数。
pub fn make_thumbnail(
    db: &mut Db,
    root: &std::path::Path,
    image_uid: &str,
) -> Option<(String, String)> {
    make_thumbnail_at(&db.conn, root, image_uid)
}

/// 同 [`make_thumbnail`]，但只借连接：建卡事务里也要能补缩略图。
pub fn make_thumbnail_at(
    conn: &rusqlite::Connection,
    root: &std::path::Path,
    image_uid: &str,
) -> Option<(String, String)> {
    // 1) 找到原图文件
    let rel_path: String = conn
        .query_row(
            "SELECT rel_path FROM asset WHERE uid = ?1",
            [image_uid],
            |row| row.get::<_, String>(0),
        )
        .ok()?;
    let source = root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    let bytes = std::fs::read(&source).ok()?;

    // 2) 解码 + 等比缩放（宽度优先；已经比 300 窄就原样，不做放大）
    let image = image::load_from_memory(&bytes).ok()?;
    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return None;
    }
    let thumb = if width > THUMB_WIDTH {
        let scaled_height = (height as u64 * THUMB_WIDTH as u64 / width as u64).max(1) as u32;
        image.resize(
            THUMB_WIDTH,
            scaled_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let (thumb_width, thumb_height) = (thumb.width(), thumb.height());
    let mut png = std::io::Cursor::new(Vec::new());
    thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;

    // 3) 登记成资源（kind = 2），同一张缩略图只落一份
    let asset = Db::store_asset_at(
        conn,
        root,
        NewAsset {
            kind: AssetKind::Thumb,
            bucket: "data/images/thumb",
            bytes: &png.into_inner(),
            width: thumb_width,
            height: thumb_height,
            ext: "png",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "",
        },
    )?;
    Some((asset.uid, asset.rel_path))
}

/// 落盘路径 / 表里的 mime 按扩展名走（图片保留原格式，不再一律 PNG）。
fn mime_of(ext: &str) -> String {
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png".to_string(),
        "jpg" | "jpeg" => "image/jpeg".to_string(),
        "webp" => "image/webp".to_string(),
        "gif" => "image/gif".to_string(),
        "bmp" => "image/bmp".to_string(),
        "ico" => "image/x-icon".to_string(),
        other => format!("image/{other}"),
    }
}

mod put;
mod refs;
mod replace;
mod sweep;

#[cfg(test)]
mod tests;
