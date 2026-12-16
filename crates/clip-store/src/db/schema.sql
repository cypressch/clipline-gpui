-- ClipLine-GPUI 数据层 schema v4
-- 约定：
--  · 一律不建 FOREIGN KEY，关联由代码保证；注释写「本表.列 → 目标表.列」
--  · 时间统一 Unix 毫秒（INTEGER）；布尔用 INTEGER 0/1
--  · uid 是同步标识，id 只是本机行号/代理键，不参与同步
--  · 冗余列都在注释里写了它替掉了哪次查询（空间换时间）
--  · 文件后半段的索引单独一段：升级老库要先补列再建索引，所以拆两次执行

-- 元信息：单例键值。key = schema_version / device_id / sync_watermark …
CREATE TABLE IF NOT EXISTS meta (
  key        TEXT PRIMARY KEY,     -- 键名
  value      TEXT NOT NULL,        -- 值（统一按文本存，数值使用时再解析）
  updated_at INTEGER NOT NULL      -- 最后写入时间（Unix 毫秒）
) WITHOUT ROWID;

-- 来源应用维表：同一程序只一行（实测 208 张卡只有 22 种来源）。
-- 卡片只存代理键，图标也只在这个应用上登记一次（ref_count = 被几个应用引用）。
CREATE TABLE IF NOT EXISTS source_app (
  id         INTEGER PRIMARY KEY,  -- 代理键 → item.source_app_id；本机自增，不参与同步
  uid        TEXT    NOT NULL,     -- 同步标识（ULID），跨设备唯一
  name       TEXT    NOT NULL,     -- 进程名（去扩展名），如 Code / WindowsTerminal
  icon_uid   TEXT,                 -- → asset.uid；取不到图标时为 NULL
  first_seen INTEGER NOT NULL,     -- 首次见到的时间（Unix 毫秒）
  updated_at INTEGER NOT NULL,     -- 最后修改时间（Unix 毫秒）
  rev        INTEGER NOT NULL DEFAULT 1, -- 本地修订号，同步用
  deleted_at INTEGER               -- 软删除墓碑；NULL = 存活
);

-- 剪贴板卡片主表：一条记录一行，列表/分页/搜索都只读这张表
CREATE TABLE IF NOT EXISTS item (
  id              INTEGER PRIMARY KEY,          -- 本机行号（插入时给毫秒级 id），不参与同步
  uid             TEXT    NOT NULL,             -- 同步标识，跨设备唯一
  kind            INTEGER NOT NULL,             -- 类型：0 文字 / 1 链接 / 2 颜色 / 3 图片 / 4 文件
  text            TEXT    NOT NULL DEFAULT '',  -- 正文全文；文件卡存路径换行串；图片卡为空串
  preview         TEXT    NOT NULL DEFAULT '',  -- 【冗余】正文前 160 字（去换行），列表渲染不用翻溢出页
  text_len        INTEGER NOT NULL DEFAULT 0,   -- 【冗余】正文字符数，卡片字数徽标不用读全文
  content_hash    INTEGER NOT NULL DEFAULT 0,   -- 去重指纹（64 位哈希，对 kind+'\0'+text 求值）
  ts              INTEGER NOT NULL,             -- 记录时间（Unix 毫秒），列表排序主键
  pinned          INTEGER NOT NULL DEFAULT 0,   -- 0/1 收藏；收藏卡不参与保留期清理与上限淘汰
  paste_count     INTEGER NOT NULL DEFAULT 0,   -- 粘贴次数（复制回剪贴板时 +1）
  last_pasted_at  INTEGER,                      -- 最后一次粘贴时间（Unix 毫秒）；NULL = 从未粘贴
  source_app_id   INTEGER,                      -- 来源应用 → source_app.id；NULL = 没记来源（含关掉显示开关）
  category_id     INTEGER,                      -- 分类（单选）→ category.id；NULL = 未分类
  file_count      INTEGER NOT NULL DEFAULT 0,   -- 【冗余】文件数 → COUNT(item_file.*)，画「+N 个」不联表
  updated_at      INTEGER NOT NULL,             -- 本行最后修改时间（Unix 毫秒），同步水位
  rev             INTEGER NOT NULL DEFAULT 1,   -- 本行本地修订号，同步冲突比较用
  deleted_at      INTEGER,                      -- 软删除墓碑（Unix 毫秒）；NULL = 存活
  CHECK (kind BETWEEN 0 AND 4)
);

-- 代码标记独立于正文同步日志。NULL 表示显式文字，空串表示未知语言。
CREATE TABLE IF NOT EXISTS item_code_mark (
  uid TEXT NOT NULL, digest TEXT NOT NULL, clock INTEGER NOT NULL,
  author TEXT NOT NULL, language TEXT, PRIMARY KEY(uid, digest)
);
CREATE TABLE IF NOT EXISTS code_mark_outbox (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  uid TEXT NOT NULL, digest TEXT NOT NULL, clock INTEGER NOT NULL,
  author TEXT NOT NULL, language TEXT
);
CREATE TABLE IF NOT EXISTS code_mark_cursor (
  stream TEXT PRIMARY KEY, seq INTEGER NOT NULL
);

-- 图片卡的资源引用：一对一，只有图片卡才有行（v4 从 item 的三列搬出来，主表不再有空列）
CREATE TABLE IF NOT EXISTS item_image (
  item_uid   TEXT PRIMARY KEY,                -- → item.uid；一卡一行
  image_uid  TEXT    NOT NULL,                -- 原图 → asset.uid（文件在磁盘，表里不存二进制）
  thumb_uid  TEXT,                            -- 缩略图（宽 ≤300）→ asset.uid；没补时 NULL
  updated_at INTEGER NOT NULL,                -- 最后修改时间（Unix 毫秒）
  rev        INTEGER NOT NULL DEFAULT 1,      -- 本地修订号，同步用
  deleted_at INTEGER                          -- 软删除墓碑；NULL = 存活
) WITHOUT ROWID;

-- 文件卡的多路径（文件卡一条 item 对应 N 行）
CREATE TABLE IF NOT EXISTS item_file (
  item_uid    TEXT    NOT NULL,               -- → item.uid；删卡时同事务按此列删
  pos         INTEGER NOT NULL,               -- 顺序（0 起），还原拖进来的文件顺序
  path        TEXT    NOT NULL,               -- 绝对路径（UTF-8）
  path_key    TEXT    NOT NULL,               -- 【冗余】小写规范化路径，查「这张卡里有没有它」不用现场转小写
  is_dir      INTEGER NOT NULL DEFAULT 0,     -- 【冗余】0 文件 / 1 目录，渲染不用每帧 stat
  exists_flag INTEGER NOT NULL DEFAULT 1,     -- 【冗余】上次校验时是否存在，渲染不用每帧 exists()
  PRIMARY KEY (item_uid, pos)
) WITHOUT ROWID;

-- 卡片备注：一对一，独立成表，正文不进 item 热行
CREATE TABLE IF NOT EXISTS item_note (
  item_uid   TEXT PRIMARY KEY,                -- → item.uid；一卡一备注
  body       TEXT NOT NULL,                   -- 备注正文（支持多行）
  updated_at INTEGER NOT NULL,                -- 最后修改时间（Unix 毫秒）
  rev        INTEGER NOT NULL DEFAULT 1,      -- 本地修订号，同步用
  deleted_at INTEGER                          -- 清空备注也留墓碑给同步
) WITHOUT ROWID;

-- 自定义分类（卡片为单选：item.category_id 单值指向这里，无中间表）
CREATE TABLE IF NOT EXISTS category (
  id         INTEGER PRIMARY KEY,             -- 代理键 → item.category_id；4 字节整数，比 uid 串窄
  uid        TEXT    NOT NULL,                -- 同步标识，跨设备唯一
  name       TEXT    NOT NULL COLLATE NOCASE, -- 显示名；大小写不敏感
  color      INTEGER NOT NULL DEFAULT 0,      -- 预设色板序号（跟随主题派生，不存 #RRGGBB）
  sort_order INTEGER NOT NULL DEFAULT 0,      -- 自定义排序（升序，拖拽排序重写这一列）
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  rev        INTEGER NOT NULL DEFAULT 1,
  deleted_at INTEGER
);

-- 图片 / 图标 / 缩略图的元数据。文件在磁盘，表里只有路径与指纹
CREATE TABLE IF NOT EXISTS asset (
  uid        TEXT PRIMARY KEY,                -- 同步标识
  sha256     TEXT    NOT NULL,                -- 内容指纹 = 磁盘文件名；同一张图只落一份
  kind       INTEGER NOT NULL,                -- 0 来源图标 / 1 原图 / 2 缩略图
  rel_path   TEXT    NOT NULL,                -- 相对数据根目录，如 data/images/3f/<sha256>.png
  mime       TEXT    NOT NULL DEFAULT 'image/png',
  width      INTEGER NOT NULL DEFAULT 0,      -- 像素宽
  height     INTEGER NOT NULL DEFAULT 0,      -- 像素高
  bytes      INTEGER NOT NULL DEFAULT 0,      -- 文件字节数
  ref_count  INTEGER NOT NULL DEFAULT 1,      -- 【冗余】被引用次数：图标 = 多少个应用用，原图 = 多少张卡片用
  codec      TEXT    NOT NULL DEFAULT 'kept', -- kept 原字节 / lossless WebP 无损 / lossy WebP 有损
  orig_bytes INTEGER NOT NULL DEFAULT 0,      -- 压缩前的字节数（未压则为 0，卡片上展示节省量用）
  orig_ext   TEXT    NOT NULL DEFAULT '',     -- 压缩前的扩展名
  repack_tier TEXT   NOT NULL DEFAULT '',     -- 上次按哪个档位评估过；与当前档位相同就不重扫
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  rev        INTEGER NOT NULL DEFAULT 1,
  deleted_at INTEGER,
  CHECK (kind BETWEEN 0 AND 2)
);

-- 置顶与收藏独立，按卡片 UID 关联。
CREATE TABLE IF NOT EXISTS item_top (
  item_uid   TEXT PRIMARY KEY,
  topped_at  INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  rev        INTEGER NOT NULL DEFAULT 1,
  deleted_at INTEGER
) WITHOUT ROWID;

-- @indexes
CREATE INDEX IF NOT EXISTS idx_item_top_order ON item_top(topped_at) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_item_uid      ON item(uid);
-- 主列表：只扫存活行，pinned 优先 + ts 倒序；keyset 分页与上限淘汰共用
CREATE INDEX IF NOT EXISTS idx_item_live     ON item(pinned DESC, ts DESC, id DESC) WHERE deleted_at IS NULL;
-- 去重：替代原来的线性扫描
CREATE INDEX IF NOT EXISTS idx_item_dedupe   ON item(kind, content_hash) WHERE deleted_at IS NULL;
-- 分类视图（按分类筛卡片）；分类改名不用回填 item
CREATE INDEX IF NOT EXISTS idx_item_category ON item(category_id, ts DESC) WHERE deleted_at IS NULL;
-- 同步拉水位
CREATE INDEX IF NOT EXISTS idx_item_sync     ON item(updated_at);
-- 存量重压：按档位找还没评估过的原图（只扫存活行）
CREATE INDEX IF NOT EXISTS idx_asset_repack  ON asset(repack_tier) WHERE deleted_at IS NULL AND kind = 1;
-- 来源应用按名字去重（upsert 靠它）
CREATE UNIQUE INDEX IF NOT EXISTS idx_source_app_name ON source_app(name);
CREATE UNIQUE INDEX IF NOT EXISTS idx_source_app_uid  ON source_app(uid);
CREATE UNIQUE INDEX IF NOT EXISTS idx_category_uid ON category(uid);
CREATE UNIQUE INDEX IF NOT EXISTS idx_category_name ON category(name) WHERE deleted_at IS NULL;
-- 不同设备可能给同一份图片分配不同 UID；复用字节但保留各自的版本链。
CREATE INDEX IF NOT EXISTS idx_asset_content ON asset(sha256, kind, width);
CREATE INDEX IF NOT EXISTS idx_asset_gc ON asset(ref_count) WHERE deleted_at IS NULL;
