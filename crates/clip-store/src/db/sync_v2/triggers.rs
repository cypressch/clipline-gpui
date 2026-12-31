//! 本地业务写入和 v2 版本事件共用 SQLite 事务。
use crate::db::journal::{ATTACHMENTS_ON, ENTITIES, NOTES_ON, PINS_ON, item_snapshot, snapshot};
use rusqlite::{Result, Transaction};

const ACTIVE: &str = "EXISTS(SELECT 1 FROM sync_cutover WHERE state='active')
    AND NOT EXISTS(SELECT 1 FROM sync_applying)";

pub(in crate::db) fn install(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(include_str!("emit.sql"))?;
    for (table, entity, uid, columns, payload) in ENTITIES {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            if entity == "asset" && event == "INSERT" {
                continue;
            }
            let row = if event == "DELETE" { "OLD" } else { "NEW" };
            let key = format!("{row}.{uid}");
            let head = format!(
                "EXISTS(SELECT 1 FROM sync_entity_head WHERE entity='{entity}' AND uid={key})"
            );
            let scope = match entity {
                "item" if event == "INSERT" => format!(
                    "{row}.kind BETWEEN 0 AND 3
                    AND ({row}.kind <> 3 OR {ATTACHMENTS_ON})"
                ),
                "item" => format!(
                    "{row}.kind BETWEEN 0 AND 3
                    AND ({row}.kind <> 3 OR ({ATTACHMENTS_ON} AND {head}))"
                ),
                "asset" => format!("{row}.kind IN (1,2) AND {ATTACHMENTS_ON} AND {head}"),
                "category" => NOTES_ON.to_owned(),
                "image" | "note" | "top" => {
                    let group = match entity {
                        "image" => ATTACHMENTS_ON,
                        "note" => NOTES_ON,
                        _ => PINS_ON,
                    };
                    format!(
                        "{group} AND EXISTS(SELECT 1 FROM item JOIN sync_entity_head h
                         ON h.entity='item' AND h.uid=item.uid WHERE item.uid={key}
                         AND item.kind BETWEEN 0 AND 3 AND (item.kind<>3 OR {ATTACHMENTS_ON}))"
                    )
                }
                _ => unreachable!(),
            };
            let (deleted, changed) = match event {
                "INSERT" => ("0", format!("NEW.deleted_at IS NULL")),
                "UPDATE" => {
                    let diff = columns
                        .split_ascii_whitespace()
                        .map(|column| format!("OLD.{column} COLLATE BINARY IS NOT NEW.{column}"))
                        .collect::<Vec<_>>()
                        .join(" OR ");
                    let diff = if entity == "item" {
                        format!("{diff} OR OLD.source_app_id IS NOT NEW.source_app_id")
                    } else {
                        diff
                    };
                    (
                        "NEW.deleted_at IS NOT NULL",
                        format!(
                            "(OLD.deleted_at IS NOT NEW.deleted_at OR (NEW.deleted_at IS NULL AND ({diff})))"
                        ),
                    )
                }
                _ => ("1", "OLD.deleted_at IS NULL".to_owned()),
            };
            let fields = if event == "DELETE" {
                "'{}'".into()
            } else if entity == "item" {
                item_fields(event, payload)
            } else {
                format!("json_object('{entity}.body', {})", snapshot(payload, "NEW"))
            };
            let rev = if event == "DELETE" {
                "OLD.rev+1"
            } else {
                "NEW.rev"
            };
            let dependencies = if entity == "image" && event != "DELETE" {
                let asset = snapshot(ENTITIES[2].4, "a");
                format!(
                    "INSERT INTO sync_v2_emit(entity,uid,op,rev,fields)
                     SELECT 'asset', a.uid, 'put', a.rev, json_object('asset.body',{asset})
                     FROM asset a WHERE NOT ({deleted}) AND a.uid IN (NEW.image_uid, NEW.thumb_uid)
                     AND a.deleted_at IS NULL AND a.kind IN (1,2)
                     AND NOT EXISTS(SELECT 1 FROM sync_entity_head h
                       WHERE h.entity='asset' AND h.uid=a.uid) ORDER BY a.uid;"
                )
            } else {
                String::new()
            };
            tx.execute_batch(&format!(
                "CREATE TEMP TRIGGER sync_v2_{table}_{event} AFTER {event} ON main.{table}
                 WHEN {ACTIVE} AND ({changed}) AND
                   (CASE WHEN {deleted} THEN {head} ELSE ({scope}) END)
                 BEGIN
                   {dependencies}
                   INSERT INTO sync_v2_emit(entity,uid,op,rev,fields)
                   VALUES('{entity}',{key},CASE WHEN {deleted} THEN 'del' ELSE 'put' END,
                          {rev}, CASE WHEN {deleted} THEN '{{}}' ELSE {fields} END);
                 END;"
            ))?;
        }
    }
    tx.execute_batch(&format!(
        "CREATE TEMP TRIGGER sync_v2_paste AFTER UPDATE OF paste_count ON main.item
         WHEN {ACTIVE} AND NEW.deleted_at IS NULL AND NEW.paste_count>OLD.paste_count
         AND NEW.kind BETWEEN 0 AND 3 AND (NEW.kind<>3 OR {ATTACHMENTS_ON})
         AND EXISTS(SELECT 1 FROM sync_entity_head h WHERE h.entity='item' AND h.uid=NEW.uid)
         BEGIN
           INSERT INTO sync_v2_emit(entity,uid,op,rev,fields)
           VALUES('paste',NEW.uid,'put',1,json_object('paste.body',json_object('count',NEW.paste_count)));
         END;"
    ))
}

fn item_fields(event: &str, columns: &str) -> String {
    let category = |row: &str| {
        format!(
            "(SELECT c.uid FROM category c JOIN sync_entity_head h
         ON h.entity='category' AND h.uid=c.uid JOIN sync_field f
         ON f.change_id=h.change_id AND f.family='category.body'
         WHERE c.id={row}.category_id AND c.deleted_at IS NULL)"
        )
    };
    let current = item_snapshot(columns, "NEW", &category("NEW"), "NEW.pinned");
    let previous = if event == "INSERT" {
        "'{}'".to_owned()
    } else {
        item_snapshot(columns, "OLD", &category("OLD"), "OLD.pinned")
    };
    let first = if event == "INSERT" {
        "1"
    } else {
        "OLD.deleted_at IS NOT NULL"
    };
    let core_changed = if event == "INSERT" {
        "1"
    } else {
        "OLD.kind IS NOT NEW.kind OR OLD.text COLLATE BINARY IS NOT NEW.text"
    };
    // 外层投影提供旧、新快照，内层聚合只收实际变化字段。
    format!("(SELECT (SELECT json_group_object(family,json(body)) FROM (
       SELECT 'item.category' AS family, json_object('category_uid', cur ->> '$.category_uid') AS body
         WHERE {NOTES_ON} AND (NEW.category_id IS NULL OR cur ->> '$.category_uid' IS NOT NULL)
           AND CASE WHEN first THEN cur ->> '$.category_uid' IS NOT NULL
                    ELSE cur ->> '$.category_uid' IS NOT prev ->> '$.category_uid' END
       UNION ALL SELECT 'item.core', json_object('kind',NEW.kind,'text',cur ->> '$.text',
                      'ts',NEW.ts,'paste_count',NEW.paste_count) WHERE first OR ({core_changed})
       UNION ALL SELECT 'item.favorite', json_object('pinned',NEW.pinned) WHERE {PINS_ON}
         AND CASE WHEN first THEN NEW.pinned<>0 ELSE NEW.pinned IS NOT prev ->> '$.pinned' END
       UNION ALL SELECT 'item.source', json_object('name',cur ->> '$.source.name')
         WHERE {source} AND CASE WHEN first THEN cur ->> '$.source.name' IS NOT NULL
                     ELSE cur ->> '$.source.name' IS NOT prev ->> '$.source.name' END
       UNION ALL SELECT 'item.source_icon', json_object('icon',cur ->> '$.source.icon')
         WHERE {source} AND {icons} AND cur ->> '$.source.name' IS NOT NULL
           AND CASE WHEN first THEN cur ->> '$.source.icon' IS NOT NULL
                     ELSE (cur ->> '$.source.name' IS NOT prev ->> '$.source.name'
                       AND cur ->> '$.source.icon' IS NOT NULL)
                       OR cur ->> '$.source.icon' IS NOT prev ->> '$.source.icon' END
    )) FROM (SELECT {current} AS cur,{previous} AS prev,({first}) AS first))",
    source=crate::db::journal::SOURCE_ON, icons=crate::db::journal::SOURCE_ICON_ON)
}

#[cfg(test)]
mod tests {
    use crate::db::{Db, sync_v2::log};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::path::Path;

    fn headers(conn: &Connection) -> Vec<Value> {
        let mut result = Vec::new();
        let mut after = 0;
        while let Some((seq, header)) = log::next(conn, after).unwrap() {
            result.push(serde_json::from_str(&header).unwrap());
            after = seq;
        }
        result
    }

    #[test]
    fn active_business_edits_append_only_changed_fields_and_do_not_append_v1() {
        let db = Db::open_at(Path::new(":memory:")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'trial','active','seed',zeroblob(32));
             INSERT INTO category(id,uid,name,created_at,updated_at) VALUES(1,'cat','category',1,1);
             INSERT INTO item(id,uid,kind,text,ts,updated_at) VALUES(1,'card',0,'text',1,1);
             UPDATE item SET category_id=1,pinned=1 WHERE id=1;
             UPDATE item SET paste_count=2,ts=2 WHERE id=1;
             UPDATE item SET ts=3 WHERE id=1;
             INSERT INTO item_note(item_uid,body,updated_at) VALUES('card','note',1);
             UPDATE item SET text='edited' WHERE id=1;
             UPDATE item SET deleted_at=9 WHERE id=1;",
        )
        .unwrap();
        let heads = headers(conn);
        let lists: Vec<_> = heads.iter().map(|head| &head["fields_present"]).collect();
        assert_eq!(
            lists,
            [
                &json!(["category.body"]),
                &json!(["item.core"]),
                &json!(["item.category", "item.favorite"]),
                &json!(["paste.body"]),
                &json!(["note.body"]),
                &json!(["item.core"]),
                &json!([]),
            ]
        );
        assert_eq!(heads[2]["parent"], heads[1]["id"]);
        assert_eq!(heads[3]["parent"], Value::Null);
        assert_eq!(heads[6]["parent"], heads[5]["id"]);
        assert_eq!(heads[6]["op"], "del");
        let v1: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_schema WHERE name='sync_change'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(v1, 0);
    }
}
