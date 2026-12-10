//! 来源应用维表：`source_app`。
//!
//! 实测 208 张卡只有 22 种来源，所以来源不是卡片属性，是「程序」属性：
//! - 卡片只存 `item.source_app_id`（8 字节整数，关掉显示开关时一直是 NULL）；
//! - 图标挂在应用行上，`asset.ref_count` 的语义变成「被几个应用引用」，
//!   不再随卡片数量增长（以前 18 次引用 → 现在 8 条应用各一次）；
//! - 改名/换图标改一行，不用回填上万张卡；将来按来源筛选/统计也走这张几十行的表。

use std::collections::HashMap;

use super::{Db, new_uid, now_ms};

impl Db {
    /// 按名字 upsert 一个来源应用，返回代理键（空名字返回 None）。
    ///
    /// 本机重新抽取的图标可以替换旧图；远端图标只补空缺。
    pub fn source_app_upsert(&mut self, name: &str, icon_uid: &str) -> Option<i64> {
        Self::source_app_upsert_at(&self.conn, name, icon_uid, true)
    }

    pub fn source_app_upsert_at(
        conn: &rusqlite::Connection,
        name: &str,
        icon_uid: &str,
        local: bool,
    ) -> Option<i64> {
        let bump = |uid: &str, delta: i64| {
            let _ = conn.execute(
                "UPDATE asset SET ref_count = MAX(0, ref_count + ?2) WHERE uid = ?1",
                rusqlite::params![uid, delta],
            );
        };
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let now = now_ms();
        let existing: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT id, icon_uid FROM source_app WHERE name = ?1 AND deleted_at IS NULL",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        if let Some((id, icon)) = existing {
            if !icon_uid.is_empty()
                && (icon.is_none() || (local && icon.as_deref() != Some(icon_uid)))
            {
                conn.execute(
                    "UPDATE source_app SET icon_uid = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![icon_uid, now, id],
                ).ok()?;
                if let Some(icon) = icon {
                    bump(&icon, -1);
                }
                bump(icon_uid, 1);
            } else {
                let _ = conn.execute(
                    "UPDATE source_app SET updated_at = ?1 WHERE id = ?2",
                    rusqlite::params![now, id],
                );
            }
            return Some(id);
        }
        let icon = if icon_uid.is_empty() {
            None
        } else {
            Some(icon_uid)
        };
        conn.execute(
            "INSERT INTO source_app(uid, name, icon_uid, first_seen, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?4)",
            rusqlite::params![new_uid(), name, icon, now],
        )
        .ok()?;
        let id = conn.last_insert_rowid();
        // 图标每个应用引用一次（图标文件的 ref_count 不再随卡片数增长）。
        if let Some(icon) = icon {
            bump(icon, 1);
        }
        Some(id)
    }

    /// 全部来源应用：id → (名字, 图标 uid)。启动时读一次，渲染查内存。
    pub fn source_apps(&self) -> HashMap<i64, (String, String)> {
        let mut map = HashMap::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT id, name, COALESCE(icon_uid, '') FROM source_app WHERE deleted_at IS NULL",
        ) else {
            return map;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        }) else {
            return map;
        };
        for (id, name, icon) in rows.flatten() {
            map.insert(id, (name, icon));
        }
        map
    }

    /// 来源应用行数（验收 / 排查用）。
    #[cfg(test)]
    pub fn source_app_count(&self) -> usize {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM source_app WHERE deleted_at IS NULL",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0) as usize
    }
}

#[cfg(test)]
mod source_app_tests {
    use super::*;
    use crate::db::asset::NewAsset;

    /// 每个用例一个临时目录。
    fn temp_db(name: &str) -> (std::path::PathBuf, Db) {
        let root = std::env::temp_dir().join(format!("clipline-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open_at(&root.join("t.sqlite3")).unwrap();
        (root, db)
    }

    /// 同名应用只建一行，图标也只登记一次。
    #[test]
    fn upsert_reuses_one_row_per_app() {
        let (root, mut db) = temp_db("upsert");
        let icon = db
            .store_asset(
                &root,
                NewAsset {
                    kind: super::super::asset::AssetKind::Icon,
                    bucket: "data/icons",
                    bytes: b"icon-bytes",
                    width: 0,
                    height: 0,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        let first = db.source_app_upsert("Code", &icon.uid).expect("第一次");
        let second = db.source_app_upsert("Code", &icon.uid).expect("第二次");
        assert_eq!(first, second, "同名应用必须复用同一行");
        assert_eq!(db.source_app_count(), 1);
        assert_eq!(db.asset_ref_count(&icon.uid), 1, "图标只算一次引用");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 第一次没拿到图标、后面拿到时补上；空名字不建行。
    #[test]
    fn icon_backfills_once_and_empty_name_is_ignored() {
        let (root, mut db) = temp_db("backfill");
        assert!(db.source_app_upsert("   ", "").is_none(), "空名字不该建行");
        let id = db.source_app_upsert("Pulse", "").unwrap();
        let icon = db
            .store_asset(
                &root,
                NewAsset {
                    kind: super::super::asset::AssetKind::Icon,
                    bucket: "data/icons",
                    bytes: b"pulse-icon",
                    width: 0,
                    height: 0,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        assert_eq!(db.source_app_upsert("Pulse", &icon.uid), Some(id));
        let map = db.source_apps();
        assert_eq!(map.get(&id).unwrap().0, "Pulse");
        assert_eq!(map.get(&id).unwrap().1, icon.uid, "图标应补上");
        assert_eq!(db.asset_ref_count(&icon.uid), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
