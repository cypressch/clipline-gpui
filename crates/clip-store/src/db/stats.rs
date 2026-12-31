//! 数据管理页的只读统计与整体清空。
//!
//! 统计一律走 `COUNT(*)`，不装载行：概览要的是数字，把 1w 条卡片读进内存只为数一遍
//! 会把首帧和常驻内存一起拖下去。目录大小单独扫（见 `storage::maintenance`）。
//!
//! 清空与重置共用 `wipe_all_items`：行删干净、文件按 asset 表逐条删，只留设置、分类、
//! 来源图标这些「不是剪贴板历史」的东西。

use std::path::Path;

use super::Db;

impl Db {
    /// 条目构成：`(存活, 收藏, 已分类, 等待回收)`。
    ///
    /// 「等待回收」= `deleted_at` 非空的软删行，界面上就叫这个名字，不再叫墓碑。
    pub fn overview_counts(&self) -> (usize, usize, usize, usize) {
        let one = |sql: &str| -> usize {
            self.conn
                .query_row(sql, [], |row| row.get::<_, i64>(0))
                .unwrap_or(0) as usize
        };
        (
            one("SELECT COUNT(*) FROM item WHERE deleted_at IS NULL"),
            one("SELECT COUNT(*) FROM item WHERE deleted_at IS NULL AND pinned = 1"),
            one("SELECT COUNT(*) FROM item WHERE deleted_at IS NULL AND category_id IS NOT NULL"),
            one("SELECT COUNT(*) FROM item WHERE deleted_at IS NOT NULL"),
        )
    }

    /// 类型分布：五类都返回（0 也返回），顺序固定，界面不用补空位。
    pub fn kind_counts(&self) -> [(i64, usize); 5] {
        let mut counts = [(0, 0usize), (1, 0), (2, 0), (3, 0), (4, 0)];
        for (slot, kind) in counts.iter_mut().enumerate() {
            let found: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM item WHERE deleted_at IS NULL AND kind = ?1",
                    [slot as i64],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            debug_assert_eq!(*kind, (slot as i64, 0));
            *kind = (slot as i64, found.max(0) as usize);
        }
        counts
    }

    /// 来源分布：`(应用名或空, 条数)`，降序。来源开关关掉时表里多半是空行，由调用方判断。
    pub fn source_counts(&self) -> Vec<(String, usize)> {
        let mut rows = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT COALESCE(s.name, ''), COUNT(*) FROM item i
             LEFT JOIN source_app s ON s.id = i.source_app_id
             WHERE i.deleted_at IS NULL
             GROUP BY i.source_app_id ORDER BY COUNT(*) DESC",
        ) else {
            return rows;
        };
        if let Ok(mapped) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
        }) {
            rows.extend(mapped.flatten());
        }
        rows
    }

    /// 分类分布：`(分类名, 条数)`，降序。
    pub fn category_tally(&self) -> Vec<(String, usize)> {
        let mut rows = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT c.name, COUNT(*) FROM item i
             JOIN category c ON c.id = i.category_id
             WHERE i.deleted_at IS NULL
             GROUP BY i.category_id ORDER BY COUNT(*) DESC",
        ) else {
            return rows;
        };
        if let Ok(mapped) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
        }) {
            rows.extend(mapped.flatten());
        }
        rows
    }

    /// 孤儿资源候选：没人引用也不会被删的 `(行数, 字节)`，只数不删。
    ///
    /// 判据与 `sweep_orphans` 完全一致，扫描结果才对得上清理结果。
    pub fn orphan_tally(&self) -> (usize, u64) {
        self.conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(bytes), 0) FROM asset a
                 WHERE deleted_at IS NULL AND ref_count <= 0
                   AND NOT EXISTS (SELECT 1 FROM item_image i
                                   WHERE i.image_uid = a.uid OR i.thumb_uid = a.uid)
                   AND NOT EXISTS (SELECT 1 FROM source_app s WHERE s.icon_uid = a.uid)
                   AND NOT EXISTS (SELECT 1 FROM item_source_icon i WHERE i.icon_uid = a.uid)",
                [],
                |row| Ok((row.get::<_, i64>(0)? as usize, row.get::<_, i64>(1)? as u64)),
            )
            .unwrap_or((0, 0))
    }

    /// 清空全部剪贴板历史：卡片、图片引用、文件路径、备注、资源行与磁盘文件。
    ///
    /// 返回 `(删掉的卡片数, 释放的文件字节)`。设置、分类、来源应用行（含图标）都留着。
    pub fn wipe_all_items(&mut self, root: &Path) -> rusqlite::Result<(usize, u64)> {
        let items = self.overview_counts().0 + self.overview_counts().3;
        // 先取文件清单再删行：删了行就不知道要删哪些文件了。
        let mut files: Vec<(String, String)> = Vec::new();
        if let Ok(mut statement) = self
            .conn
            .prepare("SELECT sha256, rel_path FROM asset WHERE deleted_at IS NULL")
        {
            if let Ok(mapped) = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                files.extend(mapped.flatten());
            }
        }
        let cleared = (|| -> rusqlite::Result<()> {
            let tx = self.conn.transaction()?;
            crate::db::sync_v2::cleanup::clear(&tx, true)?;
            if super::sync_records::has_legacy(&tx)? {
                tx.execute_batch("DELETE FROM sync_card_equivalent; DELETE FROM sync_card_alias;
                    DELETE FROM sync_change; DELETE FROM sync_cursor; DELETE FROM lan_scope_skip;
                    DELETE FROM lan_scope_state; DELETE FROM sync_conflict;")?;
            }
            tx.execute_batch(
                "DELETE FROM manual_card_identity; DELETE FROM item_source_icon; DELETE FROM item_image; DELETE FROM item_file; DELETE FROM item_note;
                 DELETE FROM item_top; DELETE FROM item; DELETE FROM asset;
                 UPDATE source_app SET icon_uid = NULL;
                 DELETE FROM sync_task; DELETE FROM sync_object; DELETE FROM sync_chunk;
                 DELETE FROM sync_log; UPDATE sync_device SET enabled = 0, last_sync = NULL WHERE kind = 'webdav';
                 UPDATE sync_device SET enabled = 0 WHERE kind <> 'webdav';
                 DELETE FROM meta WHERE key IN ('sync_journal_active', 'sync_pending_settings')
                    OR key GLOB 'local_trash:*';",
            )?;
            tx.commit()
        })();
        cleared?;
        let mut freed = 0u64;
        for (sha, rel_path) in files {
            // 同 sha 只落一份文件：删过一次就没第二个文件了，再查一次反着更省。
            if self.blob_in_use(&sha) {
                continue;
            }
            let path = root.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Ok(meta) = std::fs::metadata(&path) {
                freed += meta.len();
            }
            let _ = std::fs::remove_file(&path);
        }
        // 清掉本地同步缓存；普通资源目录仍由原有清理流程处理。
        for dir in ["images-v1", "objects-v1", "downloads-v1", "files-v1"] {
            let path = root.join("sync").join(dir);
            match std::fs::remove_dir_all(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error))),
            }
        }
        self.remove_empty_dirs(root);
        Ok((items, freed))
    }

    /// 删掉 `data/images` 下的空目录（清了历史之后只剩一堆空壳）。
    fn remove_empty_dirs(&self, root: &Path) {
        let images = root.join("data").join("images");
        if let Ok(entries) = images.read_dir() {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir()
                    && path
                        .read_dir()
                        .map(|mut dir| dir.next().is_none())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir(&path);
                }
            }
        }
    }

    /// 清掉全部分类（重置用）。
    pub fn clear_categories(&mut self) {
        let _ = self
            .conn
            .execute_batch("DELETE FROM category; UPDATE item SET category_id = NULL;");
    }

    /// 清掉全部来源应用（重置用）。
    pub fn clear_source_apps(&mut self) {
        let _ = self
            .conn
            .execute_batch("DELETE FROM item_source_icon; DELETE FROM source_app; UPDATE item SET source_app_id = NULL;");
    }

    /// 单测用：把所有存活行标成软删（同步没落地，生产路径不写 `deleted_at`）。
    #[cfg(test)]
    pub fn mark_deleted_for_test(&mut self) {
        let _ = self.conn.execute(
            "UPDATE item SET deleted_at = 1 WHERE deleted_at IS NULL",
            [],
        );
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;
    use crate::db::asset::{AssetKind, NewAsset};
    use clip_core::model::{ClipItem, Kind};

    /// 临时库根目录。
    fn temp_root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "clipline-stats-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// 插一条卡片（id 用毫秒级唯一值；插 0 会两张卡撞同一个主键）。
    fn put(db: &mut Db, kind: Kind, text: &str) -> u64 {
        let id = crate::db::now_ms() as u64 + rand_tail();
        let mut item = ClipItem::fresh(
            id,
            kind,
            text.to_string(),
            None,
            vec![],
            now_stamp(),
            None,
            None,
        );
        let _ = db.insert_item(&mut item, text);
        item.id
    }

    /// 进程内递增尾数，避开同毫秒碰撞。
    fn rand_tail() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        SEQ.fetch_add(1, Ordering::Relaxed)
    }

    /// 当前毫秒时间戳。
    fn now_stamp() -> i64 {
        crate::db::now_ms()
    }

    /// 构成与类型分布只数存活行；等待回收（软删行）由同步落地后才会出现，现在恒为 0。
    #[test]
    fn overview_splits_live_and_reclaimable() {
        let root = temp_root("overview");
        let mut db = Db::open_at(&root.join("t.sqlite3")).unwrap();
        put(&mut db, Kind::Text, "a");
        let gone = put(&mut db, Kind::Text, "b");
        db.delete_ids(&[gone]);
        let (live, pinned, categorized, tomb) = db.overview_counts();
        assert_eq!((live, pinned, categorized), (1, 0, 0), "硬删之后只剩一张卡");
        assert_eq!(tomb, 0, "本地删除是硬删，不造软删行");
        let counts = db.kind_counts();
        assert_eq!(counts[0], (0, 1), "文字类型一条存活");
        assert_eq!(counts[3], (3, 0), "没有图片也要返回 0");
        // 手工造一行软删：只有同步才会写 deleted_at，这里直接改库验证口径。
        db.mark_deleted_for_test();
        assert_eq!(db.overview_counts(), (0, 0, 0, 1), "存活归 0、等待回收 1");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 清空历史：卡片与文件都没了，分类留着，空目录收回。
    #[test]
    fn wipe_removes_items_and_files_but_keeps_categories() {
        let root = temp_root("wipe");
        let mut db = Db::open_at(&root.join("t.sqlite3")).unwrap();
        db.create_category("工作", 1).unwrap();
        put(&mut db, Kind::Text, "keep nothing");
        let asset = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: b"wipe-me",
                    width: 2,
                    height: 2,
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
        let (items, freed) = db.wipe_all_items(&root).unwrap();
        assert_eq!(items, 1);
        assert_eq!(freed, 7);
        assert!(!file.exists());
        assert_eq!(db.count_items(), 0);
        assert_eq!(db.categories().len(), 1, "分类要留着");
        let _ = std::fs::remove_dir_all(&root);
    }
}
