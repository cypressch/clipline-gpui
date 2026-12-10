//! 分类与备注：`category` / `item_note` 两张表的读写。
//!
//! 状态：数据层已就绪（含单测）；**界面还没接**——底部分类栏、分类管理窗、备注
//! 弹窗与拖拽要等多套设计稿确认后一次接完，所以这里先整体 allow(dead_code)，
//! 接完就删掉这一行，别让它长期留着掩盖真正的死代码。
//!
//! 分类是**用户数据**（不是枚举），所以卡片里只放代理键 `item.category_id`；
//! 名字与颜色都在这张表里，卡片改名零回填，渲染时查内存 map。
//! 排序用 `sort_order` 手工维护（拖拽排序就是重写一列 0..n）。

#![allow(dead_code)]

use std::collections::HashMap;

use super::{Db, new_uid, now_ms};
use clip_core::model::Category;

impl Db {
    /// 全部分类，按 `sort_order` 升序（渲染与设置页共用）。
    pub fn categories(&self) -> Vec<Category> {
        let mut list = Vec::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT id, uid, name, color, sort_order FROM category
             WHERE deleted_at IS NULL ORDER BY sort_order ASC, id ASC",
        ) else {
            return list;
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok(Category {
                id: row.get(0)?,
                uid: row.get(1)?,
                name: row.get(2)?,
                color: row.get(3)?,
                sort_order: row.get(4)?,
            })
        }) else {
            return list;
        };
        list.extend(rows.flatten());
        list
    }

    /// id → 分类，渲染时按卡片上的代理键查。
    pub fn category_map(&self) -> HashMap<i64, Category> {
        self.categories()
            .into_iter()
            .map(|category| (category.id, category))
            .collect()
    }

    /// 新建分类：名字去空白查重（大小写不敏感），排在最后。
    ///
    /// 重名返回 `Err("重名")`，调用方负责提示；空名字也拒绝。
    pub fn create_category(&mut self, name: &str, color: i64) -> Result<Category, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("分类名不能为空".to_string());
        }
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM category WHERE name = ?1 AND deleted_at IS NULL",
                [name],
                |row| row.get(0),
            )
            .ok();
        if existing.is_some() {
            return Err("已有同名分类".to_string());
        }
        let next_order: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM category WHERE deleted_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let now = now_ms();
        self.conn
            .execute(
                "INSERT INTO category(uid, name, color, sort_order, created_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?5)",
                rusqlite::params![new_uid(), name, color, next_order, now],
            )
            .map_err(|err| format!("新建分类失败：{err}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Category {
            id,
            uid: String::new(),
            name: name.to_string(),
            color,
            sort_order: next_order,
        })
    }

    /// 改名字和/或颜色（`None` 表示不动这一项）。
    pub fn update_category(
        &mut self,
        id: i64,
        name: Option<&str>,
        color: Option<i64>,
    ) -> Result<(), String> {
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() {
                return Err("分类名不能为空".to_string());
            }
            let clash: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM category WHERE name = ?1 AND id <> ?2 AND deleted_at IS NULL",
                    rusqlite::params![name, id],
                    |row| row.get(0),
                )
                .ok();
            if clash.is_some() {
                return Err("已有同名分类".to_string());
            }
            self.conn
                .execute(
                    "UPDATE category SET name = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![name, now_ms(), id],
                )
                .map_err(|err| format!("改名失败：{err}"))?;
        }
        if let Some(color) = color {
            self.conn
                .execute(
                    "UPDATE category SET color = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![color, now_ms(), id],
                )
                .map_err(|err| format!("改颜色失败：{err}"))?;
        }
        Ok(())
    }

    /// 拖拽排序：按给定 id 顺序重写 `sort_order`（0..n）。
    ///
    /// 只动这一列，不动 `updated_at` 之外的字段；列表里没出现的分类排到后面。
    pub fn reorder_categories(&mut self, ids: &[i64]) {
        for (index, id) in ids.iter().enumerate() {
            let _ = self.conn.execute(
                "UPDATE category SET sort_order = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                rusqlite::params![index as i64, now_ms(), id],
            );
        }
        // 没在列表里的（理论上不该有）排到已排序之后，避免变成 0 插到最前面。
        let _ = self.conn.execute(
            "UPDATE category SET sort_order = sort_order + ?1
             WHERE deleted_at IS NULL AND id NOT IN (SELECT value FROM json_each(?2))",
            rusqlite::params![
                ids.len() as i64,
                serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
            ],
        );
    }

    /// 删分类：卡片上的 `category_id` 一并清空（不删卡片）。
    pub fn delete_category(&mut self, id: i64) {
        let now = now_ms();
        let _ = self.conn.execute(
            "UPDATE item SET category_id = NULL, rev = rev + 1, updated_at = ?1 WHERE category_id = ?2",
            rusqlite::params![now, id],
        );
        let _ = self.conn.execute(
            "UPDATE category SET deleted_at = ?1, rev = rev + 1 WHERE id = ?2",
            rusqlite::params![now, id],
        );
    }

    /// 给卡片挂分类（`None` = 取消分类）。返回受影响条数。
    pub fn set_category(&mut self, item_ids: &[u64], category_id: Option<i64>) -> usize {
        let now = now_ms();
        let mut changed = 0;
        for id in item_ids {
            let result = self.conn.execute(
                "UPDATE item SET category_id = ?1, rev = rev + 1, updated_at = ?2 WHERE id = ?3",
                rusqlite::params![category_id, now, *id as i64],
            );
            if result.unwrap_or(0) > 0 {
                changed += 1;
            }
        }
        changed
    }

    /// 每个分类下有多少张卡片（分类栏显示计数）。
    pub fn category_counts(&self) -> HashMap<i64, i64> {
        let mut map = HashMap::new();
        let Ok(mut statement) = self.conn.prepare(
            "SELECT category_id, COUNT(*) FROM item
             WHERE deleted_at IS NULL AND category_id IS NOT NULL GROUP BY category_id",
        ) else {
            return map;
        };
        if let Ok(rows) =
            statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        {
            for (id, count) in rows.flatten() {
                map.insert(id, count);
            }
        }
        map
    }

    /// 写备注（空正文等于删除）。
    pub fn set_note(&mut self, item_uid: &str, body: &str) {
        let body = body.trim();
        if body.is_empty() {
            self.clear_note(item_uid);
            return;
        }
        let _ = self.conn.execute(
            "INSERT INTO item_note(item_uid, body, updated_at, rev) VALUES(?1, ?2, ?3, 1)
             ON CONFLICT(item_uid) DO UPDATE SET body = excluded.body,
                                                rev = rev + 1,
                                                updated_at = excluded.updated_at,
                                                deleted_at = NULL",
            rusqlite::params![item_uid, body, now_ms()],
        );
    }

    /// 清空备注（留墓碑给同步）。
    pub fn clear_note(&mut self, item_uid: &str) {
        let _ = self.conn.execute(
            "UPDATE item_note SET deleted_at = ?1, rev = rev + 1 WHERE item_uid = ?2",
            rusqlite::params![now_ms(), item_uid],
        );
    }
}

#[cfg(test)]
mod category_tests {
    use super::*;
    use clip_core::model::Kind;

    /// 每个用例一个临时库。
    fn temp_db(name: &str) -> (std::path::PathBuf, Db) {
        let root = std::env::temp_dir().join(format!("clipline-cat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open_at(&root.join("t.sqlite3")).unwrap();
        (root, db)
    }

    /// 新建按插入顺序排、重名与空名被拒。
    #[test]
    fn create_appends_and_rejects_duplicates() {
        let (root, mut db) = temp_db("create");
        let work = db.create_category("工作", 0).unwrap();
        let life = db.create_category("生活", 1).unwrap();
        assert_eq!(work.sort_order, 0);
        assert_eq!(life.sort_order, 1);
        assert_eq!(db.categories().len(), 2);
        assert!(db.create_category("工作", 2).is_err(), "重名要拒");
        assert!(db.create_category("  ", 2).is_err(), "空名要拒");
        assert_eq!(db.categories().len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 改名与改色；改成别人的名字也要拒。
    #[test]
    fn update_name_and_color() {
        let (root, mut db) = temp_db("update");
        let a = db.create_category("甲", 0).unwrap();
        let b = db.create_category("乙", 1).unwrap();
        db.update_category(a.id, Some("甲改"), Some(4)).unwrap();
        let list = db.categories();
        let first = list.iter().find(|c| c.id == a.id).unwrap();
        assert_eq!(first.name, "甲改");
        assert_eq!(first.color, 4);
        assert!(
            db.update_category(b.id, Some("甲改"), None).is_err(),
            "撞名要拒"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 拖拽排序：给定顺序重写 sort_order。
    #[test]
    fn reorder_rewrites_sort_order() {
        let (root, mut db) = temp_db("order");
        let a = db.create_category("甲", 0).unwrap();
        let b = db.create_category("乙", 1).unwrap();
        let c = db.create_category("丙", 2).unwrap();
        db.reorder_categories(&[c.id, a.id, b.id]);
        let names: Vec<String> = db.categories().into_iter().map(|cat| cat.name).collect();
        assert_eq!(names, vec!["丙", "甲", "乙"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 删分类：卡片保留、分类字段清空。
    #[test]
    fn delete_clears_items_but_keeps_cards() {
        let (root, mut db) = temp_db("delete");
        let cat = db.create_category("工作", 0).unwrap();
        let mut item = clip_core::model::ClipItem::fresh(
            1,
            Kind::Text,
            "一条".to_string(),
            None,
            Vec::new(),
            1_700_000_000_000,
            None,
            None,
        );
        db.insert_item(&mut item, "一条").unwrap();
        db.set_category(&[1], Some(cat.id));
        assert_eq!(db.load_items_in(&root)[0].category_id, Some(cat.id));
        assert_eq!(db.category_counts().get(&cat.id), Some(&1));
        db.delete_category(cat.id);
        assert_eq!(db.load_items_in(&root)[0].category_id, None);
        assert!(db.categories().is_empty());
        assert_eq!(db.count_items(), 1, "卡片不能跟着分类一起没");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 备注：写入、改写、清空。
    #[test]
    fn note_set_update_clear() {
        let (root, mut db) = temp_db("note");
        let mut item = clip_core::model::ClipItem::fresh(
            7,
            Kind::Text,
            "带备注".to_string(),
            None,
            Vec::new(),
            1_700_000_000_000,
            None,
            None,
        );
        db.insert_item(&mut item, "带备注").unwrap();
        let uid = item.uid.clone();
        db.set_note(&uid, "第一版");
        assert_eq!(db.note_of(&uid).as_deref(), Some("第一版"));
        db.set_note(&uid, "第二版");
        assert_eq!(db.note_of(&uid).as_deref(), Some("第二版"));
        db.clear_note(&uid);
        assert_eq!(db.note_of(&uid), None);
        // 空正文等同删除
        db.set_note(&uid, "第三版");
        db.set_note(&uid, "   ");
        assert_eq!(db.note_of(&uid), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
