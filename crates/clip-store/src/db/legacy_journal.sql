-- 仅用于已有旧日志的库和迁移测试。
CREATE TABLE IF NOT EXISTS lan_scope_state (
  device_row INTEGER PRIMARY KEY,
  revision INTEGER NOT NULL DEFAULT 0,
  examined INTEGER NOT NULL DEFAULT 0,
  batch_after INTEGER,
  batch_end INTEGER,
  batch_revision INTEGER
);

CREATE TABLE IF NOT EXISTS lan_scope_skip (
  device_row INTEGER NOT NULL,
  direction TEXT NOT NULL CHECK (direction IN ('send', 'receive')),
  change_id TEXT NOT NULL,
  origin_device TEXT NOT NULL,
  entity TEXT NOT NULL,
  uid TEXT NOT NULL,
  reason TEXT NOT NULL,
  seq INTEGER NOT NULL,
  batch_end INTEGER NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY(device_row, direction, change_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS lan_scope_skip_id ON lan_scope_skip(direction, change_id);
CREATE INDEX IF NOT EXISTS lan_scope_skip_entity ON lan_scope_skip(direction, entity, uid);

CREATE TABLE IF NOT EXISTS sync_change (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  change_id TEXT NOT NULL UNIQUE,
  origin_device TEXT NOT NULL,
  origin_seq INTEGER NOT NULL,
  parent_change_id TEXT,
  entity TEXT NOT NULL,
  uid TEXT NOT NULL,
  op TEXT NOT NULL CHECK (op IN ('put', 'del')),
  rev INTEGER NOT NULL,
  at INTEGER NOT NULL,
  payload TEXT,
  UNIQUE (origin_device, origin_seq)
);
CREATE INDEX IF NOT EXISTS sync_change_entity ON sync_change(entity, uid, seq DESC);

-- 保留线上 UID 和事件原样，本机卡片仍用原有主键。
CREATE TABLE IF NOT EXISTS sync_card_alias (
  remote_uid TEXT PRIMARY KEY,
  local_uid TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_card_alias_local ON sync_card_alias(local_uid);

-- 已认领的等价首版留在日志里，但不取代本机当前版本。
CREATE TABLE IF NOT EXISTS sync_card_equivalent (
  change_id TEXT PRIMARY KEY,
  same_as TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_cursor (
  device_row INTEGER PRIMARY KEY,
  push_seq INTEGER NOT NULL DEFAULT 0,
  pull_seq INTEGER NOT NULL DEFAULT 0,
  remote_head TEXT,
  remote_change_id TEXT,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_conflict (
  id INTEGER PRIMARY KEY,
  entity TEXT NOT NULL,
  uid TEXT NOT NULL,
  local_rev INTEGER NOT NULL,
  remote_rev INTEGER NOT NULL,
  local_json TEXT NOT NULL,
  remote_json TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  resolved_at INTEGER,
  choice TEXT
);
CREATE INDEX IF NOT EXISTS sync_conflict_open ON sync_conflict(resolved_at);

CREATE TRIGGER IF NOT EXISTS sync_v2_guard_v1_append
BEFORE INSERT ON sync_change
WHEN EXISTS (SELECT 1 FROM sync_cutover)
BEGIN
    SELECT RAISE(ABORT, 'v1 sync journal is read-only');
END;
