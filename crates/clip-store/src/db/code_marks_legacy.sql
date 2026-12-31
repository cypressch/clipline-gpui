-- 代码标记独立于正文同步日志。NULL 表示显式文字，空串表示未知语言。
ALTER TABLE item_code_mark ADD COLUMN clock INTEGER NOT NULL DEFAULT 0;
ALTER TABLE item_code_mark ADD COLUMN author TEXT NOT NULL DEFAULT '';
CREATE TABLE IF NOT EXISTS code_mark_outbox (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  uid TEXT NOT NULL, digest TEXT NOT NULL, clock INTEGER NOT NULL,
  author TEXT NOT NULL, language TEXT
);
CREATE TABLE IF NOT EXISTS code_mark_cursor (
  stream TEXT PRIMARY KEY, seq INTEGER NOT NULL
);
