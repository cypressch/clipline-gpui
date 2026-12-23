# 数据层重构：JSON → SQLite3（方案 + 建表）

> 状态：**P1 已落地（2026-11-26）**，P2–P4 待做。落地口径与验收证据见 docs/IMPLEMENTATION.md 16.11 节。
> 本轮拍板：① 分类**单选** ② 上限**默认 1w 且可配置** ③ 迁移**首次启动提示一次、点了才迁、旧 JSON 改名留底**
> 新增前提：发行形态是**便携版**，数据跟着 exe 走（§2）。

## 本机收纳袋（16.81–16.83）

- 普通单卡和多选删卡在同一事务写入 `item.deleted_at`、递增 `item.rev`，并写入 `meta` 的 `local_trash:<item.uid>` 标记。同步删除已存在的卡片使用相同标记并保留附件；未知卡片的删除只进入同步日志，不创建 `item` 行。收纳袋只列标记版本与卡片版本相符的条目，同步去重保留的旧行不进入收纳袋。
- 移入收纳袋期间保留原卡及图片引用。恢复会清除删除标记，重新发布卡片与现有图片关系。彻底删除在同一事务内逐条校验确认时的版本，任何一条不匹配即取消整批。随后沿用现有引用清理与孤儿回收。
- 实现见 [收纳事务](../crates/clip-store/src/db/item/trash.rs) 和 [实施记录 16.83](implementation/2026-12-23.md#1683-云同步计时与收纳袋)。下文 P1 硬删为早期实现记录。

## 0｜结论

1. 存储换成 SQLite（`rusqlite` + bundled，已在本机 MSVC 环境编译通过，内置 SQLite 3.54.1）。
2. 表 7 张：`item` / `item_image` / `item_file` / `item_note` / `category` / `asset` / `meta`。**不建外键**，关联由代码保证；注释写清 `本表.列 → 目标表.列`。
3. 分类**单选**：`item.category_id` 一个代理键指向 `category.id`，不做映射表；分类名渲染时查内存 map，不冗余列。
4. 来源走**维表** `source_app`：卡片只存 `item.source_app_id`（可空整数），图标挂在应用行上、每个应用只登记一次。
4. 图片与图标**不进表**：内容寻址文件放在 `ClipLineData\data\{images,icons}` + `asset` 表只存元数据与引用计数。
5. 上限 **`max_items` 可配、默认 `0`（不限制）**（`settings.json`，`#[serde(default)]`），列表走 keyset 分页，写入走单行增量。
6. 数据根目录改为 **exe 同级 `ClipLineData`**（便携），不再默认写 `%APPDATA%`；旧数据只作迁移源，读一次、不写。
7. 同步走「行级 `uid` + `rev` + `updated_at` + 墓碑」，图片按 sha256 按需补传，不整文件传。
8. 分 4 期落地：**P1 落库已完成** → P2 内存瘦身 → P3 备注/分类/粘贴次数 → P4 同步。每期单独验收、单独回退。

> **实现与本文的差异（以代码为准，2026-11-26 落地时记录）**
> - `asset.ref_count` 的语义定为「被多少张卡片引用」：**登记文件本身不计引用**，插卡 +1、删卡 -1，这样 GC 判据（== 0）才准；
> - P1 删除是硬删，`deleted_at` 墓碑留给 P4 同步；
> - 缩略图（`thumb_uid` / `thumb_rel` / `AssetKind::Thumb`）P1 未启用，列与约束已就位，P2 再加；
> - 迁移提示窗高度 440 → 540：加了「上一代 data.json」两行后，440 会裁掉底部按钮；
> - `data.json` 不再产生，导入后只留 `data.json.bak-<时间戳>`。

## 1｜现状与基线（本机真机实测，Rust + rusqlite bundled）

现行写法（`clipboard/mod.rs`）：每次剪贴板变化 → `serde_json::to_string_pretty` 全量序列化 → 覆盖写 `data.json`；启动 → 全量读入内存；去重 → 线性扫 `Vec`；渲染文件卡 → 每帧 `path.exists()`。

| 场景 | 现在（data.json 全量） | SQLite 方案 |
| --- | --- | --- |
| 启动加载 1w 条（含全文） | 读 8.4MB + 解析 **11.8ms** | 全量 14.2ms／首屏 300 条 **0.23ms** |
| 每次复制/删卡/收藏写盘 | 序列化 8.3ms + 落盘 3.3ms ≈ **11.6ms，写 8.4MB** | 单行写入 **0.06ms** |
| 去重查找 | 线性扫 1w 条 | 索引命中，含在单行写入内 |
| 10w 条时每次复制 | 序列化 85.8 + 落盘 69.2 = **155ms，写 84.8MB** | 单行 **0.21ms** |
| 10w 条启动 | 读 84.8MB + 解析 **138ms** | 全量 188ms（可只取首屏 0.18ms） |
| 占盘（1w / 10w） | 8.4MB / 84.8MB | 13.4MB / 134MB（≈1.6×，索引与页开销） |

读数口径：`node:sqlite` 与 Rust `rusqlite 0.43（bundled, SQLite 3.54.1）` 双跑，WAL + `synchronous=NORMAL`；数据为造出来的 1w/10w 条，正文 60–460 字、含 2% 两万字长文本，类型混排。**不是 app 内实测**。

诚实的一句：1w 条时 JSON 还没到「解析卡死」（解析 12ms），真正撑不住的是**每次动作都全量重写 8MB 起**（一天几百次复制就是 GB 级写放大）和**只能整文件同步**；10w 条后两边差距才变成数量级。

## 2｜便携式数据目录

产品形态是便携版：双击 exe 就能用，数据落在 **exe 所在目录**，不写 `%APPDATA%`。

```
<exe 所在目录>\
  clipline-gpui.exe
  ClipLineData\
    clipline.sqlite3          # 主库（+ 运行时 clipline.sqlite3-wal / -shm）
    settings.json             # 配置（仍是 JSON，见 §9）
    data\
      images\<xx>\<sha256>.png          # 剪贴板图片原图（xx = sha256 前两位，256 桶）
      images\thumb\<xx>\<sha256>-<w>.png # 卡片用缩略图（宽 ≤300）
      icons\<sha256>.png                # 来源应用图标
    log\
      clipline.log            # 运行日志（现有 log_file 机制改这个位置）
      clipline.log.1          # 滚动备份
```

要点：

- **落点**：`std::env::current_exe()` 的父目录 + `ClipLineData`。已实测：中文 + 空格路径正常，`cwd` 在别处（如 `%TEMP%`）时仍精确落到 exe 目录——快捷方式、开机自启、拖到别的盘都不会跑偏。
- **回落**：便携盘可能是只读（exe 放在 `Program Files`、只读 U 盘、光盘镜像）。建目录或写文件失败时回落 `%LOCALAPPDATA%\ClipLineData`，启动日志与托盘提示各一次；**不允许因为写不了数据目录就打不开程序**。优先级：`CLIPLINE_DATA_DIR` 环境变量 → 指针文件 → exe 同级 → `%LOCALAPPDATA%`。
- **指针文件（数据目录迁移）**：在「数据管理 → 数据位置」点「迁移…」后，整目录复制到新位置，并写 `%LOCALAPPDATA%\ClipLine\data-dir.txt`（一行绝对路径）。启动时按它找数据，指针指向的盘不在了就继续往下回落。只复制不移动，旧目录原样留着；要改回去就删掉指针文件。数据目录是进程启动时定死的（`OnceLock`），所以迁移后必须重启才生效。
- **沙箱**：现在测试靠改 `APPDATA`，改便携后那招就失效了（数据不再跟 APPDATA 走）。新的沙箱开关是 `CLIPLINE_DATA_DIR=<临时目录>`，验收脚本与单测统一用它，禁止对真实 exe 目录跑测试。
- **日志**：沿用现有 `platform/log_file.rs`（`SetStdHandle` 接管 stdout/stderr，`println!` 不用改），只把路径换成 `ClipLineData\log\clipline.log`，2MB 滚成 `.1`。日志沿用现有约定：只记类型与规模，不落剪贴板原文。
- **WAL 与可移动介质**：WAL 依赖共享内存，网络盘/部分 FAT32 U 盘上 `journal_mode=WAL` 会设置失败。**失败不算错**：读回实际 journal_mode，若降级为 `delete`，把 `synchronous` 提到 `FULL`（少几次写的性能，换掉电安全），日志记一行。
- **多实例**：已有 `single_instance`，正常只跑一个；真出现第二个进程时靠 `busy_timeout=3000` 排队，不会互相损坏。
- **换 exe 位置** = 默认换一套数据（每个目录独立）。托盘已有「打开数据目录」，设置页的「数据管理 → 数据位置」是同一个入口，旁边多了「迁移…」（复制到新目录 + 写指针）。
- **便携≠同步**：U 盘插到另一台机器 = 另一台机器的数据；跨机同步仍走 §8。

## 3｜驱动与连接口径

- 依赖：`rusqlite = { version = "0.43", features = ["bundled"] }`。bundled 自带 SQLite 源码，不受系统 sqlite 影响；已验证本机 `cc`/MSVC 能编（首次 ~80s）。
- 不用 `sqlx`（拉 tokio + 编译期数据库校验，过度设计）；不用 `turso/limbo`（太新）。
- 连接：进程内 **2 条**——1 条写连接（`Mutex` 包住），1 条只读连接（列表/搜索）。WAL 下读不挡写。
- 启动 PRAGMA：
  ```sql
  PRAGMA journal_mode = WAL;      -- 读写并发；设置失败按 §2 降级处理
  PRAGMA synchronous = NORMAL;    -- WAL 下掉电最多丢最后几次写；降级成 delete 时改 FULL
  PRAGMA foreign_keys = OFF;      -- 本方案不用外键，打开只是白付检查开销
  PRAGMA busy_timeout = 3000;     -- 写锁排队 3s，不直接报 SQLITE_BUSY
  PRAGMA temp_store = MEMORY;
  PRAGMA cache_size = -4096;      -- 页缓存 4MB（算进 50MB 预算）
  PRAGMA mmap_size = 16777216;    -- 16MB 映射（U 盘上设不进去就算了，不影响正确性）
  ```
- 内存账：页缓存 4MB + 索引层 ~3MB（1w）+ 图片解码缓存 ≤24MB（绳窗与独立预览窗各 12MB）+ 基础运行，硬指标 **50MB**（`maintenance::MEMORY_BUDGET`）。启动时不创建主窗，空闲时工作集与专用工作集由系统回收；数据管理页按专用工作集统计，超出硬指标时自己标出超出量。
- 落盘节奏：一次剪贴板事件 = 一个事务（插 `item` + `item_file` + `asset` 引用计数），不做全库重写。
- 位置：`app/src/storage/db/`（`mod.rs` 连接与 PRAGMA，`schema.sql` 用 `include_str!`，`item.rs`/`category.rs`/`asset.rs`/`sync.rs` 分表）。`clipboard` 只调 `storage::db::*`，不直接见 `rusqlite` 类型。

## 4｜加载与写入路径

- 启动：只装「索引层」——`id/uid/kind/preview/text_len/ts/pinned/paste_count/source_app_id/category_id/thumb_rel/file_count`，外加两张维表（`source_app` 几十行、`asset` 几百行）在内存里做成 map，1w 条约 3MB；全文 `text` 不进内存。
- 全文按需：预览/编辑/复制时按 `item.id` 取一行（0.1ms 级）。
- 分页：`ORDER BY pinned DESC, ts DESC, id DESC` 走 `idx_item_live`，keyset 游标（不用 OFFSET）。
- 搜索：先查内存索引层，未命中再 `WHERE text LIKE '%q%'` + 输入 120ms 防抖；10w 条再上 FTS5 trigram（预留，不现在做）。
- 上限：`settings.max_items`（默认 10000，范围 1000–200000）。超限时按 `pinned` 优先、`ts` 最旧淘汰，**收藏卡永不淘汰**。

## 5｜表结构（SQLite 3，已在本机实际执行通过）

```sql
-- ClipLine-GPUI 数据层 schema v2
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

-- 图片卡的资源引用：一对一，只有图片卡才有行（v4 从 item 的三列搬出来）
CREATE TABLE IF NOT EXISTS item_image (
  item_uid   TEXT PRIMARY KEY,                -- → item.uid；一卡一行
  image_uid  TEXT    NOT NULL,                -- 原图 → asset.uid（文件在磁盘，表里不存二进制）
  thumb_uid  TEXT,                            -- 缩略图（宽 ≤300）→ asset.uid；没补时 NULL
  updated_at INTEGER NOT NULL,
  rev        INTEGER NOT NULL DEFAULT 1,
  deleted_at INTEGER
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
  sort_order INTEGER NOT NULL DEFAULT 0,      -- 自定义排序（升序）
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
  orig_bytes INTEGER NOT NULL DEFAULT 0,      -- 压缩前的字节数（没压为 0）
  orig_ext   TEXT    NOT NULL DEFAULT '',     -- 压缩前的扩展名（没压为空）
  repack_tier TEXT   NOT NULL DEFAULT '',     -- 上次按哪个档位评估过；与当前档位相同就跳过重压
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  rev        INTEGER NOT NULL DEFAULT 1,
  deleted_at INTEGER,
  CHECK (kind BETWEEN 0 AND 2)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_item_uid      ON item(uid);
-- 主列表：只扫存活行，pinned 优先 + ts 倒序；keyset 分页与上限淘汰共用
CREATE INDEX IF NOT EXISTS idx_item_live     ON item(pinned DESC, ts DESC, id DESC) WHERE deleted_at IS NULL;
-- 去重：替代原来的线性扫描
CREATE INDEX IF NOT EXISTS idx_item_dedupe   ON item(kind, content_hash) WHERE deleted_at IS NULL;
-- 分类视图（按分类筛卡片）；分类改名不用回填 item
CREATE INDEX IF NOT EXISTS idx_item_category ON item(category_id, ts DESC) WHERE deleted_at IS NULL;
-- 同步拉水位
CREATE INDEX IF NOT EXISTS idx_item_sync     ON item(updated_at);
-- 来源应用按名字去重（upsert 靠它）
CREATE UNIQUE INDEX IF NOT EXISTS idx_source_app_name ON source_app(name);
CREATE UNIQUE INDEX IF NOT EXISTS idx_source_app_uid  ON source_app(uid);
CREATE UNIQUE INDEX IF NOT EXISTS idx_category_uid ON category(uid);
CREATE UNIQUE INDEX IF NOT EXISTS idx_category_name ON category(name) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_asset_sha ON asset(sha256, kind, width);
CREATE INDEX IF NOT EXISTS idx_asset_gc ON asset(ref_count) WHERE deleted_at IS NULL;
-- 存量重压：只找还没按当前档位评估过的原图
CREATE INDEX IF NOT EXISTS idx_asset_repack ON asset(repack_tier) WHERE deleted_at IS NULL AND kind = 1;
```

关联一览（全部由代码维护，无外键）：

| 从 | 到 | 说明 |
| --- | --- | --- |
| `item_file.item_uid` | `item.uid` | 一卡多行，`pos` 定序 |
| `item_note.item_uid` | `item.uid` | 一对一，没备注就没有行 |
| `item_image.item_uid` | `item.uid` | 一对一；只有图片卡有行（v4 起） |
| `item.category_id` | `category.id` | 多对一（单选）；分类名走内存 map，不冗余 |
| `item.source_app_id` | `source_app.id` | 多对一；卡片只存整数代理键 |
| `source_app.icon_uid` | `asset.uid` | 图标每个应用登记一次，`ref_count` = 被几个应用引用 |
| `item_image.image_uid` / `thumb_uid` | `asset.uid` | 原图/缩略图，按卡片数计引用；路径统一走启动时载入的 asset map |

## 6｜冗余字段逐条理由（空间换时间）

1. **`item.preview`**：卡片只显示前 19–24 字，但正文可能两万字。不冗余就得把溢出页读进内存再截断——列表 300 行就是几百 KB 无效读取；冗余 160 字/行，1w 条约 1.6MB。
2. **`item.text_len`**：卡片「N 字」徽标要字数。不冗余就得读全文算 `chars().count()`（两万字那条每次渲染都算一遍）。冗余 8 字节。
4. ~~`item.thumb_rel`~~：v4 已删。它冗余的是 `asset.rel_path`，但装载时本来就在建 asset 全表 map（`image_uid → 路径` 也靠它），省不下一次查询；留在主表反而多一列长期空值。
5. **`item.file_count`**：卡片画「+N 个文件」。不冗余就每张文件卡 `COUNT(item_file)`；冗余 8 字节，插入时同事务写入。
6. **`item_file.path_key`**：Windows 路径大小写不敏感，查「这张卡里有没有这个文件」要统一小写比较，避免每次查询现场 `to_lowercase`。
7. **`item_file.is_dir`**：文件卡要区分文件夹图标。不冗余就得渲染时 `is_dir()`（一次 stat）。
8. **`item_file.exists_flag`**：现在渲染时每帧 `path.exists()`，实测 300 条路径一次 6.5ms——60fps 的帧预算 16.7ms，光这个吃掉四成。改为缓存值：启动后台批量校验、复制/删除卡时更新，渲染零 IO。**代价**：最多一个刷新周期内状态可能过期（置灰只是提示，可接受）。
9. **`asset.ref_count`**：GC 时判断「还有没有人用」。不冗余就用三条 `NOT EXISTS` 子查询（`image_uid`/`thumb_uid`/`source_icon_uid` 各要一个索引）——三索引拖慢每次插入，而 GC 是低频后台活。计数在插入/删除卡的同一事务里加减，不会漂。

明确**不做**的冗余：分类卡片计数（`COUNT` 足够快）、`kind` 中文名、分类名快照（改名会逼出一次上万行 UPDATE，改成内存 map）、来源名字/图标快照（都在 `source_app` 维表里）、`paste_count` 每设备明细（见 §8 取舍）。

## 7｜图片与图标（不进表）

目录见 §2。写入、读取、回收：

- **入库压缩**：落盘前按档位重编码（见 §7.1）。`sha256` 取的是**压缩后**的字节，路径扩展名跟着变（一般就是 `.webp`），`asset.mime` 由扩展名派生；`item.text` 仍是用户看到的原名，搜索不受影响。
- **写入**（一次剪贴板事件内）：拿到的字节先算 sha256 → 查 `asset(sha256, kind, width)`：命中则 `ref_count += 1` 复用；未命中写同目录 `.tmp` 再 `rename`（原子，不留半张图）→ 生成缩略图（宽 ≤300）同样落盘 → 同事务写 `item_image(image_uid, thumb_uid)`。
  同一张图复制两次只落一份文件（内容寻址天然去重）；来源图标按 exe 抽一次大图标，同名只导一次。
- **读取**：卡片渲染缩略图，预览浮层/另存原图；纹理进 GPUI 前过 LRU（≤64MB 硬指标）。表里没有二进制，`img()` 直接吃文件路径。
- **为什么不塞 BLOB**：① 撑大 db 与 WAL，一次 checkpoint 要搬几 MB 大块，写延迟抖；② 读 BLOB 要在内存里再拷一份；③ 删卡想回收空间必须 `VACUUM` 整库，文件删掉即释放；④ 同步时图片按 sha256 按需传，db 保持小。
- **GC**：启动后台线程扫 `ref_count = 0` 且 `created_at` 超 7 天的 `asset` → 删文件 + 删行（同一事务）。删卡时三个引用点各减一。

### 7.1 入库压缩

体积上限属于外部约束（WebDAV 单文件与单次上传都有天花板），图片原样落盘等于把上限交给剪贴板。所以入库前先按档位重编码：

| 档位 | 行为 |
| --- | --- |
| 无损（默认） | PNG / BMP / 静态 GIF → WebP 无损，编完回读逐像素比对；JPEG、16bit PNG、动图、AVIF、超过 1600 万像素的一律留原字节 |
| 高保真 | 同上，但走 WebP q90；JPEG 与 WebP 也重编码 |
| 更小 | 同上，走 WebP q80 |

- 编完没比原件小、解码失败、像素缓冲区对不上：一律保留原字节，`codec` 记 `kept`。
- 内存：解码后的 RGBA 复用摄取路径本来就要算像素哈希的那一份，不重复解码；1600 万像素上限是照 40.5MP 实测（有损 615MB、无损 403MB）反推的闸门，超过就干脆不解。
- 存量图片不跟随档位自动变，靠设置页的「重压」后台任务逐张评估（可中断、失败跳过、单张独立事务）；评估过的图记 `repack_tier`，同档位不再重扫，切档位才会重新排队。
- 换字节的顺序是「写新文件 → 改行 → 删旧文件」，旧文件仍有存活行共享同一个 `sha256` 时不删。

- **安全**：文件名只由 hex/数字组成；`rel_path` 拼绝对路径前校验只允许 `[0-9a-f/.\-]` 且不含 `..`。便携版尤其要防「U 盘里被塞了 `..\..\Windows\...` 的路径」。

## 8｜同步（不在本期实现，表结构先留位）

- 同步键是 `uid`，本机 `id` 不参与。`rev` 每次本地修改 `+1`，`updated_at` 取当前毫秒；`deleted_at` 做墓碑（不留墓碑就传不出「删除」）。
- 拉取：`SELECT * FROM item WHERE updated_at > :watermark`，逐行比较 `(updated_at, rev, device_id)` 取新者（LWW）；推送时对端同规则合并。
- 流水位存在 `meta`；墓碑保留 30 天后物理删除。
- 图片：先比 `asset.sha256`，对端没有就按需传文件，不塞进 db。
- 时钟不可信：`meta.device_id` 参与 tiebreak，`updated_at` 只用于水位与粗排序。
- 已知取舍：`paste_count` 是累加型，LWW 会互相覆盖（多设备下计数可能回退）。本期容忍（它只是统计）；要准就加 `paste_count_by_device(uid, device_id, count)` 每设备一行、读时求和。
- 设置：本期仍留 `settings.json`（便携版多机同步时整份覆盖即可）。真要同步再迁进 `setting(key, value, updated_at)`，40 个字段零改造。

## 9｜迁移与兼容（按拍板：提示一次、点了才迁、旧文件留底）

现在有两代旧数据，都要能搬进便携目录：

| 来源 | 位置 | 说明 |
| --- | --- | --- |
| 本项目现版 | `%APPDATA%\clipline.chenclub.top\`（`data.json` / `images\` / `icons\` / `settings.json`） | 主力迁移源 |
| 便携旧包 | `<exe 目录>\ClipLineData\data.json`（若发过带 JSON 的便携包） | 同结构，直接读 |
| Tauri 旧版 | `%APPDATA%\com.clipline.app\settings.json` → 其 `data_dir` 指向的目录 | 走现有 `migrate/` 的 P-05 逻辑 |

流程（三条一致）：

1. 启动时探测上述位置，有数据且 `ClipLineData\clipline.sqlite3` 不存在 → 弹一次提示（条数 / 图片张数 / 来源路径），用户点「导入」才动手；点「以后不再提示」写 `.migrate.json` 标记。
2. 导入在**一个事务**内完成：`data.json.items[]` → `item` + `item_file` + `item_note`；`images\`/`icons\` 文件算 sha256 → 登记 `asset` → 回填三个 uid；`settings.json` 按现有合并规则（非默认值优先）写入便携目录。
3. 成功后旧 `data.json` 改名 `data.json.bak-<时间戳>`（**不删**），旧目录其余文件原样不动（只读原则）。
4. 失败 → 回滚事务、日志记一行、继续用旧的 JSON 路径启动，**不允许**出现「迁一半、两边都用不了」。
5. `data.json` 里的 `note` 字段（已下线的链接备注）有值就一并搬进 `item_note`——不展示，但不丢数据。

`settings.json` 本期仍是 JSON，新增字段：

| 字段 | 默认 | 说明 |
| --- | --- | --- |
| `max_items` | `0` | 卡片上限，`0` = 不限制，非零范围 100–200000；`#[serde(default = "default_max_items")]` |
| （不需要）`data_dir` | — | 便携版自动取 exe 同级，不提供手填；`CLIPLINE_DATA_DIR` 只给开发/测试用 |

## 10｜分阶段实施与验收

| 期 | 内容 | 验收 |
| --- | --- | --- |
| **P1 落库** | `storage/db/` + schema + 便携目录与回落 + 一次性迁移；`clipboard` 的读/写/去重/清理/收藏/删除/编辑改走 SQL；`max_items` 可配（默认 1w） | `check` 零告警、`test` 全过；`CLIPLINE_DATA_DIR` 沙箱灌 1w 条：冷启动 <800ms、复制延迟不劣化、旧 `data.json` 生成 `.bak`、库内条数与来源一致；真实 `%APPDATA%` 与真实 exe 目录都不碰 |
| **P2 内存瘦身** ✅ | 只装索引层（preview）、全文按 id 按需取、搜索走 DB + 120ms 防抖、卡片用缩略图（keyset 分页没做，见 IMPLEMENTATION 16.14） | 1w 条内存列表 **8.6MB**（老口径 79.8MB）、进程 Private 153MB / WS 175MB（老口径 380/403）、点击复制拿到 817 字全文未截断、搜索 115–170ms（**没到 20ms**，见 IMPLEMENTATION 16.14） |
| **P3 新功能** | 备注、自定义分类（单选）、粘贴次数（要 Design Critic 先出交互稿） | 备注增删改、分类增删改与改名回填、粘贴次数递增且重启不丢 |
| **P4 同步** | `uid/rev/墓碑` + 水位拉推 + 图片按 sha256 补传 | 双机双向：新增/编辑/删除/收藏/备注/分类都收敛；断网重连不重复不丢；Security Reviewer 过一遍 |

回退：P1/P2 只要保留旧 `data.json.bak` 与 `%APPDATA%` 原目录，退回旧版即恢复；便携目录可整包拷走。

P1 额外的三件必做验证（血的教训，漏了就是静默丢数据）：

1. 每一个写入口（新增/删除/收藏/编辑/清空）后立刻查库比对，防止「改了内存没落库」。
2. 杀进程（构建前必 `taskkill`）后重开：库不坏、WAL 能恢复、条数不回退。
3. 只读目录：把 exe 放进不可写目录，确认回落 `%LOCALAPPDATA%` 且程序能开、日志与提示正确。

## 11｜现有功能 → 表字段映射

| 现有功能 | 落点 |
| --- | --- |
| 五种卡片类型 | `item.kind` 0–4 |
| 文本 / 链接 / 颜色正文 | `item.text` + `preview` + `text_len` |
| 图片卡 | `item_image.image_uid` / `thumb_uid` + `asset` |
| 文件卡多路径 / 失效置灰 | `item_file.path` / `is_dir` / `exists_flag` |
| 收藏 | `item.pinned` |
| 来源应用名 / 图标 | `item.source` / `source_icon_uid` |
| 记录时间排序 / 保留期 | `item.ts` + `idx_item_live` |
| 去重置顶 / 整理合并 | `item.content_hash` + `idx_item_dedupe` |
| 编辑内容写回 | `item.text`/`preview`/`text_len`/`content_hash` 同事务更新 |
| 删除 | `item.deleted_at`（墓碑）+ 同事务删 `item_file`、减 `asset.ref_count` |
| 上限与分页 | `settings.max_items` + keyset 分页 |
| 旧版数据迁移 | §9 |
| **新增** 备注 | `item_note.body` |
| **新增** 自定义分类（单选） | `category` + `item.category_uid`/`category_name` |
| **新增** 粘贴次数 | `item.paste_count` + `last_pasted_at` |
| **新增** 数据同步 | `uid` / `rev` / `updated_at` / `deleted_at` / `meta.*` |
| **变更** 数据目录 | 便携 `ClipLineData`（§2） |

## 12｜风险与未验

- **未验**：app 内 bench（上面都是独立 spike）；150% DPI 下缩略图清晰度；`taskkill` 后 WAL 恢复；`mmap_size` 在 50MB 预算里的真实占用；U 盘（FAT32）上的 WAL 降级实测；不可写目录的回落实测。
- **风险 1**：P1 是全量落库，`clipboard/mod.rs` 的读写点有 8 处，漏改一处就是「改了 UI 不落库」→ 按 §10 的写后查库校验兜住。
- **风险 2**：便携目录 = 数据在 exe 旁边，用户把 exe 拖到别处就「换了套数据」。缓解：设置页/托盘「打开数据目录」+ 首次启动提示数据位置；不做自动搬。
- **风险 3**：`exists_flag` 过期会让置灰滞后，启动后补一次后台校验。
- **风险 4**：db 比 JSON 大 1.6 倍（索引与页开销），1w 条 13MB——空间换时间；要压体积可砍 `idx_item_ts`（已并进 `idx_item_live`）。
- **风险 5**：`libsqlite3-sys` 首次编译要 `cc`（本机通过，~80s）；crates.io 下载偶发 DNS 失败（本轮遇到两次），构建机建议预热 vendor 或配镜像。

## 13｜评估：来源 / 分类要不要单独拆表（2026-11-26，已拍板落地）

问题来自两条需求：① 设置 → 剪贴板要加「是否显示来源信息」，关掉后 `item` 的来源字段一直为空；② 分类不是必填项，带分类的卡片不会多。
评估口径：**性能优先、字段尽量少空值**。下面是 1w 条的真实测量（SQLite 3.49，WAL，`node:sqlite` + `dbstat` 统计页数；正文 60–460 字，来源填充率 78% 按真实库来，分类填充率 5%）。

### 13.1 三个写法

| 方案 | 来源放哪 | 分类放哪 | 列表 300 行 | 回填 100 行来源 | 清空全部来源 | item+侧表 字节 |
| --- | --- | --- | --- | --- | --- | --- |
| V1 内联（现状） | `item.source` / `source_icon_uid` | `item.category_uid` / `category_name` | 0.86ms | 2.4ms | **71ms** | 15.78MB |
| V1b 内联但全空 | 同上，全 NULL | 同上，全 NULL | — | — | — | **15.54MB** |
| V2 1:1 侧表 | `item_source(item_uid, app, icon)` | `item_category(item_uid, cat, name)` | 0.84ms | 2.1ms | **0.05ms** | 15.75MB |
| V3 维表 | `source_app(id, name, icon_uid)` + `item.source_app_id` | `category(id, uid, name)` + `item.category_id` | 0.80ms（join）／0.81ms（内存 map） | 14ms* | 76ms | 15.79MB |

\* V3 那一列 14ms 与 V1 的 2.4ms 是同一种单条 autocommit 写法，差值不像真实开销，按噪声处理，不作为结论。

**三个直接读数**

1. **空值几乎不花钱**：同样一张表，四个可空文本列「全空」15.52MB vs「全满」15.84MB —— 1w 行只差 0.3MB（2%），折合每行 32 字节。SQLite 里 NULL 只在记录头占 1 字节的 serial type，不占值区。**所以「避免空值」本身不是拆表的理由。**
2. **列表读性能三写法打平**：300 行 0.80–0.86ms，LEFT JOIN 两个侧表（300×2 次主键查找）在噪声内。拆分不会拖慢列表。
3. **唯一拉开差距的是「全表改一列」**：内联清空 1w 行 71ms（10w 条 ~0.7s，还要写穿 WAL）；侧表只动有值的 162 行 → 0.05ms。

**真实库现状**（`dist\ClipLineData\clipline.sqlite3`，208 条，只读打开）：162 条有来源（78%），但只有 **22 种**来源、平均 13.4 字符、全部来源文本合计 **2.1KB**；图标 `asset` 8 条、被引用 18 次；分类 0 条（功能未上）。

### 13.2 结论

**来源：改维表（`source_app`），不要 1:1 侧表。（已采纳，2026-11-26 落地，见 docs/IMPLEMENTATION.md 16.13）**
- 空间上拆不拆都没差（2.1KB / 0.5%），拆的理由不是省空间；
- 真正的收益是三条：① 图标从「每条卡片一次引用」变成「每个应用一次」（现库 18 次引用 → 8 条资源，1w 条时差距按来源数封顶而不是按卡片数增长）；② 来源是**有限枚举**，改名/换图标是改一行，不是回填 1w 行；③ 将来「按来源筛选 / 统计 / 同步」直接走小维表，且同步冲突面从 N 条卡片缩到 22 行；
- 关掉显示开关时 `item.source_app_id` 一直是 NULL，只占 8 字节整数位，不再是 13 字符文本 + uid 两列。

**分类：保持内联，不拆侧表。（已采纳：`category_id` 代理键 + 删掉 `category_name`）**
- 分类是用户数据不是枚举，1:1 侧表在列表查询里换来的只是 0.3MB/1w 行（约 2%），却要多一条写语句、多一条删除、同步多一行；
- 建议顺手做两件小改：`item.category_uid TEXT` → `item.category_id INTEGER`（4 字节代理键，比 20 多字节的 uid 串窄）；**删掉 `item.category_name` 冗余**——分类总共几十行，启动载入内存 map 就能渲染徽标，比冗余列更好（分类改名时不用批量 UPDATE 回填，等于又省掉一次 1w 行写）。

**显示开关：这是「采集开关」，不是表设计问题。**
- 关掉时不执行取进程 + 抽图标 + PNG 编码 + 落盘（每次复制省一遍 Win32 与一次文件写；具体毫秒数本轮没测），库里自然一直为空；
- 历史卡片的来源**不建议**跟着清：清了就是丢数据，而且「清空 1w 行 = 71ms + 写穿 WAL」是这个开关唯一会碰到全表的地方。要清就做成设置页里一次显式确认的动作。

**通用判据（给后面加字段用）**：SQLite 里不为 NULL 拆表；拆表要么为了「枚举/字典复用」（改名、图标、统计），要么为了「写放大」（大字段/高频改动单独一张），要么为了「同步粒度」。单看「可能为空」一律不拆。

### 13.3 如果采纳，改动范围（P3 一起做）

1. `source_app(id INTEGER PK, name TEXT NOT NULL, icon_uid TEXT, first_seen INTEGER, updated_at INTEGER)` + `UNIQUE(name)`；`item` 加 `source_app_id INTEGER`，删 `source` / `source_icon_uid`。
2. 采集侧：`clipboard/source.rs` 从「返回名字 + 图标」改成「upsert 一行 `source_app`，返回 id」；进程级缓存从 `exe → (path, uid)` 变成 `exe → source_app_id`。
3. 渲染侧：启动把 `source_app` 全表（几十行）载入内存 map，卡片徽标查 map，零 join。
4. 迁移：一次性 `SELECT DISTINCT source` 建维表并回填 `item.source_app_id`（208 行毫秒级，1w 行 ~70ms 的一次性操作），旧列保留一个版本后再删。
5. 设置：`settings.show_source: bool`（默认 true，`serde(default)`）；关掉 = 不采集 + 不渲染。
6. 分类：`category_uid` → `category_id`，删 `category_name`，改名不再回填。


### 13.4 图片三列（`image_uid` / `thumb_uid` / `thumb_rel`）要不要塞进 `text` / `preview`（2026-11-27，结论：不改）

用户提的写法：图片卡把 `preview` 存 thumb 的 asset uid、`text` 存原图的 asset uid（所谓「用不上的两列当引用用」），用来清掉三个只在图片行才用到的列；并问文件卡是否跟。

**真实库读数**（`dist\ClipLineData\clipline.sqlite3`，195 行活卡，只读打开）

| kind | 行数 | `text` 总字节 | `image_uid` | `thumb_uid` | `thumb_rel` |
| --- | --- | --- | --- | --- | --- |
| 0 文字 | 125 | 73,972（均值 591） | 0 | 0 | 0 |
| 1 链接 | 37 | 1,483 | 0 | 0 | 0 |
| 2 颜色 | 4 | 28 | 0 | 0 | 0 |
| 3 图片 | **4** | **0** | 72 B（4×18） | 72 B（4×18） | 356 B（4×89） |
| 4 文件 | 25 | 1,352 | 0 | 0 | 0 |

三个图片列全库合计 **500 字节**，占 282KB 库的 **0.18%**；图片行的 `text` / `preview` 本来就是 `''`（不是 NULL）。`text` 列全部 76,835 B，其中图片贡献 0。

**空值到底花不花钱（本次重量）**：3 个始终为 NULL 的 TEXT 列，50k 行×140 字正文，建两张表各自 VACUUM 后取文件尺寸：**都 15,802,368 B，差 0**；`dbstat` 的 payload 差 38.9 B/页 ≈ **3 B/行**（每个 NULL 在记录头占 1 字节 serial type），这部分被页内空隙吃掉了。结论与 §13 一致：**不为「可能有空列」改结构。**

**把 uid 塞进 `text` / `preview` 会坏什么（代码级，都是现成路径）**
1. **搜索被毒化**：`search_ids` 同时匹配 `text` 与 `preview`。实测关键字 `a` 现在命中 146 行，塞了 uid 之后图片行全部误命中（+4）；`ba3` 现在 0 命中，塞进去后 +4。短关键字（hex 高频字符）最容易中。
2. **`text` 的语义被拆成两种**：`text_of`（复制/预览/编辑取全文）、`cache_text`、`replace_all`（保留期清理时整表重插）、`text_len`、`content_hash` 都以「正文」为前提。塞 uid 后每个通用路径都要 `match kind` 再分支，等于把「一个字段一个语义」换成隐式编码——这类错误不会编译报错，只会在某个分支上错给用户。
3. **哈希语义漂移**：图片目前 `full_text = ""`，`content_hash` 恒为 `hash(Image, "")`；改成 uid 后 `replace_all` 重插会算出另一组哈希。今天图片去重走像素签名所以看不出问题，但这就是「以后某天莫名丢一张图」的种子。
4. **收益是 0**：省下的是 500B；花掉的是「每处读 `text` 的地方都要想想这是不是图片」。

**「预览要多查一张表」这笔账其实已经付了**：`load_items_in` 开头 `asset_paths()` 一次性把 `asset` 全表（22 行）读成内存 map，`image_uid → 路径` 就是这么解的；`thumb_rel` 的唯一作用是在这一步之前就能拿到缩略图路径，而且源码里**本来就写着空值回退**（`thumb_rel` 没写就按 `thumb_uid` 查 map）。换句话说：删掉 `thumb_rel` 也不会多一次查询。

**所以真正能做的只有两件小事（已做，无迁移）**
- `thumb_rel` 的空串不再当路径：以前 `Some("")` 会跳过回退、拼成数据根目录（现库有 2 行是这样，恰好是文字卡所以没暴露）；现在 `.filter(|rel| !rel.is_empty())` 回退到 asset map，写入侧也统一走 `empty_as_null`（`storage/db/item.rs`）。
- `thumb_rel` 这一列可选删（唯一真冗余，89 B/图片行）：删了走 map，代码只需去掉一列；也可以留着，代价就是那 356 字节。

**文件卡不照做**：`item_file` 已经是 1:N（25 张卡 → 25 行路径，多选拖入会有多行），`text` 存的是路径签名（均值 54 B）用于 `find_duplicate` 去重，搜索也已经 union `item_file.path_key`。把签名搬进子表会把「按路径去重」和「按路径搜索」两件事同时弄坏。

**如果将来真要拆，正确形状是一次到位的 1:1 侧表**：`item_image(item_uid PK, image_uid, thumb_uid)` + 批量 `images_by_item()`（跟现有 `files_by_item()` / `notes_by_item()` 同一套写法，一次查询、不做逐行 join），同时删 `thumb_rel`。触发条件应该是「图片占比高到要在 SQL 里按图统计/清理原图/单独同步图片元数据」，而不是「现在有三个列可能为空」。

**通用判据（补一条给后面加字段用）**：kind 专属的 payload 列（图片、文件、将来可能的富文本）**允许空**，不做隐式编码；要拆表的前提只有 §13 那三条（枚举复用 / 写放大 / 同步粒度），「空值多」永远不算。

---

## 14｜已定决定与要同步更新的文档

已定（本轮拍板）：

1. 分类**单选**，`item.category_uid` 单值，不做映射表。
2. 上限 `max_items` **可配、默认 `0`（不限制）**。
3. 迁移**提示一次、用户点确认才迁、旧 `data.json` 改名留底**。
4. 数据根目录 **便携 `ClipLineData`**（`clipline.sqlite3` + `settings.json` + `data\{images,icons}` + `log\`）。

实施落地时要一起改的文档（现在不改，避免与代码现状不一致）：

- `docs/IMPLEMENTATION.md`：16.11–16.19（数据层逐条落地与踩坑）。
- `docs/FEASIBILITY.md`：§12（路径 / 缩略图 / 迁移）、§14（P-01–P-10 留案）。
- `docs/ARCHITECTURE.md`：§2 依赖分层（新增 `storage/db`）、§3–4 文件组织与行数、§9 检查清单（沙箱从 `APPDATA` 改为 `CLIPLINE_DATA_DIR`）。

---

## 15｜v4：图片三列搬进 `item_image`（2026-11-27 用户拍板「提前做」，已落地）

§13.4 的结论是「现在不改，将来真要拆就一次到位」。用户回复：按第七点提前做，理由是他看着那三列常年 NULL 难受（强迫症），并认可「触发条件里的场景以后确实会出现」。

**做了什么**

| 项 | 改前（v3） | 改后（v4） |
| --- | --- | --- |
| `item` 列数 | 20（含 `image_uid` / `thumb_uid` / `thumb_rel`） | **17**，主表不再有任何「只有某类卡才用」的列 |
| 图片引用 | `item` 三列 | `item_image(item_uid PK, image_uid, thumb_uid, updated_at, rev, deleted_at)` 1:1 侧表 |
| `thumb_rel` | `item` 上的冗余列 | **删除**：装载时本来就有「按 `thumb_uid` 查 asset map」的回退，冗余列省不下查询 |
| 装载 | 三列直接读 | `images_by_item()` 批量一次取（跟 `files_by_item()` / `notes_by_item()` 同一套），仍然**不逐行 join** |
| 插入 / 挂缩略图 / 删卡 / 整体替换 | 写三列 | 写 / 更新 / 删 `item_image` 同一行；`replace_all` 会连侧表一起清 |

**迁移（`Db::upgrade` 的 v3→v4 分支）**

判据是列（`item.image_uid` 存在就是 v3），做法跟 v2 那次完全一致：先 `VACUUM INTO` 留 `.bak-时间戳` 快照 → `BEGIN IMMEDIATE` → `CREATE item_image` → 把 `image_uid` 非空的行搬过去 → 三列 `ALTER TABLE ... DROP COLUMN` → `COMMIT`，失败 `ROLLBACK` 并报错。

**验证**

- 单测 `upgrades_v3_moves_image_columns_to_item_image`：造 v3 形状的库（1 张文字卡 + 1 张图片卡）→ 打开 → 三列已删、侧表只有图片卡 1 行且两个 uid 都在、装载后原图/缩略图路径都能还原、留底 1 份。`test` 75 过 0 失败。
- 真实库（`dist\ClipLineData\clipline.sqlite3`，195 行 / 4 张图片卡）：升级日志「升级前已留底 …bak-今天-13-45 / 数据层已升级到 schema v4」，备份里仍是带三列的 v3、195 行；现库 `item` 17 列、`item_image` 4 行、无孤儿行、4 张图片卡的 image/thumb 都能在 `asset` 里找到；内存估算 103KB → 98KB（`thumb_rel` 从模型里消失）。截图上图片卡缩略图正常渲染。
- 沙箱排练先做了一遍（同一份库的拷贝），确认没问题才动真实库。

**没验 / 要注意**

- 图片卡「先落盘、后补缩略图」这条后台路径只在单测里跑过（`items_missing_thumb` 改成 join 侧表），实机没造一张无缩略图的图去触发。
- 深色主题、100%/200% DPI 与本次无关（纯数据层），未重跑。
- 将来若真要按图清理/统计，侧表已经就位；但**不要**再把 `thumb_rel` 加回来——路径统一走 asset map，多一份冗余就是下一次 bug 来源。

## 16｜v5：卡片置顶

`item_top` 独立于 `item.pinned`，由启动建表补齐，不重写旧库的卡片或收藏。DDL 见 [`schema.sql`](../app/src/storage/db/schema.sql)：`item_uid` 为主键，`topped_at` 决定顺序，`updated_at`、`rev`、`deleted_at` 保留修订与墓碑口径。

装载时左联接未删除的置顶行，按 `(topped_at IS NULL), topped_at ASC, ts DESC, id DESC` 排序。去重换行和整体替换携带置顶时间；删卡、清空清掉侧表。保留期和上限淘汰只选非收藏、非置顶卡。
