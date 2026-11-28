//! 分类与备注的对外接口：界面只认这里，不直接碰 `storage::db`。
//!
//! 每条写操作都是「先落库，再同步内存列表」：库里失败就只报错不改内存，
//! 免得界面显示的和库里不一致（这一条在 P1 的验收里踩过）。

use crate::storage::db;
use crate::storage::model::Category;

use super::store;

/// 全部分类（按手工排序）。
pub fn categories() -> Vec<Category> {
    db::with(|db| db.categories()).unwrap_or_default()
}

/// 分类 id → 卡片数。
pub fn category_counts() -> std::collections::HashMap<i64, i64> {
    db::with(|db| db.category_counts()).unwrap_or_default()
}

/// 新建分类；重名/空名返回错误文案。
pub fn create_category(name: &str, color: i64) -> Result<Category, String> {
    let category = db::with(|db| db.create_category(name, color))
        .ok_or_else(|| "数据库不可用".to_string())??;
    eprintln!("CATEGORY+ {} color={:#08X}", category.name, category.color);
    Ok(category)
}

/// 改名 / 改色。
pub fn update_category(id: i64, name: Option<&str>, color: Option<i64>) -> Result<(), String> {
    db::with(|db| db.update_category(id, name, color))
        .ok_or_else(|| "数据库不可用".to_string())?
}

/// 拖拽排序：按给定顺序重写 `sort_order`。
pub fn reorder_categories(ids: &[i64]) {
    db::with(|db| db.reorder_categories(ids));
}

/// 删分类：库里清掉卡片上的引用，内存里同步清空。
pub fn delete_category(id: i64) {
    db::with(|db| db.delete_category(id));
    let mut list = store().lock().unwrap();
    for item in list.iter_mut() {
        if item.category_id == Some(id) {
            item.category_id = None;
        }
    }
    eprintln!("CATEGORY- {id}");
}

/// 给若干卡片挂分类（`None` = 取消）。
pub fn assign_category(ids: &[u64], category_id: Option<i64>) {
    db::with(|db| db.set_category(ids, category_id));
    let mut list = store().lock().unwrap();
    for item in list.iter_mut() {
        if ids.contains(&item.id) {
            item.category_id = category_id;
        }
    }
    eprintln!("CATEGORY~ {} 条 → {category_id:?}", ids.len());
}

/// 写备注（空正文等于清空）；内存列表同步。
pub fn set_note(item_id: u64, body: &str) {
    let trimmed = body.trim();
    let uid = {
        let list = store().lock().unwrap();
        list.iter().find(|item| item.id == item_id).map(|item| item.uid.clone())
    };
    let Some(uid) = uid else { return };
    let written = db::with(|db| {
        if trimmed.is_empty() {
            db.clear_note(&uid);
        } else {
            db.set_note(&uid, trimmed);
        }
    });
    if written.is_none() {
        return;
    }
    let mut list = store().lock().unwrap();
    if let Some(item) = list.iter_mut().find(|item| item.id == item_id) {
        item.note = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
}

/// 取一张卡片的备注（内存里有就用内存的，避免每帧查库）。
pub fn note_of(item_id: u64) -> Option<String> {
    let list = store().lock().unwrap();
    list.iter()
        .find(|item| item.id == item_id)
        .and_then(|item| item.note.clone())
}
