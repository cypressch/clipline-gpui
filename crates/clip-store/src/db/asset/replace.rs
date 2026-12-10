//! 查找重压候选并替换原图字节。

use std::path::Path;

use super::{AssetKind, RepackRow, mime_of};
use crate::db::{Db, now_ms};

impl Db {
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
}
