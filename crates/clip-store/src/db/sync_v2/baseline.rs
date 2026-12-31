//! 在同一冻结读事务中依照依赖顺序读取可同步业务行。
use crate::db::journal;
use rusqlite::{Connection, Result};

pub struct Row {
    pub entity: &'static str,
    pub uid: String,
    pub rev: i64,
    pub at: i64,
    pub deleted: bool,
    pub payload: String,
}

pub fn read(conn: &Connection) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    // 分类和资产先于引用它们的卡片，侧表最后读取。
    for index in [3, 2, 0, 1, 4, 5] {
        let (table, entity, uid, _, payload) = journal::ENTITIES[index];
        let condition = match entity {
            "item" => "src.kind BETWEEN 0 AND 3",
            "asset" => {
                "src.kind IN (1,2) AND (src.deleted_at IS NOT NULL OR EXISTS(
                SELECT 1 FROM item_image im JOIN item i ON i.uid=im.item_uid
                WHERE i.kind=3 AND i.deleted_at IS NULL AND im.deleted_at IS NULL
                  AND src.uid IN (im.image_uid,im.thumb_uid)))"
            }
            "category" => "1",
            _ => "EXISTS(SELECT 1 FROM item WHERE uid=src.item_uid AND kind BETWEEN 0 AND 3)",
        };
        let base = journal::snapshot(payload, "src");
        let snapshot = if entity == "item" {
            format!("json_set({base}, '$.category_uid',
                (SELECT uid FROM category WHERE id=src.category_id AND deleted_at IS NULL),
                '$.source', json((SELECT json_object('name',app.name,'icon',sync_icon(a.rel_path,a.sha256))
                 FROM source_app app LEFT JOIN item_source_icon ov ON ov.item_uid=src.uid
                 LEFT JOIN asset a ON a.uid=(CASE WHEN ov.item_uid IS NULL THEN app.icon_uid ELSE ov.icon_uid END)
                   AND a.kind=0 AND a.deleted_at IS NULL
                 WHERE app.id=src.source_app_id AND app.deleted_at IS NULL)))")
        } else {
            base
        };
        let mut query = conn.prepare(&format!(
            "SELECT src.{uid},src.rev,src.updated_at, src.deleted_at IS NOT NULL,
               CASE WHEN src.deleted_at IS NULL THEN {snapshot} ELSE 'null' END
             FROM {table} src WHERE {condition} ORDER BY src.{uid}"
        ))?;
        for row in query.query_map([], |row| {
            Ok(Row {
                entity,
                uid: row.get(0)?,
                rev: row.get(1)?,
                at: row.get(2)?,
                deleted: row.get(3)?,
                payload: row.get(4)?,
            })
        })? {
            rows.push(row?);
        }
    }
    Ok(rows)
}
