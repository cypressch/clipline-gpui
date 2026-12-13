# 手动媒体发送设计

基线为 `0fbbe1c`。首期交付局域网文件、目录和图片直发，后一期交付 WebDAV 手动文件投递。文件字节只走显式手动通道。视觉对应 [手动媒体设计稿](../../design/clipline-rope/manual-media.html)。

## 现状证据

| 事实 | 基线出处 |
| --- | --- |
| 手动卡片查询仅接受 `kind BETWEEN 0 AND 2`。 | `crates/clip-store/src/db/sync_records.rs:437` |
| `SentCard` 只有 uid/kind/text/content_hash/rev/source/paste_count。旧批次最多 100 张，文本合计最多 1,000,000 字节。 | `crates/sync/src/db/sync/incoming.rs:79–84`、`incoming/dedup.rs:45–46`（同目录） |
| WebDAV 自动推送仅从 `image_object` 分支上传对象。接收侧对 `kind = 4` 记录身份并跳过。 | `crates/sync/src/sync_dav/push.rs:87`、`crates/sync/src/db/sync/incoming/legacy.rs:3` |
| 续传表以 `(device_row, sha256, chunk_bytes)` 标识对象。启动时将 `uploading` 改为 `interrupted`。 | `crates/clip-store/src/db/sync.sql:64–89`、`crates/clip-store/src/db/journal.rs:208` |
| 手动快照含 `manual_lan { uid, ids, bytes }`，菜单条高 3 逻辑 px，分母最小为 1，比例钳到 [0, 1]。 | `crates/sync/src/sync_activity.rs:115,243–252`、`crates/ui-rope/src/menu/view.rs:15,36–46` |
| 卡片基线 180×204，默认 100%，范围 80%–150%。绳面卡片渲染文件实测 996 行，Rust 单文件上限 1000 行。 | `crates/clip-core/src/scale.rs:4–8,23–25`、`docs/RULES.md:42`、`wc -l "crates/ui-rope/src/render/cards.rs"` |

## ① 局域网清单与协议

手动媒体使用独立连接标签 `CLM1`，沿用已配对设备认证和加密帧。现有 `CLT1` 和 `SentCard` 保持原样。基线监听器忽略未知标签（`crates/sync/src/sync_lan_service/service.rs:334–350`）。新连接认证后协商媒体能力和类型版本，新端收到认证能力回复后才披露清单。认证失败按安全错误呈现。认证前断开、超时或无能力回复呈现「未能确认媒体发送能力」，明确收到不支持回复才呈现「版本不支持」。旧端的回退保留原文字入口。媒体不降级成文本路径、空卡或自动同步任务。真实旧版二进制互通未验证。

下表为 `CLM1` v1 线协议。首字节为类型号，加密分帧沿用 `FrameCodec` 的 4,000,000 字节上限，重连建立新会话。每条连接绑定一项投递。

| 类型号 | 帧 | 数据与边界 |
| --- | --- | --- |
| 1 | `CAPS` | 认证后交换单字节版本 `1`。 |
| 2 | `OFFER` | JSON 头、LF、清单原始 JSON 字节。重复投递复用已记录的清单。 |
| 3 | `DECISION` | JSON `Pending`、`Accepted`（含条目水位向量）或 `Declined`。待选目录期间保持连接并轮询控制。 |
| 4 | `RESUME` | JSON 投递头。按认证设备、投递标识和清单摘要查询。已完成返回 `RESULT`。 |
| 5 | `DATA` | 4 字节大端条目号、8 字节大端偏移、原始块。仅接受后传输。 |
| 6 | `ACK` | JSON `[条目号,持久水位]`，跳跃偏移返回当前水位。 |
| 7 | `CONTROL` | JSON `[Poll/Pause/Cancel,是否回执]`。每块及 `FINISH` 前交换，两个控制冲突时取消优先。 |
| 8 | `FINISH` | 空载荷。接收侧校验整文件后发布。 |
| 9 | `RESULT` | JSON 布尔值。`true` 表示发布成功，`false` 表示校验或发布失败。 |

投递头字段为 `id`（投递标识）、`card`（来源卡标识）、`total`（总字节）和 `digest`（直接对原始清单 JSON 字节做 SHA-256）。条目按相对路径 UTF-8 字节序排序，块大小固定为 1 MiB。每项包含 `entry_idx`、以 `/` 分段的 UTF-8 `relative_path`、`entry_kind = file | dir`、`bytes` 和整文件 `sha256`。目录记录空目录、字节数为零且无文件摘要。图片为单文件条目，保留图片对象的完整字节。清单不带本机绝对路径、权限、时间戳、设备名或重解析信息。接收方重算计数、无溢出总和及摘要，并校验父目录和条目唯一性。

| 数值 | 设计出处与验证口径 |
| --- | --- |
| 单任务一张媒体卡，最多 2,000 个条目（文件与目录合计），根项深度为 1，最多 32 层。 | 提案，未验证。按 2,000 / 2,001 条和 32 / 33 层做边界验收。限制枚举和目录创建成本。 |
| 单任务最多 16 GiB，超过 1 GiB 二次确认，等于阈值不触发。 | 提案，未验证。按目录总字节比较，以稀疏文件构造 `16×1024³` 字节和多一字节。上限用于防误操作与磁盘预算。 |
| 每路径最多 1,024 UTF-8 字节，每段最多 255 UTF-16 码元。清单编码最多 3,000,000 字节。 | 提案，未验证。路径另受卷能力和最终路径长度检查约束。按编码后的实际长度执行；清单预算低于加密帧 4,000,000 字节上限，帧开销见 `crates/sync/src/sync_lan.rs:348–349`。 |
| 数据块 1 MiB（1,048,576 字节），每任务至多一块未确认，末块可短。 | 提案，未验证。先限内存和断点回退量，远低于同一加密帧上限。吞吐和写盘刷新成本待 Wi-Fi 双机基准验证。 |

枚举使用只读目录遍历和只读文件句柄，以原选根的基名构成相对路径。符号链接及所有 Windows 重解析点均跳过，含根项、junction 和挂载点。跳过项在发送预览显示原因与数量。普通文件不可读、遍历失败或越限时整卡停止，避免静默漏传。仅接受普通文件和目录，不展开归档或读取设备文件。Windows 内部按绝对扩展路径打开长路径，线协议始终为相对路径。接收平台能力不足时在确认前拒绝并提示改选较短根目录，禁止截断或静默改写名称。实现需在枚举、哈希和发块时重新验证文件身份、长度和变更信息。源内容变化时停止旧任务，重新生成并确认新清单。Win32 长路径及重解析检测实机未验证。

## ② 保存目录与同名冲突

接收侧根据清单展示来源、条目数、总字节和根项。文件卡先打开现有目录选择器入口同款交互，落盘根通过校验且接受状态已持久化后才回 `accepted`。关闭目录选择器视为放弃本次接收，清理任务后回 `Declined`。图片走应用管理的图片暂存和入库，经过接收确认后即可回执，无目录选择。已有目录选择入口参照 `crates/ui-settings/src/pages/data.rs:855`。

相对校验逐段拒绝空段、点段、绝对路径、盘符、UNC、反斜线、冒号（含备用数据流）、控制字符、Windows 保留设备名及尾随空格或点。清单内的同路径、大小写等价路径和文件/目录前缀冲突直接拒绝。选定根以目录句柄和身份绑定，目录遍历与创建逐段拒绝重解析点。检查与打开必须共享句柄边界，单独拼路径或只做字符串前缀检查不足以约束写入。恢复时根身份变化进入阻塞态并重新确认。可用空间按剩余字节检查，实际写入仍处理空间不足。Windows 句柄相对安全创建方案未验证，落地前必须通过并发替换目录的测试。

文件与目录先落到所选根下同卷、任务独占的暂存目录，暂存路径仅由本机生成。所有文件校验后逐个发布顶层项，使用原子「目标存在则失败」移动，文件和目录统一采用 `名称 (n)`（提案，从 `n = 1` 递增，文件后缀保留）。已有目录不合并。名称预留记录先落库，发布竞态重新分配后缀并复校验；已发布项按文件身份认领，避免崩溃重跑时多生成一份。多顶层项不作整体文件系统原子承诺。只在全部发布后建卡，接收进度挂载在独立临时卡上。接收的文件卡采用本地路径、本地身份且不入自动变更日志。完成图片继续走现有图片校验与入库，来源标为手动接收并禁止这次建卡回灌自动同步。具体日志抑制入口未验证。

## ③ 暂停、续传与持久化

采用独立任务表和条目表。直接复用现有对象表会把相同字节、不同接收路径及不同显式发送合并。新表沿用设备、摘要、块大小三元组作为键前缀，`sha256` 为清单摘要，再加入通道、方向和任务标识隔离重复发送。条目沿用索引扩展键口径。顺序写入使每项只需连续水位，不存每块一行。`device_row` 使用配对目标的本地行号。云端映射到持久化的本地对端行，命名和映射入口未验证。

以下 DDL 为草案，目标归属 `crates/clip-store/src/db/sync.sql`。通过 `node --input-type=module` 调用 `node:sqlite` 在内存库实测重复建表、不同任务隔离、重复任务拒绝、外键和水位检查。真实库迁移未验证。

```sql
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
```

- **推进。** 接收端按连续偏移写块，数据刷新到盘后提交该条目的 `done_bytes`，事务成功才回 `ACK`。发送进度取对端持久化确认之和，接收进度取本地持久化之和。尾块外的水位必须块对齐。重复块回当前水位，跳跃偏移拒绝。控制指令与数据处理按任务串行，暂停确认后不推进。
- 取消等于放弃本次传输：任务记录、条目记录、任务独占暂存目录、已落盘未确认的条目一并撤走，视为从未发生。
- 已发布到目标目录的顶层项，按文件身份认领后一并撤回。
- 失败与断网不是取消：失败保留供重试，断网转 interrupted 等重连续传。
- **恢复。** `running` 恢复为 `interrupted`。`paused` 保持手动恢复，`waiting` 保留确认请求。`verifying` 重跑校验，`publishing` 按发布意图与文件身份对账。接收端重开暂存句柄并以落盘长度检查数据库水位，多出的未提交尾部截回该水位，文件缺损则仅重置受影响条目。重连验证设备、`offer_id` 和摘要，从接收端现有水位继续。发布过程中身份不符时停止并报告冲突。最终建卡、写本地卡 ID 与完成状态在同一数据库事务提交，送达回包丢失可重查。主库关闭 `foreign_keys`，`manual_media_part` 的插入触发器拒绝孤儿条目，清理事务显式先处理子记录。第二段提供 `finish_and_link` 事务入口，接收链路本段停在已发布的 `publishing`。正式卡调用点留在下一段，完成清理复用取消的暂存身份认领，失败保留清理记录供启动重试。
- **校验。** `FINISH` 后逐文件流式核对长度和整文件 SHA-256。摘要失败只重置该文件的暂存水位，保留其他已验证文件。待校验或发布阶段即使字节全到也显示「校验中／保存中」，仅 `RESULT` 确认完成后显示完成。空文件仍校验，纯空目录仍走发布和确认。
- **重试。** 瞬时断线自动重试 3 次，退避 1 / 2 / 4 秒（提案，未验证，验收用假时钟和断网恢复）。耗尽转 `failed`，卡片按钮从有效水位重试。摘要失败交由显式重试，空间及权限错误在条件修复后重试，源文件变化要求新任务。明确拒绝为终态。取消先持久化 `cancelling`，再按根身份、顶层名和文件身份撤回发布项；启动重做未完成清理，磁盘清理成功后事务删除任务与条目。`staging_name` 记录本机随机生成的暂存顶层名，`staging_identity` 绑定任务私有目录，防止清理同名替代目录。取消完成前禁止建正式卡。同一任务身份下不得更换清单。

## ④ 卡片进度

绳上按置顶卡（折叠时为置顶信封）、临时接收卡、普通卡的顺序分配格位。临时卡按报价到达顺序排列，与普通卡共用木夹和分页，满页顺延。等待期间取消、超时或任一方放弃时，结束任务并清除同步快照行，界面下一拍移除临时卡。

发送条在原卡纸面底部内侧，接收条在本地临时卡纸面相同位置。状态与字节数在条上方，暂停、取消、重试出现在同一角的操作位，可键盘访问且不触发卡片复制。进度固定 `px(3.)`，只缩卡片与内边距。菜单已有比例 `clamp(done / max(total, 1), 0, 1)`，媒体完成态单独填满。等待态取空轨道，重连、暂停、失败保留已完成段。稿内样例字节数为演示数据。

| 状态 | 稿面颜色与标记（提案，真机主题未验证） |
| --- | --- |
| 发送中 / 接收中 | 陶土 `#A84E37` / 蓝绿 `#286D65`，配方向文字。 |
| 暂停 / 重连 | 琥珀 `#8B641D`，配暂停／重连文字。 |
| 失败 | 暗红 `#A0363F`，显示原因和重试操作。 |
| 完成 | 绿色 `#326849`，满条和完成文字。保留时长沿用菜单 1,200 ms（`crates/ui-rope/src/menu/view.rs:16`）。 |

`sync_activity` 增 `manual_media`，每项含 `offer_id`、`peer_uid`、`card_uid`、`local_card_id`、`transport`、`direction`、`phase`、`done_bytes`、`total_bytes`、`error_code`。最多 8 条（任务要求，同菜单 `SUB_VISIBLE`，`crates/ui-rope/src/menu/view.rs:14`）。活跃与待处理项优先于完成提示，完成提示可被驱逐。超限任务仍保留在任务记录，通过菜单查看，按最近更新时间和任务标识稳定排序。多设备发送同一卡仅显示一条，采用活跃优先同一排序，不混加分母。卡片只用启动恢复或工作器提交时产生的快照，状态变化才请求重绘，渲染不查数据库、不扫盘。

`crates/ui-card/src/cards.rs:138` 的 `card()` 增加最后一个可选入参 `Option<CardTransferUi>`，由 `ui-card/src/transfer.rs` 定义，每份入参含只读状态、字节数。通用条高与比例函数放 `ui-kit/src/progress.rs`，菜单和卡片共用。卡片只读该快照，渲染期不查库、不扫盘。`crates/ui-rope/src/render/cards.rs` 仅替换为组装后的调用，尾部纸面参数组抽入新文件 `crates/ui-rope/src/render/card_transfer.rs`，快照索引、临时接收卡与动作回调放同一模块，挂载于 `render.rs`。该改动要求 `render/cards.rs` 净行数不增。

**界面接入（第一期收尾实现）。** 发送与接收共用底边进度条：发送陶土 `#A84E37`、接收蓝绿 `#286D65`、完成绿 `#326849`、暂停与重连琥珀 `#8B641D`、失败暗红 `#A0363F`。条高取 `ui-kit/src/progress.rs` 的 `TRACK_H`（3px），比例为 `ratio(done, total)` = `clamp(done / max(total, 1), 0, 1)`，卡片与同步菜单共用这一份。`card()` 末位入参为 `Option<ui_card::transfer::CardTransferUi>`，渲染只读该结构。真实卡片只画底边条。临时接收卡和同步子菜单的手动媒体列表通过 `sync_lan_service::control_media` 提供控制。主动暂停显示「继续」，中断或失败显示「重试」，均复用原任务。临时接收卡排在当前页卡片之后，超出舞台宽度时贴右缘，取消后随快照行一起消失。快照索引与纸面参数组位于 `crates/ui-rope/src/render/card_transfer.rs`，`render/cards.rs` 由 996 行降到 865 行。

**接收确认与失败提示（真机反馈后补）。** 报价到达后接收端只出临时卡，状态为「等待接收」，卡上有「接收」「取消」两颗按钮；点「接收」才拉起系统目录选择器，`receive_task` 在此之前只反复交换 Pending，不碰选择器回调。等待超过 10 分钟无人点，按放弃处理：回 Declined，任务行与暂存按取消路径收走。图片条目仍自动接受，不出「接收」按钮。接收不再占用全局单飞：每条连接一个线程，两条接收可以同时停在等待态，各自暂存与任务行互不影响。发送端只有真正传过字节之后断线才显示「重连中」；握手阶段失败显示失败态并给出原因，对端拒绝或取消、连接失败、本机发送通道被占（上一张未发完）各有独立提示。

**接收路径的显示与列表清理。** 目录句柄仍用扩展路径，写入库与卡面的路径统一去掉扩展前缀，`clip-win` 的 `display_path` 供两侧共用；旧行里带前缀的路径在拼卡面时同样去掉，重新打开由 `Directory::open` 自行补前缀。二级菜单的手动媒体列表只为已完成任务显示 ✕，关闭时清理任务记录并保留卡片和已发布文件。暂停、中断和失败的任务保留控制入口。程序启动时从数据库恢复未完成任务及进度，接收端重建临时卡。发送端直接发原任务的 `Resume`。接收端通过已认证的 `Request` 请发送端在同一连接中发 `Resume`。两端沿用原清单、接收目录和已落盘字节。取消会清理本端未完成任务，并尝试通知在线对端。与设计稿的差异：设计稿把状态行与按钮画在卡内，实现把真实卡面留给内容，只保留底边条。绳面、置顶、搜索、多选及悬停命中避让待 GPUI 真机验证。

**发起入口与分流（第四段实现）。** 右键「发送到设备」按卡片类型分流：`kind` 0–2 文字、链接、颜色继续走旧 `CLT1` 通道；`kind` 3 图片与 `kind` 4 文件/目录走 `CLM1`，发送在独立后台线程执行，界面不阻塞，一次发一张卡的完整条目集（目录卡递归全部）。选中卡片混合时，文字部分仍交旧通道，媒体部分逐张发送。

图片使用单文件条目，相对路径以 `@image/` 开头：这只是清单内部的命名约定，帧布局与字段不变，接收端据此在收件前就知道不弹目录选择，改用数据目录下的应用管理暂存 `manual-media/` 承接分块与续传。整文件 SHA-256 校验通过后按现有图片口径落 `data/images/<sha 前两位>/<sha>.webp`，登记 `asset` 与缩略图，建 `kind = 3` 卡，并与文件卡共用 `finish_and_link` 事务（建卡 + `local_card_id` + `complete` + 收暂存），暂存收走后目标目录不留残留。文件与目录仍先弹目录选择，建 `kind = 4` 卡。图片卡与文件卡一样不进自动变更日志。目录内出现以 `@image/` 开头的相对路径时，发送端拒绝本次投递并提示改名，避免被接收端误判成图片条目。

文件与目录卡的二级菜单不出现云端发送一行（云端手动发文件属二期），图片、文字、链接、颜色照旧；二级菜单的行号由显式索引映射给出，渲染、键盘与点击共用同一份，少一行不会把设备设置或配对错认成云端。

失败提示分两种：无法连接提示连接失败；连上但握手不成（旧版不认 `CLM1`）提示版本不支持。两种情况都取消任务、两表不留行、不建空卡，也不回退成文字近似。发送端把每张卡的标识与时间拼成投递标识，重发是新的一轮。

## ⑤ WebDAV 手动文件

手动远端根 `manual-media-v1/`（提案名称）按目标设备、任务标识和块索引分隔。独立工作器轮询收件、决定和完成回执，使用独立持久队列及状态作用域。提案顺序为上报加密清单、等待目录确认、上传认证加密块、接收端校验落盘、返回送达。路径与文件名只出现在加密清单内，块绑定任务、目的端、条目号和偏移。按相同任务键重复 PUT 保持幂等。仅获认证的接收确认才上传字节。接收端通过远端块索引断点下载，并在本地保留持久水位。上传完成和送达分开显示。

| 体积 / 流量 | 口径与来源 |
| --- | --- |
| 单张卡 ≤512 MiB，单次确认批次 ≤2 GiB。 | 提案，未验证。基于本轮云端流量约束，单卡及合计按未加密原始字节计算，按等于上限与多一字节验收。沿用局域网清单结构及条目约束。 |
| 每次发送先确认，显示总原始字节、预计一次上传和一次下载的流量。 | 提案，未验证。加密、HTTP 和重试可能增加实耗。文件入云前列明目标及保留期限，未确认、拒绝及超限均无文件 PUT。 |
| 云端暂存保留 7 天，送达后申请提前清理。 | 提案，未验证。仅清理本任务命名空间，过期后双方明确显示失效。WebDAV 服务商限额、清理权限、超限响应及实际计费待实测。 |

自动同步保持现有卡片与图片对象边界，保留旧文件变化的识别与跳过，不新增自动文件内容开关。手动任务禁止复用自动日志、`objects-v1`、自动游标或自动轮次锁。复用已配置的 WebDAV 客户端与密钥设施需验证子用途隔离，云端授权、目标寻址和加密封装细节待第二期评审。未证明收件权限时云端手动入口保持禁用。

## ⑥ 分期、预计行数与验收

行数为按表中职责拆解的预计新增或实质变更行，含测试，未验证。新增模块名为落点提案。各组基线由 `git ls-files` 与 `wc -l` 复查，实施后用 `git diff --stat` 和 `wc -l` 验收，单个 Rust 文件仍按 `docs/RULES.md:42` 检查。

| 分期 | 文件与职责 | 预计变更行（未验证） |
| --- | --- | ---: |
| LAN | `crates/sync/src/sync_lan_service/{service,manual_media}.rs`、`crates/sync/src/sync_lan_service/manual_media/{protocol,tests}.rs`，监听分发、认证、帧和工作器。 | 420–640 |
| LAN | `crates/sync/src/{sync_lan_service,sync_activity}.rs`、`crates/sync/src/sync_lan_service/manual_media/{manifest,receive}.rs`，快照、清单和收件状态机。 | 360–550 |
| LAN | `crates/clip-win/src/{lib,manual_media_fs}.rs`，安全目录句柄、长路径、同卷发布。 | 180–320 |
| LAN | `crates/clip-store/src/db/{mod,journal,manual_media}.rs`、`crates/clip-store/src/db/sync.sql`，DDL、断点和原子建卡。 | 260–400 |
| LAN | `crates/ui-card/src/{lib,cards,transfer_progress}.rs`、`crates/ui-rope/src/{render,render/cards,render/card_transfer,menu/view}.rs`、`crates/ui-kit/src/{lib,transfer_meter}.rs` 及 `i18n/{zh-CN,en-US}.json`，纸面、选目录与投递操作。 | 330–520，含抽移，`render/cards.rs` 净增为零或负数 |
| WebDAV | `crates/sync/src/{sync_dav,sync_activity}.rs`、`crates/sync/src/sync_dav/manual_media/{mod,queue,remote,tests}.rs`，远端投递、流量核算、清理和回执。 | 420–660 |
| WebDAV | `crates/clip-store/src/db/{manual_media,journal}.rs`、`crates/ui-rope/src/{menu/view,render/card_transfer}.rs`、`crates/ui-kit/src/i18n/{zh-CN,en-US}.json`，队列接入、确认提示与验收用例。 | 180–280 |

**LAN 验收。** 双机发送目录、空目录、空文件和图片。接收确认前断言数据帧计数为零。跨重启与断网测试覆盖写入后未提交、提交后 ACK 丢失、发布后建卡前、完成回包丢失。校验故障仅重传受影响文件。测试符号链接、重解析点、并发替换、超长路径、磁盘不足、重名保护、暂停与取消。旧端文字互通，媒体不给假成功。开启自动云同步时断言 LAN 收件不会产生文件对象 PUT 或手动远端任务。

**WebDAV 验收。** 本地测试 WebDAV 与服务商测试目录分别覆盖中断、双向恢复、配额不足、离线收件、收件确认前无块 PUT、清单和块的访问隔离、过期清理及自动队列并行。抓请求路径与请求体大小，分别核对手动命名空间、`objects-v1` 和自动游标。实服行为未验证。

**界面与构建验收。** `scripts/build.bat check` 与 `scripts/build.bat test` 为实施阶段验收项。真机以 `CLIPLINE_DATA_DIR` 沙箱验证发送、接收、等待及失败，在 80%、100%、150% 检查进度不裁切和交互不抢点击，再与 `ARCHITECTURE.md` 的性能要求对照。本轮在 Chromium 加载本地回环地址，以 `getBoundingClientRect()` 实测 80% / 100% / 150% 四态各一组，卡片为约 144×163.2 / 180×204 / 270×306 CSS px，轨道和填充均约 3 CSS px 且位于卡片边界内。`performance.getEntriesByType('resource')` 为空。系统 DPI 与 GPUI 真机未验证。
