//! 同步表结构与写连接上的临时日志触发器。

use rusqlite::{Connection, Result};

pub const ENTITIES: [(&str, &str, &str, &str, &str); 6] = [
    (
        "item",
        "item",
        "uid",
        // 粘贴置前只改本机排序，不制造新的正文版本。
        "kind text pinned category_id",
        "'kind', row.kind, 'text', CASE WHEN row.kind BETWEEN 0 AND 2 THEN row.text WHEN row.kind = 3 THEN sync_image_name(row.text) ELSE '' END, 'ts', row.ts, 'pinned', row.pinned, 'paste_count', row.paste_count",
    ),
    (
        "item_image",
        "image",
        "item_uid",
        "image_uid thumb_uid",
        "'image_uid', row.image_uid, 'thumb_uid', row.thumb_uid",
    ),
    (
        "asset",
        "asset",
        "uid",
        "sha256 mime width height bytes codec",
        "'kind', row.kind, 'sha256', row.sha256, 'mime', row.mime, 'width', row.width, 'height', row.height, 'bytes', row.bytes, 'codec', row.codec",
    ),
    (
        "category",
        "category",
        "uid",
        "name color sort_order",
        "'name', row.name, 'color', row.color, 'sort_order', row.sort_order",
    ),
    ("item_note", "note", "item_uid", "body", "'body', row.body"),
    (
        "item_top",
        "top",
        "item_uid",
        "topped_at",
        "'topped_at', row.topped_at",
    ),
];

pub fn snapshot(fields: &str, row: &str) -> String {
    // 字段由代码定义；不读取原表的 JSON，也不携带本机代理键。
    format!(
        "json_object({})",
        fields.replace("row.", &format!("{row}."))
    )
}

pub fn item_snapshot(fields: &str, row: &str, category: &str, favorite: &str) -> String {
    let base = format!(
        "json_set({}, '$.category_uid', {category}, '$.pinned', {favorite})",
        snapshot(fields, row)
    );
    // 只冻结来源名称与小 PNG，不传本机 ID、路径或可执行文件。
    format!("CASE WHEN {SOURCE_ON} THEN COALESCE((SELECT json_set({base}, '$.source', json_object(
        'name', app.name, 'icon', CASE WHEN {SOURCE_ICON_ON} THEN sync_icon(asset.rel_path, asset.sha256) END))
        FROM source_app app LEFT JOIN asset ON asset.uid = app.icon_uid AND asset.kind = 0 AND asset.deleted_at IS NULL
        WHERE app.id = {row}.source_app_id AND app.deleted_at IS NULL
          AND length(trim(app.name)) BETWEEN 1 AND 255 AND instr(app.name, '/') = 0
          AND instr(app.name, char(92)) = 0 AND instr(app.name, char(0)) = 0), {base}) ELSE {base} END")
}

pub const SOURCE_ON: &str =
    "EXISTS(SELECT 1 FROM meta WHERE key = 'sync_publish_source' AND value = '1')";
pub(super) const SOURCE_ICON_ON: &str =
    "EXISTS(SELECT 1 FROM meta WHERE key = 'sync_publish_source_icons' AND value = '1')";
pub const MAX_ICON_BYTES: usize = 32 * 1024;

pub const ATTACHMENTS_ON: &str =
    "NOT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_attachments_off')";
pub const NOTES_ON: &str = "NOT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_notes_categories_off')";
pub const SEED_NOTES: &str =
    "NOT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_notes_categories_skip_seed')";
pub const PINS_ON: &str = "NOT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_pins_favorites_off')";
pub const SEED_PINS: &str =
    "NOT EXISTS(SELECT 1 FROM meta WHERE key = 'sync_pins_favorites_skip_seed')";
pub const JOURNAL_ACTIVE: &str =
    "EXISTS(SELECT 1 FROM meta WHERE key = 'sync_journal_active' AND value = '1')
     AND NOT EXISTS(SELECT 1 FROM sync_cutover)";

pub fn card_streams(uid: &str) -> String {
    format!("SELECT {uid} UNION ALL SELECT remote_uid FROM sync_card_alias WHERE local_uid = {uid}")
}

pub fn head_filter(entity: &str, uid: &str) -> String {
    if !matches!(entity, "item" | "image" | "note" | "top" | "paste") {
        return format!("ch.uid = {uid}");
    }
    let streams = card_streams(uid);
    format!(
        "ch.uid IN ({streams})
        AND NOT EXISTS (SELECT 1 FROM sync_card_equivalent WHERE change_id = ch.change_id)"
    )
}

fn head_value(entity: &str, uid: &str) -> String {
    let filter = head_filter(entity, uid);
    format!(
        "(SELECT COALESCE(payload ->> '$.value', payload) FROM sync_change AS ch
        WHERE entity = '{entity}' AND {filter} ORDER BY seq DESC LIMIT 1)"
    )
}

// 未发布的分类只留在本机；引用它不能让正文依赖一条不存在的分类版本。
fn published_category(row: &str) -> String {
    let head = head_value("category", "c.uid");
    format!(
        "(SELECT c.uid FROM category AS c WHERE c.id = {row}.category_id
        AND c.deleted_at IS NULL AND json_type({head}) = 'object')"
    )
}

// 侧表、计数与普通卡共用日志；附件卡未发布时也不能单独发布其侧表。
fn card_can_publish(kind: &str, uid: &str) -> String {
    format!(
        "({kind} <> 4 AND ({kind} <> 3 OR ({ATTACHMENTS_ON} AND EXISTS(
        SELECT 1 FROM sync_change WHERE entity = 'item' AND uid = {uid}))))"
    )
}

/// 临时触发器只在应用的写连接上生效；老库迁移完成后才安装。
/// 日志与来源写入同事务，失败或回滚不会产生幽灵变更。
pub(super) fn register_functions(conn: &Connection, root: &std::path::Path) -> Result<()> {
    use base64::Engine as _;
    use std::io::Read as _;
    let icon_dir = root.join("data/icons");
    conn.create_scalar_function(
        "sync_icon",
        2,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        move |ctx| {
            let (Some(path), Some(sha)) =
                (ctx.get::<Option<String>>(0)?, ctx.get::<Option<String>>(1)?)
            else {
                return Ok(None);
            };
            if sha.len() != 64
                || !sha.bytes().all(|b| b.is_ascii_hexdigit())
                || path != format!("data/icons/{sha}.png")
            {
                return Ok(None);
            }
            let Ok(file) = std::fs::File::open(icon_dir.join(format!("{sha}.png"))) else {
                return Ok(None);
            };
            let mut bytes = Vec::new();
            if file
                .take(MAX_ICON_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() > MAX_ICON_BYTES
                || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                || super::asset::sha256_hex(&bytes) != sha
            {
                return Ok(None);
            }
            Ok(Some(
                base64::engine::general_purpose::STANDARD.encode(bytes),
            ))
        },
    )?;
    conn.create_scalar_function(
        "sync_image_name",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text = ctx.get::<String>(0)?;
            Ok(text
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|&ch| ch != '\0')
                .take(255)
                .collect::<String>())
        },
    )?;
    Ok(())
}

// 与 sync_v2.sql 的生成列保持同序；旧库追加列，不搬动日志。
const V2_HEADER_COLUMNS: [(&str, &str); 8] = [
    ("at", "INTEGER"),
    ("entity", "TEXT"),
    ("uid", "TEXT"),
    ("op", "TEXT"),
    ("rev", "INTEGER"),
    ("origin_device", "TEXT"),
    ("origin_seq", "INTEGER"),
    ("parent", "TEXT"),
];

fn missing_v2_header_columns(conn: &Connection) -> Result<Vec<(&'static str, &'static str)>> {
    let mut has_column = conn.prepare(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_xinfo('sync_field_change') WHERE name=?1 AND hidden=2)",
    )?;
    let mut missing = Vec::new();
    for (name, kind) in V2_HEADER_COLUMNS {
        if !has_column.query_row([name], |row| row.get::<_, bool>(0))? {
            missing.push((name, kind));
        }
    }
    Ok(missing)
}

pub(super) fn needs_v2_header_upgrade(conn: &Connection) -> Result<bool> {
    if names::pending(conn)? {return Ok(true);}
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='sync_field_change')",
        [], |row| row.get(0),
    )?;
    Ok(exists && !missing_v2_header_columns(conn)?.is_empty())
}

fn install_v2_header_index(conn: &Connection) -> Result<()> {
    for (name, kind) in missing_v2_header_columns(conn)? {
        conn.execute_batch(&format!(
            "ALTER TABLE sync_field_change ADD COLUMN {name} {kind}
             GENERATED ALWAYS AS (json_extract(header, '$.{name}')) VIRTUAL;"
        ))?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS sync_field_change_entity_uid ON sync_field_change(entity, uid);",
    )
}

mod upgrade;
mod names;

pub(super) fn needs_legacy_backup(conn: &Connection) -> Result<bool> {
    upgrade::needs_backup(conn)
}

pub(super) fn install(
    conn: &Connection,
    root: &std::path::Path,
    recover: Option<crate::hooks::Recover>,
    fixture: bool,
) -> Result<()> {
    register_functions(conn, root)?;
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let legacy: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sync_chunk') WHERE name = 'idx')
         AND NOT EXISTS(SELECT 1 FROM pragma_table_info('sync_chunk') WHERE name = 'device_row')",
        [],
        |row| row.get(0),
    )?;
    if legacy {
        tx.execute_batch(
            "ALTER TABLE sync_object RENAME TO sync_object_legacy;
                          ALTER TABLE sync_chunk RENAME TO sync_chunk_legacy;",
        )?;
    }
    tx.execute_batch(include_str!("sync.sql"))?;
    names::migrate(&tx)?;
    tx.execute_batch(include_str!("sync_v2.sql"))?;
    install_v2_header_index(&tx)?;
    // 旧版本只存事件水位。冻结待核对的线路范围，后续新增日志由正常收发确认。
    tx.execute_batch("INSERT OR IGNORE INTO meta(key,value,updated_at)
        SELECT 'sync_v2_receipts:'||s.root, 'base',0 FROM sync_field_dav_seen s
        WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='sync_v2_receipts:'||s.root)
          AND EXISTS(SELECT 1 FROM sync_field f WHERE f.change_id=s.change_id
            AND NOT EXISTS(SELECT 1 FROM sync_dav_confirmed c WHERE c.root=s.root
              AND c.change_id=f.change_id AND c.family=f.family))
        GROUP BY s.root;
        INSERT OR IGNORE INTO meta(key,value,updated_at)
        SELECT 'sync_v2_replay:'||lane, json_array(0,cursor),0 FROM sync_field_cursor
        WHERE cursor>0 AND EXISTS(SELECT 1 FROM meta WHERE key GLOB 'sync_v2_receipts:*' AND value='base'
            AND (instr(lane,'dav:field:wire:'||substr(key,length('sync_v2_receipts:')+1)||':')=1
             OR instr(lane,'dav:field:pull:'||substr(key,length('sync_v2_receipts:')+1)||':')=1));")?;
    let has_scope: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sync_device') WHERE name='scope')",
        [], |row| row.get(0),
    )?;
    if !has_scope {
        tx.execute_batch("ALTER TABLE sync_device ADD COLUMN scope TEXT NOT NULL DEFAULT '{}'")?;
    }
    if legacy {
        tx.execute_batch("INSERT INTO sync_object(sha256, bytes, chunks, state, remote_id, updated_at)
                          SELECT sha256, bytes, chunks, state, remote_id, updated_at FROM sync_object_legacy;
                          INSERT INTO sync_chunk(sha256, idx, bytes, state, etag)
                          SELECT sha256, idx, bytes, state, etag FROM sync_chunk_legacy;
                          DROP TABLE sync_object_legacy; DROP TABLE sync_chunk_legacy;")?;
    }
    // 上次退出时没有写完的只标为中断，不冒充云端确认。
    tx.execute_batch("UPDATE sync_chunk SET state='interrupted' WHERE state IN ('checking', 'uploading');
                      UPDATE sync_object SET state='interrupted' WHERE state IN ('preparing', 'uploading');")?;
    super::manual_media::recover(&tx)?;
    // 旧库保留未核销的历史；新库只安装事务内的回放标识。
    if !fixture { upgrade::review(&tx)?; }
    if fixture || super::sync_records::has_legacy(&tx)? {
        tx.execute_batch(include_str!("legacy_journal.sql"))?;
        install_legacy_records(&tx, root, recover)?;
    } else {
        tx.execute_batch("CREATE TEMP TABLE sync_applying(active INTEGER NOT NULL);")?;
    }
    if !fixture {
        tx.execute("UPDATE meta SET value='0' WHERE key='sync_journal_active' AND value='1'", [])?;
    }
    tx.execute_batch(&format!(
        "CREATE TEMP TRIGGER sync_private_attachment AFTER INSERT ON main.item
         WHEN NEW.kind = 3 AND NOT ({ATTACHMENTS_ON})
           AND NOT ({JOURNAL_ACTIVE}) AND NOT EXISTS(SELECT 1 FROM sync_applying)
         BEGIN
           INSERT OR IGNORE INTO meta(key, value, updated_at) VALUES('sync_private_attachment:' || NEW.uid, '1', 0);
         END;"
    ))?;
    for (table, column, declaration) in [("sync_device", "last_ping", "INTEGER")] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            rusqlite::params![table, column],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {declaration};"
            ))?;
        }
    }
    if fixture {
        install_legacy_triggers(&tx)?;
    }
    super::sync_v2::triggers::install(&tx)?;
    super::source_icon::install(&tx)?;
    tx.commit()
}

fn install_legacy_triggers(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    for (table, entity, uid, fields, columns) in ENTITIES {
        let mut changed = fields
            .split_ascii_whitespace()
            .chain(["deleted_at"])
            .map(|field| {
                let changed = format!("OLD.{field} COLLATE BINARY IS NOT NEW.{field}");
                if entity == "item" && field == "category_id" {
                    format!("({NOTES_ON} AND {changed} AND (NEW.category_id IS NULL OR {} IS NOT NULL))", published_category("NEW"))
                } else if entity == "item" && field == "pinned" {
                    format!("({PINS_ON} AND {changed})")
                } else {
                    changed
                }
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        if entity == "image" {
            changed.push_str(" OR (OLD.rev <> NEW.rev AND EXISTS (SELECT 1 FROM meta
                WHERE key = 'local_trash:' || NEW.item_uid))");
        }
        for (event, row, condition, op, rev) in [
            (
                "INSERT",
                "NEW",
                "",
                "CASE WHEN NEW.deleted_at IS NULL THEN 'put' ELSE 'del' END",
                "NEW.rev",
            ),
            (
                "UPDATE",
                "NEW",
                changed.as_str(),
                "CASE WHEN NEW.deleted_at IS NULL THEN 'put' ELSE 'del' END",
                "NEW.rev",
            ),
            (
                "DELETE",
                "OLD",
                "OLD.deleted_at IS NULL",
                "'del'",
                "OLD.rev + 1",
            ),
        ] {
            // 首次启用前用一次存量快照，不在未配置同步的电脑上累积日志。
            let when = if condition.is_empty() {
                String::new()
            } else {
                format!("AND ({condition})")
            };
            // AUTOINCREMENT 保留高水位，清空日志后也不会重用已经发过的变更身份。
            // 同步导入将来保存原始 origin_*；本地变更只取本库下一个序号。
            let key = format!("{row}.{uid}");
            let filter = match (entity, event) {
                ("item", "INSERT") => {
                    format!("AND {row}.kind <> 4 AND ({row}.kind <> 3 OR {ATTACHMENTS_ON})")
                }
                ("item", _) => format!("AND {}", card_can_publish(&format!("{row}.kind"), &key)),
                ("category", "INSERT") => format!("AND {NOTES_ON}"),
                ("category", _) => format!(
                    "AND {NOTES_ON} AND json_type({}) = 'object'",
                    head_value("category", &key)
                ),
                ("asset", "INSERT") => continue,
                ("asset", _) => format!(
                    "AND {row}.kind <> 0 AND {ATTACHMENTS_ON}
                    AND EXISTS(SELECT 1 FROM sync_change WHERE entity = 'asset' AND uid = {key})"
                ),
                ("image" | "note" | "top", _) => {
                    let mut guard = format!(
                        "AND NOT EXISTS(SELECT 1 FROM item AS card
                        WHERE card.uid = {key} AND NOT {})",
                        card_can_publish("card.kind", "card.uid")
                    );
                    if entity == "note" {
                        guard.push_str(&format!(
                            " AND {NOTES_ON} AND ({op} = 'put' OR json_type({}) = 'object')",
                            head_value("note", &key)
                        ));
                    }
                    if entity == "top" {
                        guard.push_str(&format!(
                            " AND {PINS_ON} AND ({op} = 'put' OR {SEED_PINS} OR json_type({}) = 'object')",
                            head_value("top", &key)
                        ));
                    }
                    guard
                }
                _ => String::new(),
            };
            let image_ref = |column: &str| {
                if event == "UPDATE" {
                    let head = head_value("image", &key);
                    format!(
                        "CASE WHEN OLD.{column} IS NOT NEW.{column} THEN NEW.{column}
                        ELSE {head} ->> '$.{column}' END"
                    )
                } else {
                    format!("NEW.{column}")
                }
            };
            // 引用前补齐新引用所需的资源，不发布未变动的本机引用。
            let dependencies = if entity == "image" && event != "DELETE" {
                let asset = snapshot(ENTITIES[2].4, "a");
                format!("INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
                  SELECT n, device || ':' || n, device, n, 'asset', uid, 'put', rev,
                         CAST(unixepoch('subsec') * 1000 AS INTEGER), payload FROM (
                    SELECT a.uid, a.rev, {asset} AS payload,
                      COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0)
                        + row_number() OVER (ORDER BY a.uid) AS n,
                      (SELECT value FROM meta WHERE key = 'device_id') AS device
                    FROM asset AS a WHERE a.uid IN ({}, {})
                      AND a.kind IN (1, 2) AND a.deleted_at IS NULL
                      AND NOT EXISTS(SELECT 1 FROM sync_change WHERE entity = 'asset' AND uid = a.uid)
                  ) ORDER BY n;", image_ref("image_uid"), image_ref("thumb_uid"))
            } else {
                String::new()
            };
            let payload = if entity == "item" {
                let head = head_value("item", &key);
                let published = published_category(row);
                let category = match event {
                    "INSERT" => format!("CASE WHEN {NOTES_ON} THEN {published} END"),
                    "UPDATE" => format!(
                        "CASE WHEN OLD.deleted_at IS NOT NULL AND NEW.deleted_at IS NULL
                        THEN CASE WHEN {NOTES_ON} THEN {published} END
                        WHEN {NOTES_ON} AND OLD.category_id IS NOT NEW.category_id
                        AND (NEW.category_id IS NULL OR {published} IS NOT NULL) THEN {published}
                        ELSE {head} ->> '$.category_uid' END"
                    ),
                    _ => "NULL".into(),
                };
                let favorite = match event {
                    "INSERT" => format!("CASE WHEN {PINS_ON} THEN NEW.pinned ELSE 0 END"),
                    "UPDATE" => format!(
                        "CASE WHEN OLD.deleted_at IS NOT NULL AND NEW.deleted_at IS NULL
                        THEN CASE WHEN {PINS_ON} THEN NEW.pinned ELSE 0 END
                        WHEN {PINS_ON} AND OLD.pinned IS NOT NEW.pinned
                        THEN NEW.pinned ELSE COALESCE({head} ->> '$.pinned', 0) END"
                    ),
                    _ => "0".into(),
                };
                let snapshot = item_snapshot(columns, row, &category, &favorite);
                if event == "UPDATE" {
                    // 附件重新开启后，普通编辑不能夹带关闭期间的粘贴次数。
                    format!(
                        "CASE WHEN NEW.kind IN (3, 4) AND json_type({head}) = 'object'
                       THEN json_set({snapshot}, '$.paste_count', {head} ->> '$.paste_count')
                       ELSE {snapshot} END"
                    )
                } else {
                    snapshot
                }
            } else if entity == "image" && event == "UPDATE" {
                format!(
                    "json_object('image_uid', {}, 'thumb_uid', {})",
                    image_ref("image_uid"),
                    image_ref("thumb_uid")
                )
            } else if entity == "category" && event == "UPDATE" {
                let head = head_value("category", &key);
                format!("json_object(
                    'name', CASE WHEN OLD.name COLLATE BINARY IS NOT NEW.name THEN NEW.name ELSE {head} ->> '$.name' END,
                    'color', CASE WHEN OLD.color IS NOT NEW.color THEN NEW.color ELSE {head} ->> '$.color' END,
                    'sort_order', CASE WHEN OLD.sort_order IS NOT NEW.sort_order THEN NEW.sort_order ELSE {head} ->> '$.sort_order' END)")
            } else {
                snapshot(columns, row)
            };
            let filter_head = head_filter(entity, &key);
            tx.execute_batch(&format!(
                "CREATE TEMP TRIGGER sync_{table}_{event} AFTER {event} ON main.{table}
                 WHEN {JOURNAL_ACTIVE}
                   AND NOT EXISTS(SELECT 1 FROM sync_applying) {when} {filter}
                 BEGIN
                   {dependencies}
                   INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at, payload)
                   SELECT next_seq, device || ':' || next_seq, device, next_seq,
                     (SELECT change_id FROM sync_change AS ch WHERE entity = '{entity}' AND {filter_head} ORDER BY seq DESC LIMIT 1),
                     '{entity}', {row}.{uid}, {op}, {rev}, CAST(unixepoch('subsec') * 1000 AS INTEGER),
                     CASE WHEN {op} = 'put' THEN {payload} ELSE 'null' END
                   FROM (
                     SELECT MAX(COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0),
                                COALESCE((SELECT MAX(seq) FROM sync_change), 0)) + 1 AS next_seq,
                       (SELECT value FROM meta WHERE key = 'device_id') AS device
                   );
                 END;"
            ))?;
        }
    }
    let paste_card = card_can_publish("NEW.kind", "NEW.uid");
    let paste_count = "CASE WHEN NEW.kind NOT IN (3, 4) THEN NEW.paste_count ELSE
        CAST(MIN(9223372036854775807, COALESCE((SELECT MAX(n) FROM (
            SELECT json_extract(payload, '$.count') AS n FROM sync_change WHERE entity = 'paste' AND uid = NEW.uid
            UNION ALL SELECT json_extract(COALESCE(payload ->> '$.value', payload), '$.paste_count') FROM sync_change
                WHERE entity = 'item' AND uid = NEW.uid
        )), 0) + (NEW.paste_count - OLD.paste_count)) AS INTEGER) END";
    tx.execute_batch(&format!(
        "CREATE TEMP TRIGGER sync_paste_update AFTER UPDATE OF paste_count ON main.item
         WHEN NEW.paste_count > OLD.paste_count AND NEW.deleted_at IS NULL AND {paste_card}
           AND {JOURNAL_ACTIVE} AND NOT EXISTS(SELECT 1 FROM sync_applying)
         BEGIN
           INSERT INTO sync_change(seq, change_id, origin_device, origin_seq, entity, uid, op, rev, at, payload)
           SELECT n, device || ':' || n, device, n, 'paste', NEW.uid, 'put', 1,
             CAST(unixepoch('subsec') * 1000 AS INTEGER), json_object('count', {paste_count})
           FROM (SELECT MAX(COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'sync_change'), 0),
                            COALESCE((SELECT MAX(seq) FROM sync_change), 0)) + 1 AS n,
                 (SELECT value FROM meta WHERE key = 'device_id') AS device);
         END;"
    ))?;
    Ok(())
}

fn install_legacy_records(tx: &rusqlite::Transaction<'_>, root: &std::path::Path, recover: Option<crate::hooks::Recover>) -> Result<()> {
    let has_payload: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('sync_change') WHERE name = 'payload')",
        [],
        |row| row.get(0),
    )?;
    if !has_payload {
        // 开发预览的索引没有历史正文；旧事件保持 NULL，不假造旧载荷。
        tx.execute_batch("ALTER TABLE sync_change ADD COLUMN payload TEXT")?;
    }
    // 保留旧冲突记录和本地卡片，停止展示已经退出同步范围的待裁决记录。
    tx.execute(
        "UPDATE sync_conflict SET resolved_at = ?1, choice = 'file_sync_retired'
         WHERE resolved_at IS NULL AND (entity = 'files' OR
            (entity IN ('item', 'note', 'top', 'paste') AND (
                EXISTS(SELECT 1 FROM item WHERE uid = sync_conflict.uid AND kind = 4)
                OR EXISTS(SELECT 1 FROM sync_change AS card
                    WHERE card.entity = 'item' AND card.uid = sync_conflict.uid AND card.op = 'put'
                    AND CASE WHEN json_valid(card.payload) THEN
                        COALESCE(card.payload ->> '$.value', card.payload) ->> '$.kind' = 4 END)
                OR (remote_json ->> '$.payload') ->> '$.kind' = 4
                OR (remote_json ->> '$.payload') ->> '$.value.kind' = 4
            )))",
        [super::now_ms()],
    )?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS sync_change_asset_sha
         ON sync_change(json_extract(payload, '$.sha256')) WHERE entity = 'asset' AND op = 'put';
         CREATE INDEX IF NOT EXISTS sync_change_card_seed ON sync_change(
           (payload ->> '$.kind'), substr(payload ->> '$.text', 1, 128)
         ) WHERE entity = 'item' AND op = 'put' AND parent_change_id IS NULL;
         CREATE TEMP TABLE sync_applying (active INTEGER NOT NULL);",
    )?;
    if let Some(recover) = recover {
        recover(&tx, root)?;
    }
    Ok(())
}
