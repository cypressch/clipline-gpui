-- v6：本地同步元数据。口令、密钥和 WebDAV 凭据不进 SQLite。
CREATE TABLE IF NOT EXISTS sync_device (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('lan', 'webdav')),
  device_uid TEXT NOT NULL,
  name TEXT NOT NULL,
  addr TEXT,
  port INTEGER,
  pubkey TEXT,
  url TEXT,
  username TEXT,
  path TEXT,
  secret_ref TEXT,
  scope TEXT NOT NULL DEFAULT '{}',
  direction TEXT NOT NULL DEFAULT 'both',
  enabled INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'idle',
  last_seen INTEGER,
  last_sync INTEGER,
  last_ping INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  UNIQUE (kind, device_uid)
);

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

CREATE TABLE IF NOT EXISTS sync_object (
  device_row INTEGER NOT NULL DEFAULT 0,
  chunk_bytes INTEGER NOT NULL DEFAULT 0,
  sha256 TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  chunks INTEGER NOT NULL DEFAULT 1,
  state TEXT NOT NULL DEFAULT 'local',
  remote_id TEXT,
  updated_at INTEGER NOT NULL,
  error TEXT,
  PRIMARY KEY (device_row, sha256, chunk_bytes)
);

CREATE TABLE IF NOT EXISTS sync_chunk (
  device_row INTEGER NOT NULL DEFAULT 0,
  chunk_bytes INTEGER NOT NULL DEFAULT 0,
  sha256 TEXT NOT NULL,
  idx INTEGER NOT NULL,
  bytes INTEGER NOT NULL,
  state TEXT NOT NULL DEFAULT 'todo',
  etag TEXT,
  updated_at INTEGER,
  error TEXT,
  PRIMARY KEY (device_row, sha256, chunk_bytes, idx)
);

CREATE TABLE IF NOT EXISTS sync_task (
  id INTEGER PRIMARY KEY,
  device_row INTEGER NOT NULL,
  direction TEXT NOT NULL,
  phase TEXT NOT NULL,
  cursor TEXT,
  total INTEGER NOT NULL DEFAULT 0,
  done INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL DEFAULT 'running',
  error TEXT,
  started_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_task_state ON sync_task(state);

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

CREATE TABLE IF NOT EXISTS sync_log (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  level TEXT NOT NULL,
  text TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS manual_media_task (
  device_row INTEGER NOT NULL,
  sha256 TEXT NOT NULL,
  chunk_bytes INTEGER NOT NULL CHECK (chunk_bytes > 0),
  transport TEXT NOT NULL CHECK (transport IN ('lan', 'dav')),
  direction TEXT NOT NULL CHECK (direction IN ('send', 'receive')),
  offer_id TEXT NOT NULL,
  card_uid TEXT NOT NULL,
  local_card_id INTEGER,
  manifest BLOB NOT NULL,
  total_bytes INTEGER NOT NULL CHECK (total_bytes >= 0),
  state TEXT NOT NULL CHECK (state IN ('waiting','accepted','running','paused',
    'interrupted','verifying','publishing','complete','failed','cancelling','cancelled','declined')),
  dest_root TEXT,
  dest_identity BLOB,
  staging_name TEXT,
  staging_identity BLOB,
  retry_count INTEGER NOT NULL DEFAULT 0 CHECK (retry_count >= 0),
  error_code TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (device_row, sha256, chunk_bytes, transport, direction, offer_id),
  UNIQUE (device_row, transport, direction, offer_id)
);

CREATE TABLE IF NOT EXISTS manual_media_part (
  device_row INTEGER NOT NULL,
  sha256 TEXT NOT NULL,
  chunk_bytes INTEGER NOT NULL,
  transport TEXT NOT NULL,
  direction TEXT NOT NULL,
  offer_id TEXT NOT NULL,
  idx INTEGER NOT NULL CHECK (idx >= 0),
  rel_path TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('file','dir')),
  file_sha256 TEXT,
  bytes INTEGER NOT NULL CHECK (bytes >= 0),
  done_bytes INTEGER NOT NULL DEFAULT 0 CHECK (done_bytes BETWEEN 0 AND bytes),
  state TEXT NOT NULL CHECK (state IN ('pending','staged','verified','publish_intent','published')),
  source_path TEXT,
  source_identity BLOB,
  staged_rel TEXT,
  final_rel TEXT,
  publish_identity BLOB,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (device_row, sha256, chunk_bytes, transport, direction, offer_id, idx),
  FOREIGN KEY (device_row, sha256, chunk_bytes, transport, direction, offer_id)
    REFERENCES manual_media_task (device_row, sha256, chunk_bytes, transport, direction, offer_id),
  CHECK ((kind = 'dir' AND bytes = 0 AND file_sha256 IS NULL) OR
         (kind = 'file' AND file_sha256 IS NOT NULL))
);
-- 主库维持 foreign_keys = OFF，手动媒体关系由局部触发器兜底。
CREATE TRIGGER IF NOT EXISTS manual_media_part_parent BEFORE INSERT ON manual_media_part
WHEN NOT EXISTS (SELECT 1 FROM manual_media_task AS t WHERE
  (t.device_row,t.sha256,t.chunk_bytes,t.transport,t.direction,t.offer_id) =
  (NEW.device_row,NEW.sha256,NEW.chunk_bytes,NEW.transport,NEW.direction,NEW.offer_id))
BEGIN SELECT RAISE(ABORT, 'manual media part requires task'); END;
