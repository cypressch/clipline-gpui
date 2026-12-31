//! 清理无人引用的数据库行及文件。

use std::path::Path;

use crate::db::Db;

impl Db {
    /// 清掉没人再引用的资源行与文件，返回（删行数、删文件数、释放字节）。
    ///
    /// 判据是硬检查而不是只看 `ref_count`：`ref_count = 0` 但还被 `item_image` 或
    /// `source_app` 引用的（含中途崩过留下的状态）一律留着。删文件前再看一次同内容的
    /// 存活行，还有行在用就不删。
    pub fn sweep_orphans(&mut self, root: &Path) -> (usize, usize, u64) {
        let mut candidates = Vec::new();
        let history = if crate::db::sync_records::has_legacy(&self.conn).unwrap_or(true) { "AND NOT EXISTS (SELECT 1 FROM sync_change WHERE entity = 'asset' AND uid = a.uid)" } else { "" };
        if let Ok(mut statement) = self.conn.prepare(
            &format!("SELECT uid, rel_path, sha256, bytes FROM asset a
             WHERE deleted_at IS NULL AND ref_count <= 0
               AND NOT EXISTS (SELECT 1 FROM item_image i
                               WHERE i.image_uid = a.uid OR i.thumb_uid = a.uid)
               AND NOT EXISTS (SELECT 1 FROM source_app s WHERE s.icon_uid = a.uid)
               AND NOT EXISTS (SELECT 1 FROM item_source_icon i WHERE i.icon_uid = a.uid)
               AND NOT EXISTS (SELECT 1 FROM sync_field_change WHERE entity = 'asset' AND uid = a.uid)
               {history}"),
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
    pub(super) fn sha_in_use(&self, sha: &str, rel_path: Option<&str>) -> bool {
        if !crate::db::sync_records::has_legacy(&self.conn).unwrap_or(true) {
            return self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM asset WHERE deleted_at IS NULL AND (sha256=?1 OR rel_path=?2))
                 OR EXISTS(SELECT 1 FROM item_source_icon i JOIN asset a ON a.uid=i.icon_uid
                    WHERE a.sha256=?1 OR a.rel_path=?2)
                 OR EXISTS(SELECT 1 FROM sync_field WHERE family='asset.body' AND json_extract(payload,'$.sha256')=?1)",
                rusqlite::params![sha, rel_path], |r| r.get(0)).unwrap_or(true);
        }
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM asset WHERE deleted_at IS NULL AND (sha256 = ?1 OR rel_path = ?2))
                    OR EXISTS(SELECT 1 FROM item_source_icon i JOIN asset a ON a.uid=i.icon_uid
                        WHERE a.sha256=?1 OR a.rel_path=?2)
                    OR EXISTS(SELECT 1 FROM sync_change WHERE entity = 'asset' AND op = 'put'
                        AND (json_extract(payload, '$.sha256') = ?1 OR json_extract(payload ->> '$.value', '$.sha256') = ?1))
                    OR EXISTS(SELECT 1 FROM sync_field WHERE family='asset.body'
                        AND json_extract(payload,'$.sha256')=?1)
                    OR EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'asset' AND resolved_at IS NULL
                        AND json_extract(COALESCE((remote_json ->> '$.payload') ->> '$.value', remote_json ->> '$.payload'), '$.sha256') = ?1)",
                rusqlite::params![sha, rel_path],
                |row| row.get(0),
            )
            .unwrap_or(true)
    }

    /// 删掉一份没人引用的文件（失败就算了，留个孤儿文件不影响正确性）。
    pub(super) fn remove_blob(&self, root: &Path, rel_path: &str) {
        let absolute = root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let _ = std::fs::remove_file(absolute);
    }
}
