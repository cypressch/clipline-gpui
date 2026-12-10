//! 登记资源并写入内容寻址文件。

use std::path::Path;

use super::{Asset, AssetKind, NewAsset, mime_of, sha256_hex};
use crate::db::{Db, now_ms};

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

        let uid = crate::db::new_uid();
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
    pub(super) fn write_blob(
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
    pub(super) fn ext_of_rel_path(rel_path: &str) -> String {
        rel_path
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default()
    }
}
