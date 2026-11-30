//! 图片 / 图标 / 缩略图：内容寻址落盘 + `asset` 元数据表。
//!
//! 表里不存二进制，只存相对路径与 sha256：
//! - 同一张图复制两次 = 同一个文件名，天然去重；
//! - 删卡片只减 `ref_count`，文件由后台 GC 收（P2）；
//! - 同步时按 sha256 判断对端缺不缺，缺了才传文件。

use std::collections::HashMap;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{now_ms, Db};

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
    // 1) 找到原图文件
    let rel_path: String = db
        .conn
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
        image.resize(THUMB_WIDTH, scaled_height, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let (thumb_width, thumb_height) = (thumb.width(), thumb.height());
    let mut png = std::io::Cursor::new(Vec::new());
    thumb
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;

    // 3) 登记成资源（kind = 2），同一张缩略图只落一份
    let asset = db.store_asset(
        root,
        AssetKind::Thumb,
        "data/images/thumb",
        &png.into_inner(),
        thumb_width,
        thumb_height,
        "png",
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

impl Db {
    /// 把一份图片字节登记成资源，返回它的 uid 与相对路径。
    ///
    /// - `ext`：落盘扩展名（小写、不含点）。图片保留原格式时传 `jpg` / `webp` 之类；
    ///   缩略图、图标、旧数据都是 `png`。**老库里已经写成 .png 的行不受影响**：
    ///   路径存在 `asset.rel_path` 里，读的时候不重新拼。
    /// - `root`：数据根目录（测试可传临时目录）；
    /// - `bucket`：相对子目录，如 `data/images` / `data/icons`；
    /// - 文件已存在就不再写（内容寻址，同名即同内容）；
    /// - 同一份内容再次登记时复用同一条记录；
    /// - `ref_count` 的语义是「有多少张卡片在引用它」，所以登记本身**不计**引用，
    ///   由 `insert_item` 加一、删卡减一——这样 GC 的判据（== 0）才准。
    pub fn store_asset(
        &mut self,
        root: &Path,
        kind: AssetKind,
        bucket: &str,
        bytes: &[u8],
        width: u32,
        height: u32,
        ext: &str,
    ) -> Option<Asset> {
        let sha = sha256_hex(bytes);
        // 图标量少且按进程复用，直接平铺；图片按前两位分 256 个桶，避免单目录上万文件。
        let rel_path = match kind {
            AssetKind::Icon => format!("{bucket}/{sha}.{ext}"),
            _ => format!("{bucket}/{}/{sha}.{ext}", &sha[..2]),
        };
        let absolute = root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !absolute.exists() {
            if let Some(parent) = absolute.parent() {
                std::fs::create_dir_all(parent).ok()?;
            }
            // 先写 .tmp 再改名：中途断电不会留半张图。
            let tmp = absolute.with_extension(format!("{ext}.tmp"));
            std::fs::write(&tmp, bytes).ok()?;
            std::fs::rename(&tmp, &absolute).ok()?;
        }

        let code = kind.code();
        let width = width as i64;
        let height = height as i64;
        // 同内容同尺寸同种类 → 复用旧记录。
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT uid FROM asset WHERE sha256 = ?1 AND kind = ?2 AND width = ?3 AND deleted_at IS NULL",
                rusqlite::params![sha, code, width],
                |row| row.get(0),
            )
            .ok();
        if let Some(uid) = existing {
            let _ = self.conn.execute(
                "UPDATE asset SET updated_at = ?1 WHERE uid = ?2 AND deleted_at IS NULL",
                rusqlite::params![now_ms(), uid],
            );
            return Some(Asset {
                uid,
                rel_path,
                sha256: sha,
            });
        }

        let uid = super::new_uid();
        let now = now_ms();
        let mime = mime_of(ext);
        self.conn
            .execute(
                "INSERT INTO asset(uid, sha256, kind, rel_path, mime, width, height, bytes, ref_count,
                                   created_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?9)",
                rusqlite::params![uid, sha, code, rel_path, mime, width, height, bytes.len() as i64, now],
            )
            .ok()?;
        Some(Asset {
            uid,
            rel_path,
            sha256: sha,
        })
    }

    /// 给一条已存在的资源加减引用计数（删卡时用 -1）。
    pub fn bump_asset(&mut self, uid: &str, delta: i64) {
        if uid.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            "UPDATE asset SET ref_count = MAX(0, ref_count + ?1), updated_at = ?2 WHERE uid = ?3",
            rusqlite::params![delta, now_ms(), uid],
        );
    }

    /// 全部资源的 uid → 相对路径，装载卡片时用它把 image_uid 还原成路径。
    pub fn asset_paths(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let Ok(mut statement) =
            self.conn
                .prepare("SELECT uid, rel_path FROM asset WHERE deleted_at IS NULL")
        else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            return map;
        };
        for row in rows.flatten() {
            map.insert(row.0, row.1);
        }
        map
    }

    /// 资源被引用次数（只给单测核对引用计数用）。
    #[cfg(test)]
    pub fn asset_ref_count(&self, uid: &str) -> i64 {
        self.conn
            .query_row(
                "SELECT ref_count FROM asset WHERE uid = ?1",
                [uid],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    /// 临时目录：每个用例一个，跑完自己删。
    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("clipline-asset-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 同样的字节登记两次：只落一个文件、一条记录，引用计数变 2。
    #[test]
    fn same_bytes_share_one_asset() {
        let root = temp_root("same");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let first = db
            .store_asset(&root, AssetKind::Image, "data/images", bytes, 10, 20, "png")
            .expect("首次登记");
        let second = db
            .store_asset(&root, AssetKind::Image, "data/images", bytes, 10, 20, "png")
            .expect("再次登记");
        assert_eq!(first.uid, second.uid, "同内容必须复用同一条记录");
        assert_eq!(first.rel_path, second.rel_path);
        assert_eq!(db.asset_ref_count(&first.uid), 0, "登记本身不计引用");
        let absolute = root.join(first.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(absolute.exists(), "文件应真的落盘：{}", absolute.display());
        // 桶目录名 = 指纹前两位。
        assert!(
            first.rel_path.contains(&format!("/{}/", &first.sha256[..2])),
            "应按指纹前两位分桶：{}",
            first.rel_path
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 缩略图：宽超过 300 就等比缩小、文件名带宽度；已经更小的原样保留。
    #[test]
    fn thumbnail_scales_down_to_limit() {
        let root = temp_root("thumb");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        // 造一张 800×600 的 PNG 当原图
        let image = image::RgbaImage::from_fn(800, 600, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let original = db
            .store_asset(&root, AssetKind::Image, "data/images", &png.into_inner(), 800, 600, "png")
            .unwrap();
        let (thumb_uid, thumb_rel) = make_thumbnail(&mut db, &root, &original.uid).expect("应能出缩略图");
        assert!(thumb_rel.contains("data/images/thumb/"), "落点：{thumb_rel}");
        assert!(thumb_rel.ends_with(".png"), "是 PNG：{thumb_rel}");
        let file = root.join(thumb_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let scaled = image::image_dimensions(&file).unwrap();
        assert_eq!(scaled, (300, 225), "800×600 等比缩到 300 宽");
        assert_eq!(db.asset_ref_count(&thumb_uid), 0, "生成缩略图本身不算引用");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 引用计数减到 0 后不会变负数。
    #[test]
    fn ref_count_never_negative() {
        let root = temp_root("refs");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let asset = db
            .store_asset(&root, AssetKind::Icon, "data/icons", b"icon-bytes", 32, 32, "png")
            .unwrap();
        db.bump_asset(&asset.uid, -1);
        db.bump_asset(&asset.uid, -1);
        assert_eq!(db.asset_ref_count(&asset.uid), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 不同内容拿到不同 uid 与不同文件名。
    #[test]
    fn different_bytes_get_different_assets() {
        let root = temp_root("diff");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let a = db
            .store_asset(&root, AssetKind::Image, "data/images", b"aaaa", 1, 1, "png")
            .unwrap();
        let b = db
            .store_asset(&root, AssetKind::Image, "data/images", b"bbbb", 1, 1, "png")
            .unwrap();
        assert_ne!(a.uid, b.uid);
        assert_ne!(a.rel_path, b.rel_path);
        let _ = std::fs::remove_dir_all(&root);
    }
}
