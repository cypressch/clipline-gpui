use rusqlite::{Connection, Result, Transaction};

// 先清引用者，再清日志与字段级模式主记录。固定白名单禁止触及业务表或 v1 水位。
const TABLES: &[&str] = &[
    "sync_dav_confirmed",
    "sync_field_dav_seen",
    "sync_manual_dav_change",
    "sync_entity_head",
    "sync_field_conflict",
    "sync_setting_applied",
    "sync_field",
    "sync_scope_skip",
    "sync_field_change",
    "sync_field_cursor",
    "sync_manual_publish",
    "sync_cutover",
];
// 旧版本留下的兼容、冻结、暂存与退役表；新库不再创建，旧库按存在与否清理。
const LEGACY_TABLES: &[&str] = &[
    "sync_v2_stage_field",
    "sync_v2_stage_skip",
    "sync_v2_stage",
    "sync_v2_freeze",
    "sync_v2_claim_seen",
    "sync_v2_retirement",
    "sync_compat_attempt_vote",
    "sync_compat_vote",
    "sync_compat_bootstrap",
    "sync_compat_join",
    "sync_compat_upload",
    "sync_compat_observed",
    "sync_compat_handoff",
    "sync_dav_control_pending",
];
const META: &str = "(key GLOB 'sync_v2_*' OR key GLOB 'sync_compat_*'
    OR key GLOB 'dav_bundle_v2/*' OR key GLOB 'sync_dav_compat:*'
    OR key GLOB 'sync_dav_field_level:*' OR key = 'sync_settings_scope_boundary_v2')";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub v2_rows: u64,
    pub unresolved_v1: u64,
}

fn exists(conn: &Connection, table: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
}

pub fn count(conn: &Connection) -> Result<Counts> {
    let mut v2_rows = 0;
    for table in TABLES {
        v2_rows += conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })? as u64;
    }
    for table in LEGACY_TABLES {
        if exists(conn, table)? {
            v2_rows += conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })? as u64;
        }
    }
    v2_rows += conn.query_row(
        &format!("SELECT count(*) FROM meta WHERE {META}"),
        [],
        |r| r.get::<_, i64>(0),
    )? as u64;
    let unresolved_v1 = if exists(conn, "sync_conflict")? { conn.query_row(
        "SELECT count(*) FROM sync_conflict WHERE resolved_at IS NULL",
        [],
        |r| r.get::<_, i64>(0),
    )? as u64 } else { 0 };
    Ok(Counts {
        v2_rows,
        unresolved_v1,
    })
}

pub fn clear(tx: &Transaction<'_>, discard_unresolved_v1: bool) -> Result<Counts> {
    let mut counts = Counts::default();
    for table in TABLES {
        counts.v2_rows += tx.execute(&format!("DELETE FROM {table}"), [])? as u64;
    }
    for table in LEGACY_TABLES {
        if exists(tx, table)? {
            counts.v2_rows += tx.execute(&format!("DELETE FROM {table}"), [])? as u64;
        }
    }
    counts.v2_rows += tx.execute(&format!("DELETE FROM meta WHERE {META}"), [])? as u64;
    if discard_unresolved_v1 && exists(tx, "sync_conflict")? {
        counts.unresolved_v1 =
            tx.execute("DELETE FROM sync_conflict WHERE resolved_at IS NULL", [])? as u64;
    }
    Ok(counts)
}
