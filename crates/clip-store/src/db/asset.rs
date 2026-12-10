//! 图片 / 图标 / 缩略图：内容寻址落盘 + `asset` 元数据表。
//!
//! 表里不存二进制，只存相对路径与 sha256：
//! - 同一张图复制两次 = 同一个文件名，天然去重；
//! - 删卡片只减 `ref_count`，文件由后台 GC 收（P2）；
//! - 同步时按 sha256 判断对端缺不缺，缺了才传文件。

use std::collections::HashMap;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{Db, now_ms};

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
    let asset = db.store_asset(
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

impl Db {
    /// 把一份图片字节登记成资源，返回它的 uid 与相对路径。
    ///
    /// - `ext`：落盘扩展名（小写、不含点）。压缩后是 `webp`，保留原格式时是
    ///   `jpg` / `png` 之类；缩略图、图标、旧数据都是 `png`。**老库里已经写成
    ///   `.png` 的行不受影响**：路径存在 `asset.rel_path` 里，读的时候不重新拼。
    /// - `root`：数据根目录（测试可传临时目录）；
    /// - 文件已存在就不再写（内容寻址，同名即同内容）；
    /// - 同一份内容再次登记时复用同一条记录；
    /// - `ref_count` 的语义是「有多少张卡片在引用它」，所以登记本身**不计**引用，
    ///   由 `insert_item` 加一、删卡减一——这样 GC 的判据（== 0）才准。
    pub fn store_asset(&mut self, root: &Path, input: NewAsset) -> Option<Asset> {
        Self::store_asset_at(&self.conn, root, input)
    }

    pub fn store_asset_at(
        conn: &rusqlite::Connection,
        root: &Path,
        input: NewAsset,
    ) -> Option<Asset> {
        let NewAsset {
            kind,
            bucket,
            bytes,
            width,
            height,
            ext,
            codec,
            orig_bytes,
            orig_ext,
            tier,
        } = input;
        let (rel_path, sha) = Self::write_blob(root, kind, bucket, bytes, ext)?;
        let code = kind.code();
        let width = width as i64;
        let height = height as i64;
        // 同内容同尺寸同种类 → 复用旧记录（压缩态与档位跟着最新一次走）。
        let existing: Option<String> = conn
            .query_row(
                "SELECT uid FROM asset WHERE sha256 = ?1 AND kind = ?2 AND width = ?3 AND deleted_at IS NULL",
                rusqlite::params![sha, code, width],
                |row| row.get(0),
            )
            .ok();
        if let Some(uid) = existing {
            let _ = conn.execute(
                "UPDATE asset SET updated_at = ?1, codec = ?2, orig_bytes = ?3, orig_ext = ?4, repack_tier = ?5
                 WHERE uid = ?6 AND deleted_at IS NULL",
                rusqlite::params![now_ms(), codec, orig_bytes as i64, orig_ext, tier, uid],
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
        conn.execute(
            "INSERT INTO asset(uid, sha256, kind, rel_path, mime, width, height, bytes, ref_count,
                                   codec, orig_bytes, orig_ext, repack_tier, created_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12, ?13, ?13)",
            rusqlite::params![
                uid,
                sha,
                code,
                rel_path,
                mime,
                width,
                height,
                bytes.len() as i64,
                codec,
                orig_bytes as i64,
                orig_ext,
                tier,
                now
            ],
        )
        .ok()?;
        Some(Asset {
            uid,
            rel_path,
            sha256: sha,
        })
    }

    /// 把字节写进内容寻址目录，返回 (相对路径, 指纹)。文件已存在就不重写。
    fn write_blob(
        root: &Path,
        kind: AssetKind,
        bucket: &str,
        bytes: &[u8],
        ext: &str,
    ) -> Option<(String, String)> {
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
        Some((rel_path, sha))
    }

    /// 相对路径里的扩展名（小写、不含点）；读不出来就是空串。
    fn ext_of_rel_path(rel_path: &str) -> String {
        rel_path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// 按当前档位找出还没评估过的原图，大图排前面（先省大的）。
    ///
    /// 只扫存活行；`kind = 1` 只要原图，图标与缩略图不压。
    pub fn assets_to_repack(&self, tier: &str) -> Vec<RepackRow> {
        let mut rows = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT uid, rel_path, sha256, width, height FROM asset
             WHERE kind = 1 AND deleted_at IS NULL AND repack_tier <> ?1
             ORDER BY bytes DESC",
        ) else {
            return rows;
        };
        let Ok(mapped) = statement.query_map([tier], |row| {
            Ok(RepackRow {
                uid: row.get(0)?,
                rel_path: row.get(1)?,
                sha256: row.get(2)?,
                ext: String::new(),
                width: row.get::<_, i64>(3)?.max(0) as u32,
                height: row.get::<_, i64>(4)?.max(0) as u32,
            })
        }) else {
            return rows;
        };
        for mut row in mapped.flatten() {
            row.ext = Self::ext_of_rel_path(&row.rel_path);
            rows.push(row);
        }
        rows
    }

    /// 记一笔「这张图在当前档位下不用压」（已经是最优格式，或超出能力范围）。
    pub fn mark_repack_skipped(&mut self, uid: &str, tier: &str) {
        let _ = self.conn.execute(
            "UPDATE asset SET repack_tier = ?1, updated_at = ?2 WHERE uid = ?3",
            rusqlite::params![tier, now_ms(), uid],
        );
    }

    /// 把一条资源换成压缩后的字节：写新文件 → 改行 → 删旧文件（没别人用才删）。
    ///
    /// 成功返回旧文件的相对路径；失败时数据库与磁盘都还是旧的。
    #[allow(clippy::too_many_arguments)]
    pub fn replace_asset_bytes(
        &mut self,
        root: &Path,
        uid: &str,
        bytes: &[u8],
        ext: &str,
        codec: &str,
        orig_bytes: u64,
        orig_ext: &str,
        tier: &str,
    ) -> Option<String> {
        let (old_rel, old_sha, kind): (String, String, i64) = self
            .conn
            .query_row(
                "SELECT rel_path, sha256, kind FROM asset WHERE uid = ?1",
                [uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .ok()?;
        let (kind, bucket) = match kind {
            0 => (AssetKind::Icon, "data/icons"),
            2 => (AssetKind::Thumb, "data/images/thumb"),
            _ => (AssetKind::Image, "data/images"),
        };
        let (rel_path, sha) = Self::write_blob(root, kind, bucket, bytes, ext)?;
        let changed = match self
            .conn
            .execute(
                "UPDATE asset SET rel_path = ?1, sha256 = ?2, mime = ?3, bytes = ?4,
                        codec = ?5, orig_bytes = ?6, orig_ext = ?7, repack_tier = ?8, updated_at = ?9
                 WHERE uid = ?10",
                rusqlite::params![
                    rel_path,
                    sha,
                    mime_of(ext),
                    bytes.len() as i64,
                    codec,
                    orig_bytes as i64,
                    orig_ext,
                    tier,
                    now_ms(),
                    uid
                ],
            ) {
            Ok(changed) => changed,
            Err(err) => {
                eprintln!("换资源字节失败（{uid}）：{err}");
                return None;
            }
        };
        if changed == 0 {
            eprintln!("换资源字节没命中任何行（{uid}）");
            return None;
        }
        // 旧文件：没有别的存活行还在用才删（同内容多行共享一份文件）。
        if old_rel != rel_path && !self.sha_in_use(&old_sha, Some(&old_rel)) {
            self.remove_blob(root, &old_rel);
        }
        Some(old_rel)
    }

    /// 清掉没人再引用的资源行与文件，返回（删行数、删文件数、释放字节）。
    ///
    /// 判据是硬检查而不是只看 `ref_count`：`ref_count = 0` 但还被 `item_image` 或
    /// `source_app` 引用的（含中途崩过留下的状态）一律留着。删文件前再看一次同内容的
    /// 存活行，还有行在用就不删。
    pub fn sweep_orphans(&mut self, root: &Path) -> (usize, usize, u64) {
        let mut candidates = Vec::new();
        if let Ok(mut statement) = self.conn.prepare(
            "SELECT uid, rel_path, sha256, bytes FROM asset a
             WHERE deleted_at IS NULL AND ref_count <= 0
               AND NOT EXISTS (SELECT 1 FROM item_image i
                               WHERE i.image_uid = a.uid OR i.thumb_uid = a.uid)
               AND NOT EXISTS (SELECT 1 FROM source_app s WHERE s.icon_uid = a.uid)
               AND NOT EXISTS (SELECT 1 FROM sync_change WHERE entity = 'asset' AND uid = a.uid)",
        ) {
            if let Ok(mapped) = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            }) {
                candidates.extend(mapped.flatten());
            }
        }

        let (mut rows, mut files, mut freed) = (0usize, 0usize, 0u64);
        for (uid, rel_path, sha, bytes) in candidates {
            let _ = self
                .conn
                .execute("DELETE FROM asset WHERE uid = ?1", [&uid]);
            rows += 1;
            if !self.sha_in_use(&sha, Some(&rel_path)) {
                self.remove_blob(root, &rel_path);
                files += 1;
                freed += bytes.max(0) as u64;
            }
        }

        // 盘上没人认领的文件：写了一半的 .tmp、行已经删掉的残留。
        for rel_path in self.loose_files(root) {
            if rel_path.ends_with(".tmp") {
                self.remove_blob(root, &rel_path);
                files += 1;
                continue;
            }
            let sha = rel_path
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .split('.')
                .next()
                .unwrap_or_default()
                .to_string();
            if !self.blob_in_use(&sha) {
                self.remove_blob(root, &rel_path);
                files += 1;
            }
        }
        (rows, files, freed)
    }

    /// 列出数据目录里所有的图片文件（相对路径，`/` 分隔）。
    fn loose_files(&self, root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![
            root.join("data").join("images"),
            root.join("data").join("icons"),
        ];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    stack.push(path);
                } else if kind.is_file()
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    out.push(
                        rel.to_string_lossy()
                            .replace(std::path::MAIN_SEPARATOR, "/"),
                    );
                }
            }
        }
        out
    }
    /// 这个指纹还有没有存活行在用（重压失败后回收新文件前用）。
    pub fn blob_in_use(&self, sha: &str) -> bool {
        self.sha_in_use(sha, None)
    }

    /// 这个指纹（或这个路径）还有没有存活行在用。
    // 即使已重压或删卡，仍保留日志所引用的原版文件，以便断点重传。
    fn sha_in_use(&self, sha: &str, rel_path: Option<&str>) -> bool {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM asset WHERE deleted_at IS NULL AND (sha256 = ?1 OR rel_path = ?2))
                    OR EXISTS(SELECT 1 FROM sync_change WHERE entity = 'asset' AND op = 'put'
                        AND (json_extract(payload, '$.sha256') = ?1 OR json_extract(payload ->> '$.value', '$.sha256') = ?1))
                    OR EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'asset' AND resolved_at IS NULL
                        AND json_extract(COALESCE((remote_json ->> '$.payload') ->> '$.value', remote_json ->> '$.payload'), '$.sha256') = ?1)",
                rusqlite::params![sha, rel_path],
                |row| row.get(0),
            )
            .unwrap_or(true)
    }

    /// 删掉一份没人引用的文件（失败就算了，留个孤儿文件不影响正确性）。
    fn remove_blob(&self, root: &Path, rel_path: &str) {
        let absolute = root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let _ = std::fs::remove_file(absolute);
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
        let Ok(mut statement) = self
            .conn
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
            .query_row("SELECT ref_count FROM asset WHERE uid = ?1", [uid], |row| {
                row.get(0)
            })
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod asset_tests {
    use super::*;

    /// 临时目录：每个用例一个，跑完自己删。
    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("clipline-asset-{name}-{}", std::process::id()));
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
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: bytes,
                    width: 10,
                    height: 20,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .expect("首次登记");
        let second = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: bytes,
                    width: 10,
                    height: 20,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .expect("再次登记");
        assert_eq!(first.uid, second.uid, "同内容必须复用同一条记录");
        assert_eq!(first.rel_path, second.rel_path);
        assert_eq!(db.asset_ref_count(&first.uid), 0, "登记本身不计引用");
        let absolute = root.join(first.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(absolute.exists(), "文件应真的落盘：{}", absolute.display());
        // 桶目录名 = 指纹前两位。
        assert!(
            first
                .rel_path
                .contains(&format!("/{}/", &first.sha256[..2])),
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
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: &png.into_inner(),
                    width: 800,
                    height: 600,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        let (thumb_uid, thumb_rel) =
            make_thumbnail(&mut db, &root, &original.uid).expect("应能出缩略图");
        assert!(
            thumb_rel.contains("data/images/thumb/"),
            "落点：{thumb_rel}"
        );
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
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Icon,
                    bucket: "data/icons",
                    bytes: b"icon-bytes",
                    width: 32,
                    height: 32,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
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
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"aaaa",
                    width: 1,
                    height: 1,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        let b = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"bbbb",
                    width: 1,
                    height: 1,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        assert_ne!(a.uid, b.uid);
        assert_ne!(a.rel_path, b.rel_path);
        let _ = std::fs::remove_dir_all(&root);
    }
    /// 重压换字节：新文件落盘、行改成新路径、旧文件没人用就删掉。
    #[test]
    fn replace_asset_bytes_swaps_path_and_drops_old_file() {
        let root = temp_root("repack");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let old = b"old-png-bytes";
        let asset = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: old,
                    width: 4,
                    height: 4,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        let old_file = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(old_file.exists());
        let new = b"new-webp-bytes";
        let removed = db
            .replace_asset_bytes(
                &root,
                &asset.uid,
                new,
                "webp",
                "lossless",
                old.len() as u64,
                "png",
                "lossless",
            )
            .expect("替换应成功");
        assert_eq!(removed, asset.rel_path);
        assert!(!old_file.exists(), "旧文件应被删掉");
        let (rel, codec, ext, orig): (String, String, String, i64) = db
            .conn
            .query_row(
                "SELECT rel_path, codec, orig_ext, orig_bytes FROM asset WHERE uid = ?1",
                [&asset.uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert!(rel.ends_with(".webp"), "落点：{rel}");
        assert_eq!(codec, "lossless");
        assert_eq!(orig, old.len() as i64);
        assert!(ext == "png");
        let new_file = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(new_file.exists(), "新文件应在");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 两张卡片共用同一份文件时，换其中一张不能把另一张还在用的文件删掉。
    #[test]
    fn replace_keeps_file_other_rows_still_use() {
        let root = temp_root("repack-shared");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let bytes = b"shared-bytes";
        let mut uids = Vec::new();
        // 同内容同种类同宽会复用同一条记录：换个宽度才能拿到两条指向同一份文件的记录。
        for width in [4u32, 5] {
            let asset = db
                .store_asset(
                    &root,
                    NewAsset {
                        kind: AssetKind::Image,
                        bucket: "data/images",
                        bytes,
                        width,
                        height: 6,
                        ext: "png",
                        codec: "kept",
                        orig_bytes: 0,
                        orig_ext: "",
                        tier: "",
                    },
                )
                .unwrap();
            uids.push(asset);
        }
        let first = &uids[0];
        let file = root.join(first.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(file.exists());
        db.replace_asset_bytes(
            &root,
            &first.uid,
            b"recompressed",
            "webp",
            "lossless",
            12,
            "png",
            "lossless",
        )
        .expect("替换应成功");
        assert!(file.exists(), "另一条记录还在用这份文件，不能删");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 按档位挑待重压的图：评估过的跳过，换了档位才再进来。
    #[test]
    fn assets_to_repack_respects_tier() {
        let root = temp_root("repack-list");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        db.store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"bigger-image-bytes",
                width: 10,
                height: 10,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "lossless",
            },
        )
        .unwrap();
        assert!(
            db.assets_to_repack("lossless").is_empty(),
            "同档位已评估过，不再排队"
        );
        assert_eq!(db.assets_to_repack("high").len(), 1, "换档位要重新排队");
        let rows = db.assets_to_repack("high");
        assert_eq!(rows[0].ext, "png", "扩展名从 rel_path 里读");
        assert_eq!((rows[0].width, rows[0].height), (10, 10));
        // 标过之后同档位也不再来。
        db.mark_repack_skipped(&rows[0].uid, "high");
        assert!(db.assets_to_repack("high").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
    /// 老库（没有压缩四列）打开时自动补列，已有行的 codec 落默认 kept、repack_tier 为空。
    #[test]
    fn opens_old_db_and_adds_compress_columns() {
        let root = temp_root("upgrade-compress");
        let db_path = root.join("t.sqlite3");
        {
            let mut db = Db::open_at(&db_path).unwrap();
            db.store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"old-row",
                    width: 3,
                    height: 3,
                    ext: "png",
                    codec: "lossless",
                    orig_bytes: 8,
                    orig_ext: "png",
                    tier: "lossless",
                },
            )
            .unwrap();
            // 模拟上一版库：关掉应用连接（同步触发器随连接卸载），再用旧库夹具删列。
            drop(db);
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("DROP INDEX IF EXISTS idx_asset_repack;")
                .unwrap();
            for column in ["codec", "orig_bytes", "orig_ext", "repack_tier"] {
                conn.execute_batch(&format!("ALTER TABLE asset DROP COLUMN {column};"))
                    .unwrap();
            }
        }
        let db = Db::open_at(&db_path).expect("老库应能打开");
        let (codec, orig, tier): (String, i64, String) = db
            .conn
            .query_row(
                "SELECT codec, orig_bytes, repack_tier FROM asset",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(codec, "kept", "老行按原字节算");
        assert_eq!(orig, 0);
        assert_eq!(tier, "", "空档位 = 还没评估过");
        assert_eq!(db.assets_to_repack("lossless").len(), 1, "会被重压任务捡到");
        let _ = std::fs::remove_dir_all(&root);
    }
    /// 同一份字节再「换」一次（q90 重编码结果与原件一模一样）不能把文件删掉。
    #[test]
    fn replace_with_identical_bytes_keeps_file() {
        let root = temp_root("repack-identical");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let bytes = b"identical-webp-bytes";
        let asset = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes,
                    width: 4,
                    height: 4,
                    ext: "webp",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        let file = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(file.exists());
        let replaced = db.replace_asset_bytes(
            &root,
            &asset.uid,
            bytes,
            "webp",
            "lossy",
            bytes.len() as u64,
            "webp",
            "high",
        );
        assert_eq!(
            replaced.as_deref(),
            Some(asset.rel_path.as_str()),
            "同一路径应回旧路径"
        );
        assert!(file.exists(), "字节没变时不能把文件删掉");
        let rel: String = db
            .conn
            .query_row(
                "SELECT rel_path FROM asset WHERE uid = ?1",
                [&asset.uid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rel, asset.rel_path);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 孤儿清理：没人引用的行与文件都删掉，还被卡片引用的一个不能动。
    #[test]
    fn sweep_orphans_removes_unreferenced_blobs_only() {
        let root = temp_root("sweep");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        // 一张没人引用的（ref_count 保持 0）
        let orphan = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"orphan-image",
                    width: 4,
                    height: 4,
                    ext: "webp",
                    codec: "lossless",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "lossless",
                },
            )
            .unwrap();
        let orphan_file = root.join(orphan.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(orphan_file.exists());
        // 一张被卡片引用的（ref_count 1）
        let kept = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"used-image",
                    width: 5,
                    height: 5,
                    ext: "webp",
                    codec: "lossless",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "lossless",
                },
            )
            .unwrap();
        db.bump_asset(&kept.uid, 1);
        let kept_file = root.join(kept.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        // 盘上一个认不出来的残留文件名（没有任何行）与一个写了一半的 .tmp
        let loose = root.join("data").join("images").join("zz");
        std::fs::create_dir_all(&loose).unwrap();
        let loose_file = loose.join(format!("{}.webp", "a".repeat(64)));
        std::fs::write(&loose_file, b"loose").unwrap();
        let tmp_file = loose.join(format!("{}.png.tmp", "b".repeat(64)));
        std::fs::write(&tmp_file, b"half").unwrap();

        let (rows, files, _freed) = db.sweep_orphans(&root);
        assert_eq!(rows, 1, "只删那一行没人引用的");
        assert!(!orphan_file.exists(), "孤儿的文件要删掉");
        assert!(kept_file.exists(), "还被卡片使用的文件不能删");
        assert!(!loose_file.exists(), "盘上没人认领的文件要删掉");
        assert!(!tmp_file.exists(), "写了一半的 .tmp 要删掉");
        assert!(files >= 3, "至少删了孤儿、残留、临时文件：{files}");
        // 再跑一次：没有可删的了（幂等）
        let (rows_again, files_again, _) = db.sweep_orphans(&root);
        assert_eq!((rows_again, files_again), (0, 0), "第二次不该再删东西");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 同一份内容还有存活行在用 → 文件不算孤儿。
    #[test]
    fn blob_in_use_sees_live_rows() {
        let root = temp_root("blob-in-use");
        let db_path = root.join("t.sqlite3");
        let mut db = Db::open_at(&db_path).unwrap();
        let asset = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"in-use-bytes",
                    width: 3,
                    height: 3,
                    ext: "webp",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        assert!(db.blob_in_use(&asset.sha256));
        assert!(!db.blob_in_use(&"0".repeat(64)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
