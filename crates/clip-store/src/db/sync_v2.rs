//! v2 字段级同步的本地日志表与公共入口。
use rusqlite::{Connection, Result};

pub mod baseline;
pub mod cleanup;
pub mod log;
pub mod manual;
pub(super) mod triggers;

pub fn v1_writable(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sync_cutover)",
        [],
        |row| row.get(0),
    )
}

pub fn ensure_v1_writable(conn: &Connection) -> Result<()> {
    if !v1_writable(conn)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_field_mode_blocks_v1_writes_and_other_modes_allow_them() {
        let db = crate::db::Db::open_at(std::path::Path::new(":memory:")).unwrap();
        let conn = db.connection();
        assert!(v1_writable(conn).unwrap());
        conn.execute(
            "INSERT INTO sync_cutover(singleton,cutover_id,state,seed_lane,frozen_digest)
             VALUES(1,'fixture','active','seed',zeroblob(32))",
            [],
        )
        .unwrap();
        assert!(!v1_writable(conn).unwrap());
        assert!(ensure_v1_writable(conn).is_err());
    }
}
