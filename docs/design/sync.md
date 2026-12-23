# 数据同步（局域网设备 + WebDAV）方案

> 状态：**方案与设计稿**（2026-12-06），代码未动。
> 范围：设备间同步（局域网、≥2 台）＋ WebDAV 云端同步（坚果云为例）＋ 右键「数据同步」二级菜单 ＋ 设置页「数据同步」＋ 新增同步表。
> 拍板记录（2026-12-06）：
> ① 同步范围含**正文、图片与文件、备注与分类、置顶与收藏、设置与统计**（五项全选）；
> ② 密钥走**同步口令派生（主用）＋ 配对码校验**；
> ③ 冲突**不静默覆盖**，把两个版本都留下，交给用户在设置页裁决（覆盖 / 合并 / 选旧的）。

---

## 0｜结论

1. 一套内容寻址 + 追加日志的同步模型，两种传输后端（局域网 TCP、WebDAV HTTP）共用同一套变更与加密代码：**同步的是变更，不是数据库文件**。
2. 静态加密：口令 → Argon2id → 32 字节主密钥 MK → HKDF 派生 `k_manifest` / `k_object` / `k_name`；每个对象块独立 `XChaCha20-Poly1305` 加密。云端与局域网线路上都只有密文，密钥从不上传。
3. 局域网配对：X25519 交换 + 接收端显示的一次性六位码，通过 SPAKE2 校验发起端输入；配对码不参与派生数据密钥；数据密钥仍来自口令，两端 verifier 比对不一致就当场提示「两边口令不同」。
4. WebDAV：目录里只放 `keyfile` / `objects/`（加密块）/ `logs/`（追加变更日志）/ `snaps/`（快照）/ `tmp/`；附件分块 1–32 MiB（步长 1 MiB，默认 1 MiB），按内容寻址，先回读后条件创建，支持断点续传。
5. 新表 10 张（`sync_device` / `sync_change` / `sync_card_alias` / `sync_card_equivalent` / `sync_cursor` / `sync_object` / `sync_chunk` / `sync_task` / `sync_conflict` / `sync_log`），**现有 8 张表一列都不改**；加表仍是 `CREATE TABLE IF NOT EXISTS`。
6. 冲突用 `sync_conflict` 存两版 JSON，条目在列表上挂「冲突纸签」，裁决前活跃位保留本机版本并打标。
7. 分 6 期落地：表与变更日志 → 加密与对象 → WebDAV → 局域网 → 冲突与界面 → 设置与统计同步。

---

## 1｜现状与假设

以下几处按真实代码实测（不是设计稿）：

- `item`：`id`（本机行号，不入同步）/ `uid`（跨设备唯一）/ `ts` / `updated_at` / `rev` / `deleted_at` / `pinned` / `paste_count` / `last_pasted_at` / `category_id` / `source_app_id` —— 同步需要的字段**已经都在**，`deleted_at` 留的墓碑正是为此。
- `asset`：`uid` / `sha256` / `rel_path` / `bytes` / `ref_count` / `codec` / `rev` / `deleted_at`；图片与文件本体是**内容寻址落盘**（`data/images/<xx>/<sha256>.webp`），同一内容只有一份 ⇒ 附件同步天生可以去重。
- 分类 `category`、置顶 `item_top`（`item_uid` 为主键）、备注 `item_note`：都已带 `uid` 或可直接用 `item_uid` 关联。
- 数据目录：`CLIPLINE_DATA_DIR` → 指针文件 → exe 同级 `ClipLineData` → `%LOCALAPPDATA%`（`OnceLock`，启动定死）。
- 网络：更新器和 WebDAV 各使用独立的 `ureq::Agent`，局域网同步使用 TCP，附近发现使用 UDP。
- 加密：只有 `sha2`。没有 AEAD、没有 KDF、没有随机数 crate。
- 依赖现状：`serde` / `serde_json` / `rusqlite(bundled)` / `sha2` / `image` / `webp` / `windows 0.62` / `url` / `tempfile` 等，没有异步运行时（不引 tokio）。
- 右键菜单：`line/menu.rs` 的 `rows_for()` 返回**扁平 `MenuRow` 列表**，一层绘制、无子菜单能力（`menu_height` / `place` 按行高算）。要加二级菜单必须扩结构。

未验证（本文里凡是推断都标了）：

- 坚果云 WebDAV 的现行限流与月流量数字（传说「600 次/30 分钟、单文件建议 ≤ 50MB、免费每月上传 1GB」）——**未实测**，方案按「保守限速 + 可调块大小」设计，不依赖具体数字。
- 坚果云对 `MOVE` 原子改名、`PROPFIND depth=1`、`ETag`、`If-Match` 的支持程度——**未实测**，方案对 `MOVE` 有降级路径（见 §6.4）。
- 其他 WebDAV 服务（Nextcloud / 群晖 / 阿里云盘 WebDAV）行为差异——未测。

---

## 2｜术语与边界

| 词 | 含义 |
|---|---|
| MK | 主密钥，32 字节，由同步口令 + salt 经 Argon2id 派生，**只存在本机内存与 DPAPI 保护的缓存里** |
| 对象 | 一段被同步的字节：一个条目的元数据 JSON、一个附件文件的明文，都先切块再加密成「加密块对象」 |
| 变更 | `sync_change` 里的一行：`entity`（item/asset/category/note/top）+ `uid` + `op`（put/del）+ `rev` |
| 水位 | 某对端已确认的 `seq`（推送）或已应用到的对端 `seq`（拉取） |
| 配对 | 两台局域网设备互信的过程，产出「对方公钥 + device_uid + 对方 MK 的 verifier」 |

边界（明确不做）：

- **不传数据库文件**：不做 `clipline.sqlite3` 整体上传/下载，避免锁冲突、版本差、体积失控。
- **不做同账户云盘 OAuth**（坚果云以外的一众网盘不接），只做标准 WebDAV。
- **不做公网中继**：局域网同步只在同一子网（或手动填 IP）内工作，不穿透 NAT。
- **不在同步里删本机独有条目**：对端的删除只落成本机墓碑，永不触发本机批量清理。

---

## 3｜安全模型

### 3.1 威胁模型

| 威胁 | 处理 |
|---|---|
| 云端/网盘管理员看内容 | 端到端加密，服务端只见密文块与文件名（文件名是 HMAC 伪随机 id，不含内容线索） |
| 局域网嗅探 | 线路上全部是 AEAD 密文；会话密钥每次连接重新协商 |
| 中间人配对 | 用 SPAKE2 将六位码校验绑定到本次握手和双方身份，不发送配对码或可用于离线试码的摘要；每个码只接受一次认证尝试 |
| 口令暴力破解 | Argon2id（m=64MiB, t=3, p=1），salt 每库 32 字节随机，`verifier` 只暴露 8 字节 HMAC |
| 本机被别的程序读配置 | 口令不与 salt 同处；WebDAV 密码与设备私钥用 **DPAPI**（`CryptProtectData`，当前用户）保护 |
| 重放与重排 | 线路上每帧单调 `seq` + 随机 24 字节 nonce，序号回退直接断连 |
| 日志泄漏 | 日志只记类型、条数、字节数与错误码，绝不记正文、路径、账号、口令 |

### 3.2 密钥层次

```
同步口令 (≥8 字符)
  └─ Argon2id(salt 32B, m=64MiB, t=3, p=1)  → MK 32B
       ├─ HKDF-SHA256(MK, "clipline/manifest") → k_manifest   # 清单与变更日志
       ├─ HKDF-SHA256(MK, "clipline/object")   → k_object     # 内容块
       └─ HKDF-SHA256(MK, "clipline/name")     → k_name       # 对象 id = HMAC(k_name, sha256)[0..16]
verifier = HMAC(k_manifest, "clipline-sync-v1")[0..8]          # 判断口令对不对，不进内容
```

- `keyfile.json`（明文头 + 上述字段，**不含任何密钥材料本身**）放在 WebDAV 根目录与每台设备本地，用来校验「口令是否同一套」。
- 换口令 = 用旧 MK 解密、新 MK 重加密后**全量重传对象**（WebDAV 上代价最大）。界面必须写明「换口令等于重新上传一次」，并要求两级确认。
- 口令丢失 = 云端数据不可恢复。设置页在开启 WebDAV 时必须显式勾一次「口令丢了就解不开」。

### 3.3 局域网配对（一次性六位码）

1. 加载或生成 X25519 长期密钥对。私钥由 DPAPI 加密存入 `ClipLineData\sync\identity.bin`，`device_uid` 为公钥经 HKDF 派生的 16 字节标识。
2. 两端打开 120 秒配对窗口。启用自动发现时，开窗即搜索并定期刷新；发现只提供地址。一端选择设备地址，也可以手填 IPv4。
3. 两端先交换并验证握手承诺和长期身份证明。接收端生成随机六位码并显示，发起端输入该码。两端通过 SPAKE2 验证码一致，认证绑定到本次握手和双方身份；配对码不传输、不落盘，也不派生同步数据密钥。
4. 一个码只允许一次验证，错码需重新发起。按握手验证的长期设备身份记录错码与口令不一致；累计 5 次后，从最后一次失败起拒绝该设备配对 10 分钟，成功登记清零。手动取消、超时和普通断线不计。记录仅在本次运行有效，满 256 个身份时暂缓新的身份，直到有记录过期或清零。
5. 通过配对码校验后，再交换设备资料并核对同步口令校验值。不一致就断开，不登记。通过后分别保存对端身份、公钥、名字、地址与日志流标识，不保存对端口令或校验值。
6. 新配对使用 `CLP2`，与旧配对不兼容。已登记的设备继续走原来的收发协议并核对长期公钥，不经过配对限流，也不需要重新配对。

### 3.4 线路加密（局域网）

- 连接建立：`ClientHello{device_uid, eph_pub, nonce_c}` → `ServerHello{device_uid, eph_pub, nonce_s}`。
- **身份证明（协议补充 1，2026-12-06）**：只报 `device_uid` 不算数，已配对重连必须证明持有长期私钥。
  - `transcript = v || client_uid || server_uid || eph_pub_c || eph_pub_s || nonce_c || nonce_s`。
  - `k_auth = ECDH(长期私钥, 对端长期公钥)`（两端恒定、不含临时密钥），首帧 `identity_proof = HMAC-SHA256(k_auth, "clipline/hello" || transcript)`。
  - 双方用不同角色标签（`clipline/hello/client`、`clipline/hello/server`）计算和验证各自证明，不能接受反射回来的同一标签证明；拒绝 X25519 的全零共享秘密。只有配对窗口期内才允许未登记身份进入配对握手。
  - 会话密钥仍走临时密钥：`k_sess = HKDF(X25519(eph), transcript, "clipline/lan")`，所以补了身份校验也不丢前向保密。
- 之后每帧：`[u32 len][u64 seq][24B nonce][ciphertext+tag]`，`seq` 从 0 递增，回退或重复直接断连。
- 只接受**已配对设备**的 `device_uid`；未配对的连接在 Hello 阶段就被拒，并只在配对窗口期内接受配对握手。

---

## 4｜同步模型

### 4.1 变更日志（增量的唯一来源）

- 新表 `sync_change(seq AUTOINCREMENT, change_id UNIQUE, origin_device, origin_seq, parent_change_id, entity, uid, op, rev, at)`。
- **变更身份（协议补充 2，2026-12-06）**：`seq` 只是本机写入顺序，不能当跨设备身份。跨设备稳定且不可变的是 `change_id = origin_device || ':' || origin_seq`；`origin_*` 在**转发时原样保留**，不重新编号，否则 A→B→C 会同一变更出现两份。
- 去重：`change_id` 唯一索引 + `apply` 前 `INSERT ... ON CONFLICT DO NOTHING`（或先查 `seen`），收到已处理过的 `change_id` 直接跳过并推进水位。
- 父版本：每条带 `parent_change_id`（本机写入时取该 `entity+uid` 上一次的 `change_id`，首版为 NULL），冲突判定就靠「对端带来的 `parent_change_id` ≠ 本机当前 `change_id`」⇒ 两边都改过，进 `sync_conflict`；不再用 `rev` 猜。
- **硬删也要留事件**：旧库存在硬删路径（不走软删墓碑），这类删除必须在**同一事务**内写一行 `op=del` 的 `sync_change`，行本身消失也不影响事件存在；否则对端永远不知道这条被删。
- 现有写路径在**同一事务**里插一行：新增/修改条目、改备注、改分类、置顶/取消、收藏、软删、硬删、asset 登记与重压。
- 水位：`sync_cursor` 记每对端的 `push_seq`（已推到最后）与 `pull_seq`（已应用到对端哪一条），另加 `remote_change_id` 作为断点标识（seq 只在本机有意义）。
- 压缩：`sync_change` 超过 30 天且被所有对端确认过的行，由维护任务清掉（保留最近 5000 条兜底）。
- 同一写入事务中固定字段白名单内的载荷。日志不回读当前行冒充旧版本；文件列表只记顺序与类型，不记录本机路径。旧开发预览留下的无载荷事件会阻止发送，不静默越过。

### 4.2 一次同步的流程

```
1. 握手：交换 device_uid + verifier + 各自 head（最大 seq、快照 id）
2. 推送：本机 seq > 对端 pull_seq 的变更 → 按批（≤500 条 / ≤4MB）发；
   涉及附件的变更先保证对象块已存在对端，再发元数据（引用完整性）
3. 拉取：对端 seq > 本机 pull_seq 的变更 → 逐条 apply
4. apply 时判冲突（见 4.3）
5. 收尾：写回 sync_cursor、sync_device.last_sync，界面刷新列表
```

### 4.3 冲突判定与保留

- 每条变更带 `parent_change_id`（发送方写入时看到的、该 `entity+uid` 的上一版 `change_id`）。apply 时：
  - 本机当前 `change_id == parent_change_id` ⇒ 直接写入（快进）；
  - 本机当前 `change_id ≠ parent_change_id` 且已存在更新的变更 ⇒ **冲突**：把本机当前行与对端 JSON 两版写进 `sync_conflict`，活跃位**保持本机版本**并把 `updated_at` 抬到冲突时间、挂 `has_conflict` 标记；
  - 本机没有这一行且没有父版本 ⇒ 直接插入（新内容）；带父版本却缺少本机历史时停止这一批，不跳过水位；
  - 收到已处理过的 `change_id` ⇒ 跳过（去重），不破坏水位推进。
- 冲突裁决（设置页「数据同步 → 待处理冲突」）四个选项：**保留本机** / **用对端** / **两个都要（复制成新卡）** / **合并备注后以本机为主**。裁决后写 `resolved_at + choice`，并把这条变更按裁决结果重新入 `sync_change`（让对端也收敛）。
- 保护：待裁决超过 50 条时，新冲突自动降级为「两个都要」，避免堆积到不可收拾。

已在入站事务中接通文字／链接／颜色、分类、备注、置顶与收藏；接受的变更保留原始 ID，同一 ID 内容不一致则拒绝处理。冲突记录、本机数据和本批水位一起提交；遇到未支持实体或缺少依赖则整批回滚。已在「同步状态 → 去裁决」接入逐条对照和二次确认。普通卡片与备注可选本机或对端，备注另可合并。裁决沿用 `parent_change_id` 指向本机分支，载荷附 `other_parent` 和最终 `value`，不改库结构；对端须已见到同一条目的两个版本，且当前版本仍是其中一个，才写入结果并关闭这对冲突。第三版本不会被覆盖。旧预览构建不认识裁决载荷，参与同步的各端须一起更新。已接通普通卡片的「两个都要」：保留原卡的本机版，另用独立 UID 记录对端正文副本，不复制备注或置顶关系；本机一次提交，发送时副本排在裁决前，重试不重复建卡。备注编辑与删除发生冲突时可选任一端，不删除卡片本身。已在加载卡片摘要时读取未裁决状态：卡片本身或对应备注、置顶、图片、文件的冲突都会点亮纸签，最后一条相关冲突关闭后才收起。冲突卡片以浅灰遮罩和中央纸签标记。纸签与「数据同步 → 去裁决」打开同一置顶裁决纸窗。卡片入口只列本卡及相关资源的待裁决项，设置入口列全部待裁决项。左栏可滚动，默认选首项；右栏使用 gpui-kit `Diff` 对照本机和对端，可切换单栏和并排。底栏沿用原有资格检查与二次确认，右上角关闭。已接通普通卡片的删改裁决：采用删除前重检关联冲突，对端若还有待裁决子项则保留卡片并停在本批，处理后重试。已接通图片引用的版本选择。本机切换图片引用前验证原图和缩略图的文件头、长度与哈希，事务中调整引用计数。已接通整张图片卡的删改裁决。接收图片引用的删除事件只记录墓碑，等整卡删除生效才释放引用，避免删卡待裁决时出现空卡。图片卡裁决用 `image_head` 固定已确认的引用版本；保留卡片时，沿该分支还原原图和已有缩略图，校验成功后与卡片一起提交。对端引用已经变化时不覆盖；缺失引用版本或图片字节时不推进水位。单独的图片引用删除冲突只能选择保留引用；同一入口接通了共享图片资源裁决。先校验所选对象的文件头、长度和哈希，再更新同一资源 UID 的内容，不改卡片的引用指向或计数；所有引用该资源的卡片一起更新。资源删除冲突只允许保留有效版本。孤儿回收保留未裁决的远端对象，以及已写入裁决日志、可供重传的对象。已允许不同资源 UID 引用同一份已校验的图片字节。同步按内容哈希复用文件，保留各 UID 的版本链，不合并卡片或资源身份。

两端独立裁决同一卡片时，用无序的父版本组合识别同一次冲突。两端选出的结果不同，按裁决事件 ID 的字典序保留较大者，结果与到达顺序和设备时钟无关。两条原始事件都留档，后续编辑可以沿任一裁决继续同步。若卡片已有后续编辑，保留该编辑，再按正常版本规则接收后续变更。删卡与图片引用仍检查关联冲突和对象完整性。启动时，用同一规则处理旧版已入库的重复冲突并保留接收进度。

### 4.4 图片对象与旧文件卡

- 按 `sha256` 复用图片字节，保留各资源 UID 的版本链。
- 文件和目录卡只留在本机。跳过旧批次中的文件卡及其备注、置顶和粘贴计数，照常确认原批次水位。

### 4.5 时钟

- 用 `change_id` 和 `parent_change_id` 判定是否快进或冲突；`seq` 只用于推进游标，`rev` 不是跨设备版本，`updated_at` 只用于展示和排序。
- 拉取到的条目 `ts`（记录时间）按原值写入，保证列表顺序一致。

---

## 5｜局域网同步（设备间）

已接通手动 LAN 收发。接收端补齐并校验图片后提交本批，失败时从最后确认的批次继续。LAN 使用 8 MB 档和每方向最多 32 批。新版收到旧文件对象时跳过其字节，继续确认原批次。本机 TCP 双库测试通过，双机和 Windows 原生界面未验。

### 5.1 配置项

| 项 | 默认 | 说明 |
|---|---|---|
| 设备名称 | `ClipLine@<主机名前 8 字>` | 可改，作为对端显示名；可勾「不上传到云端」 |
| 局域网同步开关 | 关 | 关掉不监听端口、不广播 |
| 端口 | 47821 | 可保存 1–65535；配对或手动收发期间不可编辑 |
| 自动发现 | 开 | UDP 47822 广播；关掉只能手填 IP |
| LAN 自动同步 | 关 | 局域网开启后可独立启用，约每分钟与已配对设备收发 |
| 配对窗口 | 120 秒 | 只在窗口内接受配对握手 |

LAN 自动同步复用手动双向收发和已确认水位，只拨登记地址，不由发现报文触发。每轮依次尝试已启用的配对设备，离线或忙碌时留待下一轮；每轮结束等约 60–70 秒再试，避免两端持续同时拨号。暂停后在批次边界停下，恢复时唤醒自动同步；关掉自动同步不打断已开始的会话，也不影响手动收发。

### 5.2 发现

- UDP 广播包：`CLIPLINE1\0{device_uid}\0{name}\0{port}\0{status}`，每 2 秒一次，255.255.255.255 + 各网卡子网广播地址。
- 收包更新 `sync_device.last_seen`（≥60 秒没更新 ⇒ 显示「离线」），不触发自动同步。
- 手动 IP：`192.168.1.20:47821`，用于跨 VLAN 或防火墙拦广播的情况。

### 5.3 多台设备

- 不设「主设备」：N 台两两同步（`sync_device` 每行一条），或只在「我的设备」里勾若干台做全网状。
- 3 台以上时用**变更转发**：A→B 已经同步过的变更，B 再推给 C（`sync_change` 不删源，直到所有对端确认），避免必须两两直连。
- 同一台设备同一时刻只跑一个任务（`sync_task` 里按 `device_row` 互斥），全局最多 2 个并发任务。

---

## 6｜WebDAV 同步（云端）

### 6.1 目录布局

```
<用户填的 WebDAV 目录>/
  keyfile.json                       # {"v":1,"kdf":"argon2id","salt":…,"verifier":…,"params":{…}}
  objects/<hh>/<id>-k<kib>-<part>.bin # hh = id 前两字符；id = HMAC(k_name, sha256)[0..16] hex
  objects/<hh>/<id>.layout.enc       # 认证的块大小，验齐后才发布；旧 <id>-<mb>-<part>.bin 仍可读
  logs/<device_uid>/<blk>.log.enc    # 该设备的追加变更日志，每块 ≤ 20MB
  heads/<device_uid>.head.enc        # 加密的 {"v":1,"cursor":n}
  snaps/<lamport>.snap.enc           # 快照：全量条目 + 对象 id 列表（加速首同步与恢复）
  tmp/                               # 上传中的临时文件，成功后 MOVE 到正式位置
```

### 6.2 分块与包大小

- 测试连接、登记、上传和拉取时都直接使用选定目录。迁移旧库时，先暂停各设备同步，再手动把原 `clipline-sync/` 内的 `keyfile.json`、`heads/`、`logs/`、`objects/` 等内容按原结构移到选定目录。保留原选定 URL、账号和密钥文件即可沿用本机已确认进度。迁完再恢复同步；已登记的设备无需重新登记。首次登记时，选定目录缺少 `keyfile.json` 会初始化新库，因此迁完前不重新登记。
-  WebDAV 图片分块滑杆设为 1–32 MiB，步长 1 MiB，默认 1 MiB。旧的不足 1 MiB 设置按 1 MiB 生效，读取云端时仍识别旧 KiB 档和旧的十进制 MB 档。LAN 和 WebDAV 变更日志的包大小不跟随滑杆。
- 先验齐对象块和 SHA-256，再发布认证布局和引用。新版能读旧档位；参与同一目录同步的设备应一同更新。
- 对象分块仍串行读写。WebDAV 任意请求收到 `429` 或 `503`，按 `Retry-After` 冷却。头值可为秒数或 HTTP 日期，缺失或无效时用 60 秒，有效等待限制在 1–86,400 秒。同一服务器（协议、主机和端口）的测试、手动和后台请求共享本次运行的冷却，期间不发新请求。冷却到期后由下一次轮询或手动操作继续，不在本轮内等待重发。`507` 表示存储空间或配额不足，不进入限流冷却。

### 6.3 增量

- 上传：本地 `sync_change.seq > heads/<自己的 device_uid>.cursor` 的变更 → 追加写日志块 → 更新 head。目前已实现按起始水位命名的加密日志块及条件创建；重复创建或写入响应丢失时回读认证，只确认一致前缀，已接入 head 发布：只在日志确认后更新，且读回认证成功后才返回可提交水位。图片对象、普通文件与目录均已接入日志引用。文件快照传输失败时，只发布该卡之前已备齐的连续日志；失败的整张卡和之后的变更留待重试，不跳过失败记录。只有云端 head 回读认证成功并保存本机水位后才计为已确认。手动上传区分无待传变更、已确认一批和未完成。
- 拉取：用 `PROPFIND Depth: 1` 枚举 `heads/*.head.enc`（除自己），只接受同源固定目录下的直接文件；列表限 1 MiB，按设备去重。设备的 head 认证后才分配进度行，进度按目录、账号、内容密钥和发件设备隔离，再按水位拉取并落库（§4.3）。
- 单轮执行：已接通串行后台入口，每轮尝试上传一个连续日志块，并独立拉取已发现设备。先上传图片与缩略图对象，再发布日志块和 head；接收时按文件头、长度和 SHA-256 校验，校验失败不落引用、不推进水位。图片没有已发布的布局时按当前设置切块，已有布局则沿用。相同对象内容共用附件字节，图片资源 UID 各自留档。
- 图片对象：按档位和块号先读云端已有密文，只条件创建缺块。「立即上传一批」复用与目标、对象、布局、块号、长度匹配的 `sync_chunk` 已验证记录，对这些块免发 HEAD、GET 和 PUT；未验证块沿用回读流程。若写分块返回 404、412 或传输中断，先回读；确认仍缺块才再条件创建一次，不覆盖已有数据。对象各块及 SHA-256 校验通过后才发布引用。失败记录区分创建目录、读块与写块。下载中断后复用已认证密文块；完整大小和 SHA-256 校验通过后才落盘。
- 后台调度：启动与保存同步偏好时接入轮询，默认关闭。启用后只运行已登记且已通过口令校验的 HTTPS 目录；周期可选 1／5／10／30／60 分钟，旧配置缺字段时默认 10 分钟。已提交的本机同步变更将触发一次尾随同步，连续 30 秒内的新变更顺延；成功后从完成时刻重新计算周期。失败按 60／120／300 秒退避。关闭后不启动新轮，已开始的轮次不强杀。每个目录复用一条 `sync_task`，重开沿用 `sync_cursor` 的已确认进度及下载端已认证的密文块；任务表不另存一份水位。后台不会因云端密钥文件缺失而重新初始化。真实服务及长期运行表现未验。
- 原生 WebDAV 配置：已把 HTTPS 地址、账号、遮罩密码与同步口令接到「数据同步」页。测试先只读验证云端密钥文件；仅遇到 404 才探测上级目录，不初始化。登记可初始化云端密钥文件，凭据由 DPAPI 保存；自动同步须单独启用。手动上传一批和拉取云端可单独运行，与后台同步和清空历史互斥。登记前要求确认口令丢失风险，分块滑杆可在 1–32 MiB 间调节；状态区读已登记目录的最近任务，不展示设计稿的示例进度和日志。Windows 原生交互未验。
- 接收文字、链接与颜色卡的首版时，用同类型和相同全文查找唯一可对应的本机首版。匹配后保留本机卡的 UID 与本机记录，用别名关联来件 UID；原始变更 ID 与日志载荷照常保留。后续根据父变更判断顺序，`rev` 用于展示修订与裁决；两边各自改出的分支仍需裁决。图片卡在首个原图引用入库并校验后，用原图对象的 SHA-256 查找唯一的本机图片首版，允许原图资源 UID 和缩略图不同。保留本机卡片和已有缩略图，把导入卡的首版及图片引用首版都关联到本机版本，后续换图、收藏和删除沿原卡同步。升级启动时，也检查旧导入副本。只有能唯一对应且未独立编辑的图片副本才会收起，导入日志、附件对象和同步水位继续保留。
- 日志按发送设备分目录。文字卡下一轮就能单独成批，无需填满。「拉取云端」只发现并接收其他设备的日志，按各自的本机水位继续。旧版若已写日志但没确认水位，核对原日志与本机历史后继续确认。
- 卡片角标：用当前登记目录的 WebDAV 上传确认水位或来源设备的拉取水位判断卡片版本，图片卡还需确认图片引用。仅完成分块或 LAN 同步不会亮勾；亮勾也不保证其他设备已拉取。WebDAV 总开关关闭或卡片显示悬停操作按钮时隐藏，文件和目录卡不显示。多选时保留左上角的同步状态，选中勾放在右上角。
- 首同步：优先读最新 `snaps/*.snap.enc`（一次请求拿全量清单），没有快照才从 `logs/` 从头回放。

### 6.4 原子性与并发

- 先写暂存密文，再用 `MOVE` 发布 head。若 `MOVE` 返回 409／405／501，先回读检查：已到目标水位就确认，仍是预期的旧水位才直接 `PUT`，有其他水位就停止。直接写也要回读认证后才确认。创建目录和写暂存文件的错误不会触发降级；失败步骤分别记录。同一设备的写入须由调度器串行；降级留下的暂存密文仍待回收。
- 两个设备同时写同一目录：各自写**自己的** `heads/` 与 `logs/<device_uid>/`，天然不冲突；`objects/` 同名同内容（内容寻址）⇒ 并发写相同字节，谁先谁后都不影响。
- 不做文件锁（WebDAV 锁在坚果云上不可靠），用「只写自己的目录 + 对象幂等」绕开。

### 6.5 压缩

- 条目元数据 JSON 先 `zstd`（level 3）再加密，1 万条纯文字从 ~12MB 降到 ~3MB 量级（未实测）。
- 图片/文件**不再压**（已按档位压过 WebP，二次压没有收益）。

---

## 7｜数据库

### 7.1 新增 10 张表（v6，现行实现）

建表源文件：`app/src/storage/db/sync.sql`（`CREATE TABLE IF NOT EXISTS`，首次连接时执行）。下表与代码逐字对齐，改列必须同步改这一节。口令、密钥、WebDAV 密码都不进 SQLite（存在 `sync_secret.bin`，由 DPAPI 保护）。

| 表 | 作用 | 关键列 |
|---|---|---|
| `sync_device` | 每台对端设备 / 每个云端目录一行，配对记录长期保留 | `kind`（lan/webdav）、`device_uid`、`enabled`、`status`、`last_sync`、`last_ping` |
| `sync_change` | 变更日志（增量的唯一来源），跨设备唯一且不可变 | `change_id`、`origin_device`、`origin_seq`、`parent_change_id`、`payload` |
| `sync_card_alias` | 云端 UID 与本机 UID 的对照 | `remote_uid` → `local_uid` |
| `sync_card_equivalent` | 已认领的等价首版，留在日志里但不取代本机当前版本 | `change_id` → `same_as` |
| `sync_cursor` | 每台设备的收发水位 | `device_row`、`push_seq`、`pull_seq`、`remote_head` |
| `sync_object` | 图片/文件的整体与状态 | `sha256`、`chunk_bytes`、`chunks`、`state`、`remote_id` |
| `sync_chunk` | 分块级进度与云端回读结果 | `sha256`、`chunk_bytes`、`idx`、`state`、`etag` |
| `sync_task` | 一轮同步的断点 | `device_row`、`direction`、`phase`、`cursor`、`state` |
| `sync_conflict` | 待裁决冲突（两版都留） | `entity`、`uid`、`local_json`、`remote_json`、`resolved_at` |
| `sync_log` | 脱敏诊断（只记类型、条数、字节、错误码） | `at`、`level`、`text` |

```sql
CREATE TABLE IF NOT EXISTS sync_device (
  id          INTEGER PRIMARY KEY,           -- 本机行号
  kind        TEXT    NOT NULL CHECK (kind IN ('lan', 'webdav')),
  device_uid  TEXT    NOT NULL,              -- 对端 device_uid；webdav 行为云端目录 id
  name        TEXT    NOT NULL,
  addr        TEXT,                          -- 局域网：IP 或主机名
  port        INTEGER,
  pubkey      TEXT,                          -- 局域网：对端 X25519 长期公钥（base64）
  url         TEXT,                          -- webdav：https://dav.jianguoyun.com/dav/xxx
  username    TEXT,
  path        TEXT,                          -- webdav：登记目录
  secret_ref  TEXT,                          -- DPAPI 保护的口令/密码在 sync_secret.bin 里的键名
  scope       TEXT    NOT NULL DEFAULT '{}', -- 勾选范围 JSON（见 8.3）
  direction   TEXT    NOT NULL DEFAULT 'both',   -- both / push / pull
  enabled     INTEGER NOT NULL DEFAULT 0,        -- 0 = 已断开但配对记录还在，1 = 参与同步
  status      TEXT    NOT NULL DEFAULT 'idle',   -- idle/online/offline/pairing/error
  last_seen   INTEGER,                       -- 最后一次成功握手
  last_sync   INTEGER,                       -- 最后一次同步完成
  last_ping   INTEGER,                       -- 最后一次心跳回包（30/60 秒两档判定用）
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL,
  UNIQUE (kind, device_uid)
);

CREATE TABLE IF NOT EXISTS sync_change (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT, -- 本机写入顺序，只在本机有意义
  change_id    TEXT    NOT NULL UNIQUE,           -- origin_device || ':' || origin_seq，跨设备唯一且不可变
  origin_device TEXT   NOT NULL,                  -- 产生这条变更的设备（转发时原样保留）
  origin_seq   INTEGER NOT NULL,
  parent_change_id TEXT,                          -- 本条基于的上一版 change_id；首版 NULL
  entity       TEXT    NOT NULL,                  -- item/asset/category/note/top
  uid          TEXT    NOT NULL,
  op           TEXT    NOT NULL CHECK (op IN ('put', 'del')),
  rev          INTEGER NOT NULL,
  at           INTEGER NOT NULL,
  payload      TEXT,                              -- 加密前的条目载荷 JSON（zstd 后入库）
  UNIQUE (origin_device, origin_seq)
);
CREATE INDEX IF NOT EXISTS sync_change_entity ON sync_change(entity, uid, seq DESC);

-- 保留线上 UID 和事件原样，本机卡片仍用原有主键。
CREATE TABLE IF NOT EXISTS sync_card_alias (
  remote_uid TEXT PRIMARY KEY,
  local_uid  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_card_alias_local ON sync_card_alias(local_uid);

-- 已认领的等价首版留在日志里，但不取代本机当前版本。
CREATE TABLE IF NOT EXISTS sync_card_equivalent (
  change_id TEXT PRIMARY KEY,
  same_as   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_cursor (
  device_row     INTEGER PRIMARY KEY,        -- → sync_device.id
  push_seq       INTEGER NOT NULL DEFAULT 0,
  pull_seq       INTEGER NOT NULL DEFAULT 0,
  remote_head    TEXT,
  remote_change_id TEXT,                     -- 对端稳定变更标识，用于校验续传断点
  updated_at     INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_object (
  device_row  INTEGER NOT NULL DEFAULT 0,
  chunk_bytes INTEGER NOT NULL DEFAULT 0,    -- 分块档位，与对象一起构成主键
  sha256      TEXT    NOT NULL,              -- 内容指纹
  bytes       INTEGER NOT NULL,
  chunks      INTEGER NOT NULL DEFAULT 1,
  state       TEXT    NOT NULL DEFAULT 'local', -- local/queued/uploading/done/partial/failed
  remote_id   TEXT,                          -- HMAC 命名后的对象 id
  updated_at  INTEGER NOT NULL,
  error       TEXT,
  PRIMARY KEY (device_row, sha256, chunk_bytes)
);

CREATE TABLE IF NOT EXISTS sync_chunk (
  device_row  INTEGER NOT NULL DEFAULT 0,
  chunk_bytes INTEGER NOT NULL DEFAULT 0,
  sha256      TEXT    NOT NULL,              -- → sync_object.sha256
  idx         INTEGER NOT NULL,              -- 块序号，从 0
  bytes       INTEGER NOT NULL,
  state       TEXT    NOT NULL DEFAULT 'todo', -- todo/checking/uploading/verified/failed/interrupted
  etag        TEXT,
  updated_at  INTEGER,
  error       TEXT,
  PRIMARY KEY (device_row, sha256, chunk_bytes, idx)
);

CREATE TABLE IF NOT EXISTS sync_task (
  id         INTEGER PRIMARY KEY,
  device_row INTEGER NOT NULL,               -- → sync_device.id
  direction  TEXT    NOT NULL,               -- push/pull/both
  phase      TEXT    NOT NULL,               -- scan/objects/log/chunks/done
  cursor     TEXT,                           -- JSON：当前 seq / 对象 id / 块号
  total      INTEGER NOT NULL DEFAULT 0,
  done       INTEGER NOT NULL DEFAULT 0,
  state      TEXT    NOT NULL DEFAULT 'running', -- running/paused/error/done
  error      TEXT,
  started_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sync_task_state ON sync_task(state);

CREATE TABLE IF NOT EXISTS sync_conflict (
  id         INTEGER PRIMARY KEY,
  entity     TEXT    NOT NULL,
  uid        TEXT    NOT NULL,
  local_rev  INTEGER NOT NULL,
  remote_rev INTEGER NOT NULL,
  local_json TEXT    NOT NULL,
  remote_json TEXT   NOT NULL,
  created_at INTEGER NOT NULL,
  resolved_at INTEGER,
  choice     TEXT                            -- local/remote/both/merged
);
CREATE INDEX IF NOT EXISTS sync_conflict_open ON sync_conflict(resolved_at);

CREATE TABLE IF NOT EXISTS sync_log (
  id    INTEGER PRIMARY KEY,
  at    INTEGER NOT NULL,
  level TEXT    NOT NULL,                    -- info/warn/error
  text  TEXT    NOT NULL                     -- 只记类型/条数/字节/错误码
);
```

- 加表靠 `CREATE TABLE IF NOT EXISTS`，升列只看列不看版本号（`sync_device.last_ping` 就是这么补进去的：`app/src/storage/db/sync.rs` 里按 `(表, 列, 声明)` 清单逐条比对后 `ALTER TABLE`）。
- `sync_object` / `sync_chunk` 的主键带 `device_row` 与 `chunk_bytes`：同一份字节在不同云端目录、不同分块档位下各记一行，互不覆盖。
- `sync_device.enabled = 0` 表示断开但配对记录保留（卡片留灰、按钮换「连接」，回来不用六位码）；只有「移除设备」才删这一行并连带删 `sync_cursor`。

### 7.2 断点与崩溃恢复

- 读取云端密钥前启动 `sync_task`，在 `sync_log` 留下关键步骤及脱敏错误。`sync_cursor` 可提前建零值行，但只在批次确认后推进。
- 上传前，按目录、对象哈希与分块大小在 `sync_object` 和 `sync_chunk` 登记计划。分块状态为 `todo`（待传）、`checking`（核对云端）、`uploading`（正在写）、`verified`（回读校验通过）、`failed`（失败）或 `interrupted`（上次退出时未结束）。诊断记录不替代云端回读，也不代表批次已确认。旧同步表数据由新版启动时迁移。
- 加密块放在 `objects/<对象 ID 前两位>/<对象 ID>-<分块档位>-<块号>.bin`。对象 ID 由内容哈希和命名密钥计算，不是文件名。续传时从云端读回已有块，只补缺块；下载端会复用本地已验证的密文块。
- WebDAV 使用 `ureq`，只请求 HTTPS，不跟随重定向。分块请求的写入和读取等待各为 120 秒，不限制整个附件或同步轮次。非分块请求的写入和读取等待各为 15 秒，单请求总时限为 45 秒。 `clipline.log` 记录失败请求的方法、HTTPS 地址、HTTP 状态码或传输错误类别，MOVE 失败时也记目标地址。注册入口拒绝带认证信息、查询串或片段的 URL；日志不写请求头、凭据或响应内容。设置页仍显示简要失败步骤。
- `tmp/` 残留的暂存密文尚未接通自动回收。

### 7.3 与现有维护的关系

- `prune`（保留期）删掉的条目同样写 `sync_change(op=del)`，对端跟着落墓碑。
- `sweep_orphans` 只清 `ref_count <= 0` 且无引用的 asset；**待裁决冲突引用的对象不参与清理**（`sync_conflict` 里的 JSON 里有 sha 引用，判定时一起查）。
- 重置 / 清空历史：同时清 `sync_change` / `sync_task` / `sync_conflict`，但**不清 `sync_device`**（配对关系保留），并在界面提示「已配对设备需要重新选择同步范围」。

---

## 8｜界面

### 晾衣绳通道纸签

见 [界面稿第 5 节](../../design/clipline-rope/multi-mode.html#sync-badges)。纸签跟随左上角工具条：多选时排在「展开／收起」之后，平时排在「多选」之后。小于 1460px 显示字形和 LAN 台数，宽窗显示文案和最多 3 个设备头像，余数用 `+N` 表示。LAN 开启且有配对记录即显示，全离线或软断开仍保留灰签；悬停 150ms 查看最多 5 台设备与上次同步时间。点击可在新开或已开设置窗切到对应标签。

WebDAV 总开关开启且当前目录至少同步成功一轮后显示纸签，自动同步不是显示前提。最近成功时间按已登记目录保存在本机，后续失败转为琥珀待重试，不让纸签消失。升级时若旧版本已将最后一次成功覆盖为失败，无法还原旧记录，需等下一轮成功。通道纸签仅显示通道状态，单张卡片的云朵保持原样。

### 8.1 设置侧栏

新增第 7 项「数据同步」（在「数据管理」之后、「关于」之前），`Page::all()` 从 7 项变 8 项。图标：两根绳结 + 箭头（与晾衣绳主题一致，不用云朵图标）。

### 8.2 页面结构（7 段，全部落在 `settings.html` 的同一张 sheet 里）

1. **局域网同步**：总开关、端口、自动发现和自动同步。局域网放在首节；关闭时，不能编辑本机设备名、操作配对设备或添加设备。端口默认 `47821`，输入后点「保存端口」或按回车。
2. **本机设备名**：一行输入，用于在对端显示这台设备。
3. **同步口令**：默认遮罩，可用输入框右侧的眼睛显示或隐藏。同步页输入框聚焦时用主题强调色描边。
4. **我的设备与添加设备**：点「打开配对窗口」显示 120 秒倒计时，启用自动发现时立即搜索，始终可手填 IP。建立配对连接后，接收端用纸签显示六位码，发起端输入并验证。失败时保留面板和原因，可重试或收起。
5. **WebDAV**：文件夹地址、账号、应用密码、图片分块滑杆（1–32 MiB）、「测试连接」、「立即上传」「拉取云端」和总开关。编辑时用当前 Windows 用户的 DPAPI 保存同步页草稿，重开后回填地址、账号、应用密码、同步口令、设备名和手填 IP／端口；应用密码和同步口令仍遮罩。草稿不参与同步，也不替换已登记凭据。保留只读的连接测试。未填同步口令时只验证目录可访问。每台设备首次手动收发前都要登记，接入已有云端库时须填写原同步口令。 WebDAV 的登记按钮旁展示口令风险确认，手动收发灰显时提示先登记或从「同步状态」恢复。WebDAV 同步失败时，本次运行的同步记录中显示失败步骤、原因和可用的 HTTP 状态码，不显示请求地址、凭据或响应正文。
6. **内容范围**：共用范围开关独立于传输方式。WebDAV 标题右侧的总开关只控制云端；关闭时不能编辑云端配置、登记、测试或手动收发，后台不发起新一轮，已登记凭据与进度保留。总开关默认开以保留旧版手动入口，自动同步仍默认关。地址、账号和应用密码占三行，输入框左右边缘对齐。
7. **同步状态与冲突**：当前任务进度（麻绳进度条 + 已传/总数 + 可暂停）、最近 5 条同步记录（时间/类型/条数）、**待处理冲突 N 条**（点开对比窗）。

### 8.3 内容范围（勾选，五组）

| 组 | 默认 | 备注 |
|---|---|---|
| 正文（文字/链接/颜色） | 开，不可关 | 关掉等于不做同步 |
| 图片卡同步 | 默认开 | 关闭后新增图片卡留在本机，接收照常；重开不补发关闭期间的变更 |
| 备注与分类 | 开，可关 | 关闭后不发布本机备注、分类和归类改动；正文和接收不受影响，再次开启不补发 |
| 置顶与收藏 | 开，可关 | 关闭后不发布本机置顶和收藏改动；仍可接收，重开不补发 |
| 设置与统计 | 开（按本次拍板） | **白名单字段**：主题、强调色、圆角/字号/卡片缩放、语言、通知开关与位置、保留规则、快捷粘贴开关和模式。**不同步**：所有热键（含快捷粘贴键位和修饰键）、数据目录、更新检查频率、设备名、同步口令、WebDAV 配置与凭据。统计只同步 `paste_count`（取较大值） |

LAN 和 WebDAV 共用同一份设置变更日志，每个字段独立记版。首次只发布非默认值，默认配置不会和已有设置争抢；校验并接收后，下次启动才应用，保留本机白名单以外的设置。保留规则不会在收件或启动时触发清理，生效后沿用本机已有的清理规则。同步设备须一同更新。开放了「白名单设置」开关，粘贴次数仍同步。关闭后不记录新的本机设置编辑；已记录的版本照常同步，对端版本仍可收进日志、转发和裁决，但不应用到本机设置。再次开启不补录本机旧编辑，也不应用截至开启时已收到的旧值；开启后新收到的版本仍按正常规则处理。

图片卡范围：写日志前隔离整张本机新增图片卡，包括备注、置顶、收藏、分类关联、粘贴计数与图片字节。首次快照也排除关闭期间留在本机的图片卡。再次开启后只发送新卡和原已同步卡的新编辑。继续接收、转发已入日志的版本。

白名单设置在本地即时生效。连续编辑停歇 1 秒后，同步日志按字段发布最终值，改回起始值的字段不生成记录。待写值保存在 `meta`，重启时可恢复写入。

接收远端删卡事件时，现有卡片写删除标记并保留附件，由绳尾收纳袋提供恢复和彻底删除。未知卡片只保留删卡事件，`item` 不生成占位行。升级无需迁移历史删除记录。

备注与分类范围：写日志时排除关闭期间的本机改动。正文版本沿用最后一次发布的分类关联，不带上仅位于本机的分类；收到未改归类的正文版本也不覆盖本机归类。若在首次同步前关闭过该范围，不从存量快照补发备注、分类或归类；仅留本机且从未发布的分类不会因编辑或被引用而补发，可开启后新建分类再归类。已记录的版本仍能收发；保存备注裁决会写新版本，关闭时只可对照。

置顶与收藏范围：沿用置顶的独立日志与卡片版本中的收藏值，不因关闭而变更发送进度。正文编辑沿用上次发布的收藏值，入站正文未变更收藏值时不覆盖本机收藏。首次同步前关过此范围时，存量置顶与收藏不进入初次快照。置顶分叉可选任一端，包括取消置顶；关闭范围时只可查看，重新开启后才能保存置顶裁决。收藏分叉随卡片版本裁决。

状态区：先展示当前连接校验、推送或拉取阶段，只统计发送端已确认或接收端已入库的批次。接收入库后刷新待裁决数量。裁决入口下方列本次运行最近 8 条同步结果，不落盘，不记录设备标识、地址或卡片内容。按 LAN 与 WebDAV 分别提供本次运行的暂停开关。暂停不截断在途批次、提交或确认；下一批开始前停止，日志区分主动暂停与未完成。恢复会唤醒已启用的 WebDAV 轮询；LAN 和 WebDAV 手动操作需重新发起，沿用已确认进度。LAN 另一端若在传输中断开，仍可能显示未完成；配对与 WebDAV 只读连接测试不受暂停影响。没有已知总量时，阶段条只标记当前阶段。WebDAV 传输附件时显示当前对象已校验的分块数，含回读或续传缓存中的已验证分块。对象校验与批次确认分开计数，不估算整轮字节百分比、速率或剩余时间。

旧版留下的 `sync/files-v1/<sha>.bin` 是未加密的 `CLFILES1` 文件卡快照，包含相对路径、目录结构和原始文件字节，不含原机绝对路径。`sync/objects-v1/<布局>/<对象 ID>` 是发送侧的加密分块缓存，可以同时包含文件快照和图片，也可以因分块布局变化而保留同一对象的多份缓存。

启动和换档后扫描本机缓存；程序持续运行时，每 24 小时再扫一次。换档后，能按本机长度和 SHA-256 重建的非当前档位发送缓存可立即回收；周期扫描也会回收保存满 7 天的可重建发送缓存和下载断点。有同步正在收发时，稍后再试。不认识的目录、无法确认源字节的密文、`files-v1` 快照和 `images-v1` 图片保留。回收不请求云端，不改已发布布局或同步水位；过期的下载断点再次续传时需要重新获取。

「数据管理 → 数据操作 → 清理文件卡」提供显式清理。先扫描本机文件和目录卡、已核对文件头及 SHA-256 的快照，以及由 `sync_object` 唯一匹配到这些快照的发送分块；两级确认后再次核对范围，有变化不删。先在同一事务删除文件卡及其附属记录，再清理可识别的缓存；磁盘清理失败会单独提示。原文件、图片、未识别对象、同步日志与水位、云端数据不动。

### 8.4 右键菜单二级

一级「数据同步 ›」放在「归类到分类」与「删除」之间（不与删除相邻）。悬停 120ms 展开二级：

```
数据同步            ›
   ├─ 发送到设备   ›   ┌ 书房台式机   ● 在线
   │                   ├ 备用笔记本   ○ 离线（排队）
   │                   └ 手动输入 IP…
   └─ 发送到 WebDAV    （未配置时灰显，尾巴提示「先配置 WebDAV」）
```

- 多选态：菜单项改为「把选中的 N 条发送到…」，二级列出同一批设备。
- 当前实现：「归类到分类」与「删除」之间加了入口，删除前有分隔线。悬停约 120 ms 或点击／回车打开设备列表；浮层优先放右侧，空间不足时翻左。多选入口显示条数。设备列表只列已配对设备，不推测在线状态；暂不支持手填 IP 直接发送、离线排队和 WebDAV 选卡发送。设置页不放菜单示意。
- 复用 LAN 的加密连接、信任检查和暂停机制，一次只发所选文字／链接／颜色的正文，最多 100 张、正文总计 1 MB，另限编码后整包 3 MB。接收端在一个事务内建独立卡片，提交后确认；同一设备的同一卡片同一版正文重试不重复建卡，不覆盖接收端编辑。普通同步水位不变；收到的副本之后可随接收端的常规同步流转。附件、备注、分类、收藏与置顶不随副本发送；包含图片或文件的选区不开放发送。

### 8.5 冲突对比窗（560×420）

- 左「本机版本」/ 右「对端版本」两栏纸卡：正文/备注/分类/置顶差异用荧光底标出，相同部分灰化。
- 底部四个操作札：保留本机 / 用对端 / 两个都要 / 合并备注（选它时下面出现备注输入条）。
- 顶部一行「来自 <设备名> · <时间>」；有 N 条冲突时右上角「上一条 / 下一条」。

---

## 9｜依赖与体积

| 用途 | crate | 说明 |
|---|---|---|
| AEAD | `chacha20poly1305 = "0.10"` | XChaCha20-Poly1305，24 字节 nonce |
| KDF | `argon2 = "0.5"` | Argon2id，参数见 §3.2 |
| 派生 | `hkdf = "0.12"` + `hmac = "0.12"` | 子密钥与 verifier、对象命名 |
| 交换 | `x25519-dalek = "2"` | 局域网配对与临时会话 |
| 随机 | `rand = "0.9"` | salt / nonce / device_uid |
| 擦除 | `zeroize = "1"` | 口令与 MK 用完清零 |
| 编码 | `base64 = "0.22"` | keyfile / pubkey / JSON 里二进制 |
| 压缩 | `zstd = "0.13"` | 只压元数据 JSON |
| 密码保护 | `windows` 加 `Win32_Security_Cryptography` | DPAPI `CryptProtectData` / `CryptUnprotectData` |
| WebDAV | `ureq` | 保留 WebDAV 方法和 Basic 认证，按 `Retry-After` 暂停请求 |
| 局域网 | `std::net` + 线程 | 不引 tokio |

- 预计 exe +1.5–2.5MB（未验证），编译时间 +30s 量级。
- 不新增异步运行时；所有网络 IO 在专用线程里跑，UI 用 `async-channel` 收进度（已有依赖）。

---

## 10｜分期与验收

| 期 | 内容 | 验收 |
|---|---|---|
| S1 | 10 张表 + `sync_change` 埋点（item/asset/category/note/top 的写路径）+ 设置字段 | 单测：每条写路径都产生一行 `sync_change`；`cargo test` 全绿；现有 183 项不回归 |
| S2 | 加密模块（KDF/AEAD/命名）+ 对象切块与本地对象库 | 单测：同口令跨库互解、错口令 verifier 不匹配、块边界（0B/1B/20MB±1）、篡改一字节必失败 |
| S3 | WebDAV 客户端 + 上传/拉取 + 断点 + 限速退避 | 对本地「假 WebDAV」（`docs` 里给脚本口径）跑通首次全量、二次增量、中途 kill 后续传；坚果云实机另计 |
| S4 | 局域网：identity / 自动发现 / 一次性六位码配对 / 会话加密 / 传输 | 两台机配对成功与配对码错位被拒；拔网线中断后续传；第三台加入后三角同步收敛 |
| S5 | 冲突裁决窗 + 右键二级菜单 + 设置页七段 | 构造冲突 → 四个选项各验一次 → 两端收敛 |
| S6 | 设置与统计同步（白名单字段）+ 维护任务 | 改主题/圆角两端跟随；热键与账号不被同步；`paste_count` 取较大值 |

每期都不放宽断言；S1 完成时必须确认 `check` 0 告警。

---

## 11｜风险、禁止与注意点（按评审意见补充）

**必须注意的**

1. **时钟不可信**：裁决只看 `rev` / `seq`，时间戳只做展示；否则两台机差几分钟就会误判覆盖。
2. **先对象后清单**：任何清单写入前，它引用的块必须已存在，否则断点续传会出现「清单指向空块」。
3. **删除传播要克制**：对端删除只落本机墓碑，绝不因为「对端没有」就删本机独有条目（多设备 + 离线场景必然出现）。
4. **口令丢失不可恢复**：必须有明确文案与一次勾选确认；换口令等于全量重传，做成危险操作。
5. **坚果云类限流**：请求数比字节数更致命。清单要合并、目录要 `PROPFIND depth=1` 一次拿全、对象按 sha 去重、失败退避而不是死循环重试。
6. **首次全量是最坏情况**：1 万条 + 2GB 图片，必须可暂停、可限速、显示「预计剩余」，并且首同步前给一次「只同步最近 30 天 / 只同步收藏」的裁剪选项。
7. **安全面**：WebDAV 密码、设备私钥走 DPAPI；日志绝不落正文；配对窗口默认 120 秒且失败有锁；`verifier` 只暴露 8 字节。
8. **协议版本**：`keyfile.v` 与日志块头都带版本号；老客户端遇到新版本要拒绝并提示升级，不能半懂不懂地写入。
9. **同步与清理的竞态**：`sweep_orphans`、`prune`、`重置` 与同步任务不能同时跑；同步期间这两类维护任务排队。
10. **多实例**：单实例锁已存在；同步线程内再取一次库写锁，避免与 UI 写并发冲突（`busy_timeout=3000` 兜底）。
11. **只读/便携盘**：数据目录可能只读；`sync/` 缓存目录写不了时要把同步整体禁用并提示，而不是半途报错。
12. **统计语义**：已用独立增量合并 `paste_count`，取两端较大值，不把计数更新当作正文分叉；粘贴导致的置前排序和 `last_pasted_at` 保留在本机。已在设置页「同步范围」注明目前只同步粘贴次数。
13. **设置同步的打架**：两端从同一旧版改同一字段时，保留两版，在「数据同步 → 同步状态 → 去裁决」选择本机或对端。不同字段各自合并；已经收到新值后，再主动保存该字段会产生下一版。
14. **隐私**：设备名会写进云端清单；提供「只在局域网显示真名，云端用随机名」的开关。

**禁止（本次方案里明确不做）**

- 禁止上传整个 `clipline.sqlite3`。
- 禁止把口令、MK、WebDAV 密码写进 `settings.json`、日志、`sync_log`、URL 查询串。
- 禁止在未配对的情况下接受局域网数据写入。
- 禁止为「同步方便」放宽删除的两级确认或跳过 `blob_in_use` 检查。
- 禁止在同步代码里硬编码任何服务商地址（GitHub、坚果云都不进代码）。

---

## 卡片名称与来源

LAN 和 WebDAV 共用的卡片载荷中保留图片文件名，不发送原路径。旧日志中的空图片名不会覆盖本机已有名称。

来源应用名称和图标设为两个默认关闭的发送开关。图标依赖名称开关，仅附带不超过 32 KiB 的 PNG，和卡片一起加密发送。接收端按内容复用图标文件，不发送本机来源 ID 或程序路径。关闭开关不撤回已记录的版本；重新开启不重写旧日志。各台设备需先升级，再同步含新字段的卡片。

保留 Win32 图标的透明通道，对没有透明通道的旧图标使用系统提供的透明遮罩。旧文件不批量修改；再次从同一应用复制时，若成功取到新图标，就替换应用的图标引用。

## 12｜未验证清单

- 坚果云 WebDAV 的实际限流阈值、月流量、`MOVE` 原子性、`PROPFIND depth=1` 的返回规模（1000+ 条对象时的响应时间与大小）。
- `zstd` + AEAD 后条目元数据的实际压缩比（§6.5 的 12MB→3MB 是估算）。
- 新增 crate 对 exe 体积与冷启动的实际影响。
- 两台真机在同一子网的 UDP 广播可达性（Windows 防火墙默认规则会拦入站，需要在配对时引导放行）。
- 20MB 块在 100Mbps 局域网下的实际吞吐与 UI 进度平滑度。
- 冲突裁决后两端收敛的时序（需要 S5 实测）。
- 3 台以上设备的三角同步收敛时间。
