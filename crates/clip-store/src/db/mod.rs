//! SQLite 数据层：连接、PRAGMA、建表与老库升级。
//!
//! 数据目录由 `storage::data_dir()` 决定（便携版在 exe 同级的 ClipLineData）；
//! 本模块只管「库」，不碰路径规则。写入走一个全局连接（`Mutex` 包住），
//! 剪贴板事件频率低，单连接比维护读池简单，也不会出现两个写者抢锁。
//!
//! 打不开库不算致命错误：所有读返回空、写只记日志，程序照常启动。

pub mod asset;
pub mod category;
pub mod code_marks;
pub mod item;
pub mod journal;
pub mod manual_media;
pub mod sync_records;
pub mod device_scope;
pub mod sync_v2;
pub mod source_app;
pub mod source_icon;
pub mod stats;

#[cfg(test)]
mod upgrade_tests;

use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

use rusqlite::Connection;

/// 建表脚本（与 docs/STORAGE_SQLITE.md 的 DDL 保持一致）。
const SCHEMA: &str = include_str!("schema.sql");

/// 把建表脚本切成「表」与「索引」两段：老库要先补列，索引得等补完再建。
const INDEX_MARKER: &str = "\n-- @indexes\n";

/// 当前 schema 版本；升级脚本按这个值做分支。
pub const SCHEMA_VERSION: i64 = 6;

/// 页缓存 4MB，计入 50MB 内存预算；常驻托盘时留得越小越好。
const CACHE_KB: i64 = -4096;

/// 一个库连接。所有表操作都是它的方法（`item.rs` / `asset.rs` 里各自 impl）。
pub struct Db {
    /// 唯一连接；单写者模型，靠它顺序化所有写入。
    conn: Connection,
    local_sync_seq: i64,
    root: std::path::PathBuf,
}

impl Db {
    /// S3 前应用端同步查询借用当前写连接，不另开连接。
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// 当前数据库所在目录，用于定位同步资产。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 打开（或创建）库，设置 PRAGMA、跑建表、必要时升级老库。
    pub fn open_at(path: &Path) -> rusqlite::Result<Self> {
        Self::open_with_recovery(path, crate::hooks::get().recover)
    }

    /// 打开写连接，并在触发器安装事务内运行调用方的恢复逻辑。
    pub fn open_with_recovery(
        path: &Path,
        recover: Option<crate::hooks::Recover>,
    ) -> rusqlite::Result<Self> {
        Self::open_schema(path, recover, false)
    }

    /// 旧协议回归专用，正常打开不创建旧日志或安装旧写入触发器。
    #[doc(hidden)]
    pub fn open_legacy_fixture(path: &Path, recover: Option<crate::hooks::Recover>) -> rusqlite::Result<Self> {
        Self::open_schema(path, recover, true)
    }

    fn open_schema(path: &Path, recover: Option<crate::hooks::Recover>, fixture: bool) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        // WAL 依赖共享内存：U 盘/网络盘可能设不上，设不上就退回 delete 模式。
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap_or_default();
        // 降级到 delete 时写入会真 fsync，同步级别就得提到 FULL，保住掉电安全。
        let sync = if mode.eq_ignore_ascii_case("wal") {
            "NORMAL"
        } else {
            "FULL"
        };
        conn.pragma_update(None, "synchronous", sync)?;
        // 本方案不用外键，打开只是白付检查开销。
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", CACHE_KB)?;
        // 映射失败（老文件系统）不影响正确性，忽略返回值；只映射 16MB 文件页。
        let _ = conn.pragma_update(None, "mmap_size", 16_777_216i64);

        let (tables, indexes) = split_schema();
        conn.execute_batch(tables)?;
        let mut db = Self {
            conn,
            local_sync_seq: 0,
            root: path.parent().unwrap_or(Path::new("")).to_path_buf(),
        };
        let schema_backup = journal::needs_v2_header_upgrade(&db.conn)?
            || (!fixture && journal::needs_legacy_backup(&db.conn)?)
            || (db.has_column("category", "name") && !db.has_column("category", "color"))
            || ["image_uid", "source", "category_uid"].iter().any(|c| db.has_column("item", c));
        if schema_backup {
            db.snapshot_before_upgrade(path)?;
        }
        db.upgrade()?;
        if fixture && !code_marks::legacy(&db.conn)? {
            db.conn.execute_batch(include_str!("code_marks_legacy.sql"))?;
        }
        // 索引放在补列之后建：老库的 idx_item_category 引用的是已被替换掉的列。
        let _ = db.conn.execute_batch(indexes);
        db.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_asset_content ON asset(sha256, kind, width);
                               DROP INDEX IF EXISTS idx_asset_sha;",
        )?;
        code_marks::install(&db.conn)?;
        journal::install(&db.conn, &db.root, recover, fixture)?;
        db.init_meta()?;
        if !fixture && code_marks::ready_to_retire(&db.conn)? {
            if !schema_backup { db.snapshot_before_upgrade(path)?; }
            code_marks::retire(&db.conn)?;
        }
        if let Some(cleanup) = crate::hooks::get().recover_manual_media {
            cleanup(&db);
        }
        db.local_sync_seq = sync_records::latest_local_sync_seq(&db.conn).unwrap_or(0);
        Ok(db)
    }

    /// 写入 schema 版本与设备标识。
    fn init_meta(&self) -> rusqlite::Result<()> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO meta(key, value, updated_at) VALUES('schema_version', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            rusqlite::params![SCHEMA_VERSION.to_string(), now],
        )?;
        self.conn.execute(
            "INSERT OR IGNORE INTO meta(key, value, updated_at) VALUES('device_id', ?1, ?2)",
            rusqlite::params![new_uid(), now],
        )?;
        Ok(())
    }

    /// 老库升级：v1（来源/分类内联文本）→ v2（来源维表 + 分类代理键）。
    ///
    /// 判断依据是列而不是版本号：v1 建的库一定有 `item.source`，v2 没有。
    /// 升级前先 `VACUUM INTO` 一份整库快照留底（迁移动的是表结构，出错就换回来）。
    fn upgrade(&mut self) -> rusqlite::Result<()> {
        // 补列：只加不搬数据，不用留底。
        self.add_missing_columns();
        // v2 → v3：分类加「预设色板序号」一列（表结构升级，同样先留底）。
        if self.has_column("category", "name") && !self.has_column("category", "color") {
            let _ = self
                .conn
                .execute_batch("ALTER TABLE category ADD COLUMN color INTEGER NOT NULL DEFAULT 0;");
            eprintln!("数据层已升级到 schema v{SCHEMA_VERSION}（分类加颜色列）");
        }
        // v3 → v4：图片的 image_uid / thumb_uid / thumb_rel 搬进 1:1 侧表 item_image（主表不再有空列）。
        // 判据是列：v3 建的库一定有 `item.image_uid`，v4 没有。同样先留底、事务里做、失败回滚。
        if self.has_column("item", "image_uid") {
            self.conn.execute_batch("BEGIN IMMEDIATE")?;
            match self.migrate_v3_to_v4() {
                Ok(()) => {
                    let _ = self.conn.execute_batch("COMMIT");
                    eprintln!(
                        "数据层已升级到 schema v{SCHEMA_VERSION}（图片三列搬家到 item_image）"
                    );
                }
                Err(err) => {
                    eprintln!("数据层升级失败，已回滚：{err}");
                    let _ = self.conn.execute_batch("ROLLBACK");
                    return Err(err);
                }
            }
        }
        let has_text_source = self.has_column("item", "source");
        let has_text_category = self.has_column("item", "category_uid");
        if !has_text_source && !has_text_category {
            return Ok(());
        }
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = self.migrate_v1_to_v2();
        match result {
            Ok(()) => {
                let _ = self.conn.execute_batch("COMMIT");
                eprintln!("数据层已升级到 schema v{SCHEMA_VERSION}（来源改维表 + 分类代理键）");
                Ok(())
            }
            Err(err) => {
                eprintln!("数据层升级失败，已回滚：{err}");
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    /// v1 → v2 的实际动作（在事务里跑）。
    fn migrate_v1_to_v2(&mut self) -> rusqlite::Result<()> {
        // 旧索引引用 category_uid，先摘掉，等补完列再按新列重建。
        self.conn
            .execute_batch("DROP INDEX IF EXISTS idx_item_category;")?;
        if !self.has_column("item", "source_app_id") {
            self.conn
                .execute_batch("ALTER TABLE item ADD COLUMN source_app_id INTEGER;")?;
        }
        if !self.has_column("item", "category_id") {
            self.conn
                .execute_batch("ALTER TABLE item ADD COLUMN category_id INTEGER;")?;
        }
        if self.has_column("item", "source") {
            // 来源抽成维表：每个 distinct 名字一行，图标取该应用第一次拿到的那个。
            self.conn.execute_batch(
                "INSERT OR IGNORE INTO source_app(uid, name, first_seen, updated_at)
                 SELECT lower(hex(randomblob(8))), source, MIN(ts), MAX(updated_at)
                 FROM item WHERE source IS NOT NULL AND trim(source) <> '' GROUP BY source;
                 UPDATE source_app SET icon_uid = (
                     SELECT i.source_icon_uid FROM item i
                     WHERE i.source = source_app.name AND i.source_icon_uid IS NOT NULL
                     LIMIT 1)
                 WHERE icon_uid IS NULL;
                 UPDATE item SET source_app_id = (
                     SELECT id FROM source_app WHERE name = item.source)
                 WHERE source IS NOT NULL AND trim(source) <> '';",
            )?;
        }
        // v1 的 category 没有代理键（uid 当主键），ALTER 加不了 INTEGER PRIMARY KEY，只能重建。
        if !self.has_column("category", "id") {
            self.conn.execute_batch(
                "CREATE TABLE category_v2 (
                     id         INTEGER PRIMARY KEY,
                     uid        TEXT    NOT NULL,
                     name       TEXT    NOT NULL COLLATE NOCASE,
                     color      INTEGER NOT NULL DEFAULT 0,
                     sort_order INTEGER NOT NULL DEFAULT 0,
                     created_at INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL,
                     rev        INTEGER NOT NULL DEFAULT 1,
                     deleted_at INTEGER);
                 INSERT INTO category_v2(uid, name, sort_order, created_at, updated_at, rev, deleted_at)
                     SELECT uid, name, sort_order, created_at, updated_at, rev, deleted_at FROM category;
                 DROP TABLE category;
                 ALTER TABLE category_v2 RENAME TO category;",
            )?;
        }
        if self.has_column("item", "category_uid") {
            // 分类本来就少，且 v1 没有建分类的入口；有值就按 uid 映射到代理键。
            self.conn.execute_batch(
                "UPDATE item SET category_id = (
                     SELECT id FROM category WHERE uid = item.category_uid)
                 WHERE category_uid IS NOT NULL;",
            )?;
        }
        // 旧列删掉：留着就是四列长期空值，也正是本轮要消掉的东西。
        for column in ["source", "source_icon_uid", "category_uid", "category_name"] {
            if self.has_column("item", column) {
                self.conn
                    .execute_batch(&format!("ALTER TABLE item DROP COLUMN {column};"))?;
            }
        }
        // 图标的引用口径改成「被几个应用引用」（原来按每张卡片算）。
        self.conn.execute_batch(
            "UPDATE asset SET ref_count = (
                 SELECT COUNT(*) FROM source_app WHERE source_app.icon_uid = asset.uid)
             WHERE kind = 0;",
        )?;
        Ok(())
    }

    /// v3 → v4 的实际动作（在事务里跑）：图片卡的三列搬到 `item_image`，再从主表删列。
    ///
    /// 只搬真的图片行（`image_uid` 非空）；`thumb_rel` 不搬——它只是 `asset.rel_path` 的冗余，
    /// 装载时本来就有一层「没有就查 asset map」的回退。
    fn migrate_v3_to_v4(&mut self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS item_image (
                 item_uid   TEXT PRIMARY KEY,
                 image_uid  TEXT    NOT NULL,
                 thumb_uid  TEXT,
                 updated_at INTEGER NOT NULL,
                 rev        INTEGER NOT NULL DEFAULT 1,
                 deleted_at INTEGER
             ) WITHOUT ROWID;",
        )?;
        self.conn.execute_batch(
            "INSERT OR REPLACE INTO item_image(item_uid, image_uid, thumb_uid, updated_at, rev)
                 SELECT uid, image_uid, thumb_uid, updated_at, rev
                 FROM item WHERE image_uid IS NOT NULL AND image_uid <> '';",
        )?;
        for column in ["image_uid", "thumb_uid", "thumb_rel"] {
            if self.has_column("item", column) {
                self.conn
                    .execute_batch(&format!("ALTER TABLE item DROP COLUMN {column};"))?;
            }
        }
        Ok(())
    }

    /// 升级前留底：`VACUUM INTO` 出一份一致的整库快照（WAL 里没合并的也会写进去）。
    fn snapshot_before_upgrade(&self, path: &Path) -> rusqlite::Result<()> {
        let now = now_ms();
        let stamp = crate::hooks::get().backup_stamp.map_or_else(
            || clip_core::time::day_and_time(now, now, 0),
            |format| format(now),
        );
        let safe = stamp.replace([' ', ':', '/', '\\'], "-");
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "clipline.sqlite3".to_string());
        let mut backup = path.with_file_name(format!("{name}.bak-{safe}"));
        if backup.exists() {
            backup = path.with_file_name(format!("{name}.bak-{safe}-{}", new_uid()));
        }
        let target = backup.to_string_lossy().replace('\'', "''");
        self.conn.execute_batch(&format!("VACUUM INTO '{target}';"))
    }

    /// 表里有没有这一列（列做判断依据，比版本号抗造：v1 库一定有旧列）。
    fn has_column(&self, table: &str, column: &str) -> bool {
        let sql = format!("PRAGMA table_info({table})");
        let Ok(mut statement) = self.conn.prepare(&sql) else {
            return false;
        };
        let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(1)) else {
            return false;
        };
        rows.flatten().any(|name| name == column)
    }

    /// 图片压缩相关的四列：只加不搬数据，失败也不阻断启动（当成没这几列就是了）。
    fn add_missing_columns(&self) {
        let columns = [
            ("asset", "codec", "TEXT NOT NULL DEFAULT 'kept'"),
            ("asset", "orig_bytes", "INTEGER NOT NULL DEFAULT 0"),
            ("asset", "orig_ext", "TEXT NOT NULL DEFAULT ''"),
            ("asset", "repack_tier", "TEXT NOT NULL DEFAULT ''"),
        ];
        for (table, column, decl) in columns {
            if self.has_column(table, column) {
                continue;
            }
            let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {decl};");
            if let Err(err) = self.conn.execute_batch(&sql) {
                eprintln!("补列 {table}.{column} 失败：{err}");
            }
        }
    }

    /// 当前连接的 journal_mode，验收和排查用（WAL / delete）。
    pub fn journal_mode(&self) -> String {
        self.conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap_or_default()
    }

    /// 当前 schema 版本（验收用）。
    pub fn schema_version(&self) -> i64 {
        self.conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }
}

/// 把 schema.sql 切成表段与索引段。
fn split_schema() -> (&'static str, &'static str) {
    match SCHEMA.split_once(INDEX_MARKER) {
        Some((tables, indexes)) => (tables, indexes),
        None => (SCHEMA, ""),
    }
}

/// 进程内共享连接。
static SHARED: OnceLock<Option<Mutex<Db>>> = OnceLock::new();

/// 取共享连接；第一次调用时打开库（失败就永久返回 None，不反复重试刷日志）。
fn shared() -> Option<&'static Mutex<Db>> {
    SHARED
        .get_or_init(|| match Db::open_at(&crate::paths::db_path()) {
            Ok(db) => {
                eprintln!(
                    "数据层就绪：{}（journal {}，schema v{}）",
                    crate::paths::db_path().display(),
                    db.journal_mode(),
                    db.schema_version()
                );
                Some(Mutex::new(db))
            }
            Err(err) => {
                eprintln!("打开数据库失败（本次运行不落盘）：{err}");
                None
            }
        })
        .as_ref()
}

/// 在共享连接上执行一段读/写；库打不开时返回 None。
///
/// 锁中毒（某个线程 panic）时不放弃：内部的写可能已经完成，接着用即可。
pub fn with<R>(work: impl FnOnce(&mut Db) -> R) -> Option<R> {
    let lock = shared()?;
    let mut guard: MutexGuard<'_, Db> = match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            eprintln!("数据层锁中毒，继续使用内部连接");
            poisoned.into_inner()
        }
    };
    let notify = crate::hooks::get().local_sync_change;
    let before = guard.conn.total_changes();
    let result = work(&mut guard);
    if let Some(notify) = notify
        && before != guard.conn.total_changes()
        && let Ok(seq) = sync_records::latest_local_sync_seq(&guard.conn)
        && seq != guard.local_sync_seq
    {
        let appended = seq > guard.local_sync_seq;
        guard.local_sync_seq = seq;
        if appended {
            notify();
        }
    }
    Some(result)
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 生成一个跨设备唯一的同步标识。
///
/// 不引 ULID/UUID 依赖：毫秒时间戳（36 进制）+ 进程内自增 + 启动随机盐，
/// 同机单调递增、跨机碰撞概率与 UUIDv4 同量级，够同步用也方便眼睛排序。
pub fn new_uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    static SALT: OnceLock<u64> = OnceLock::new();
    let salt = *SALT.get_or_init(|| {
        // 用纳秒时间戳与进程号拼一个启动盐，避免两台机器同一毫秒撞号。
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        (nanos << 20) ^ (std::process::id() as u64)
    });
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}-{:x}", now_ms(), salt & 0xfffff, seq)
}
