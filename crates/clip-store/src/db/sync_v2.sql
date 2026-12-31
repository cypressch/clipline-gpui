-- v2 字段级同步的本地日志与模式状态。v1 表和 ID 不作为 v2 外键。
CREATE TABLE IF NOT EXISTS sync_field_change (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, -- 本机日志自增序号，用于按本机顺序扫描；与来源设备序号和远端水位独立。
    change_id TEXT NOT NULL UNIQUE, -- 跨设备稳定的逻辑变更 ID，格式为 §16.3 的 v2:<device>:<seq>，全表唯一。
    header TEXT NOT NULL, -- 变更头 JSON，是生成列的唯一数据来源。
    at INTEGER GENERATED ALWAYS AS (json_extract(header, '$.at')) VIRTUAL, -- 变更产生时间，Unix 毫秒。
    entity TEXT GENERATED ALWAYS AS (json_extract(header, '$.entity')) VIRTUAL, -- 变更所指的实体类型。
    uid TEXT GENERATED ALWAYS AS (json_extract(header, '$.uid')) VIRTUAL, -- 实体的同步 UID。
    op TEXT GENERATED ALWAYS AS (json_extract(header, '$.op')) VIRTUAL, -- 操作类型 put、del 或 resolve。
    rev INTEGER GENERATED ALWAYS AS (json_extract(header, '$.rev')) VIRTUAL, -- 协议中的业务修订号。
    origin_device TEXT GENERATED ALWAYS AS (json_extract(header, '$.origin_device')) VIRTUAL, -- 产生该变更的设备标识。
    origin_seq INTEGER GENERATED ALWAYS AS (json_extract(header, '$.origin_seq')) VIRTUAL, -- 变更在来源设备中的序号。
    parent TEXT GENERATED ALWAYS AS (json_extract(header, '$.parent')) VIRTUAL -- 父变更 ID；首条变更可为空。
);
CREATE TABLE IF NOT EXISTS sync_field (
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id) ON DELETE CASCADE, -- 所属变更 ID，引用本地逻辑变更；删除所属变更时级联删除。
    family TEXT NOT NULL, -- 字段族标识，例如 item.core。
    payload TEXT NOT NULL, -- 该字段族的 JSON 值，包含明确同步的 JSON null；未接收的字段族没有载荷行。
    PRIMARY KEY(change_id, family)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS sync_field_change_origin ON sync_field_change(
    json_extract(header,'$.origin_device'), json_extract(header,'$.origin_seq')
);
CREATE TABLE IF NOT EXISTS sync_scope_skip (
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id) ON DELETE CASCADE, -- 被过滤片段所在的变更 ID，随所属变更级联删除。
    family TEXT NOT NULL, -- 被跳过的字段族。
    reason TEXT NOT NULL CHECK(reason IN ('receive_scope','path_filtered','dependency_filtered')), -- 跳过原因，取 receive_scope（接收范围禁止）、path_filtered（当前路径未携带）或 dependency_filtered（关联依赖被过滤）。
    PRIMARY KEY(change_id, family)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_field_cursor (
    lane TEXT PRIMARY KEY, -- 通道标识，区分传输类型、用途及设备或 WebDAV 根。
    cursor INTEGER NOT NULL CHECK(cursor >= 0) -- 该通道已确认的非负水位，缺失时从 0 开始；按通道解释为本地序号或线路水位。
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_field_dav_seen (
    root TEXT NOT NULL, -- 本机登记的 WebDAV 根命名空间。
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id) ON DELETE CASCADE, -- 该根已见的逻辑变更 ID，随所属变更级联删除。
    PRIMARY KEY(root, change_id)
) WITHOUT ROWID;
-- 仅记录实际提交的字段，过滤掉的字段不能由整条变更的去重标记推断。
CREATE TABLE IF NOT EXISTS sync_dav_confirmed (
    root TEXT NOT NULL, -- WebDAV 根命名空间。
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id) ON DELETE CASCADE, -- 已确认版本。
    family TEXT NOT NULL, -- 实际收发的字段族，删除操作使用空串。
    PRIMARY KEY(root,change_id,family)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_entity_head (
    entity TEXT NOT NULL, -- 实体类型，例如卡片、分类或设置。
    uid TEXT NOT NULL, -- 该实体类型下的同步 UID。
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id), -- 实体当前逻辑头的变更 ID，引用本地逻辑变更日志。
    PRIMARY KEY(entity, uid)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_field_conflict (
    local_id TEXT NOT NULL REFERENCES sync_field_change(change_id), -- 保留在本机的冲突分支变更 ID。
    incoming_id TEXT NOT NULL REFERENCES sync_field_change(change_id), -- 触发冲突的入站分支变更 ID。
    resolved_by TEXT REFERENCES sync_field_change(change_id), -- 完成裁决的新变更 ID；SQL NULL 表示未裁决。
    PRIMARY KEY(local_id, incoming_id)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_setting_applied (
    key TEXT PRIMARY KEY, -- 受同步管理的设置键。
    change_id TEXT NOT NULL REFERENCES sync_field_change(change_id) -- 该设置最近在本机应用的逻辑变更 ID，可关联字段载荷。
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_manual_publish (
    task_id TEXT PRIMARY KEY, -- 手动发布任务 ID。
    selection TEXT NOT NULL, -- 选中卡片的本机 ID 列表，使用 JSON 编码；用于核对重试选区。
    through_seq INTEGER NOT NULL CHECK(through_seq > 0) -- 任务生成的最后一条本机 v2 日志序号，包含该序号。
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_manual_dav_change (
    change_id TEXT PRIMARY KEY REFERENCES sync_field_change(change_id) ON DELETE CASCADE -- 手动 WebDAV 任务写入的变更 ID，随所属变更级联删除。
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_cutover (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1), -- 单例主键，固定为 1。
    cutover_id TEXT NOT NULL UNIQUE, -- 本机模式标识；WebDAV 字段级激活时写入当前初始包的 epoch。
    state TEXT NOT NULL CHECK(state IN ('fenced','ready','active')), -- 模式状态。当前 WebDAV 激活写入 active；SQL 保留旧状态 fenced、ready。
    frozen_digest BLOB NOT NULL CHECK(length(frozen_digest) = 32), -- 旧冻结摘要，占 32 字节；当前 WebDAV 激活填充全零。
    expected_digest BLOB CHECK(length(expected_digest) = 32), -- 旧流程预期摘要，可空；当前 WebDAV 激活不写入。
    seed_lane TEXT NOT NULL, -- 旧初始数据通道；当前 WebDAV 激活写入空串。
    stage_cursor INTEGER NOT NULL DEFAULT 0 CHECK(stage_cursor >= 0) -- 旧暂存回放游标，默认为 0；当前 WebDAV 激活不推进该列。
);
