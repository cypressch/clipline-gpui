# 代码结构与模块职责（app/src）

> 开发规范补充（2026-11-20，用户要求）：性能和内存占用是硬指标；页面设计必须重视交互，该有的 hover / 按下 / 开关 / 弹窗动效与鼠标反馈都要有，不然就只是死跳转。

> 更新时间：2026-11-17 晚（第三次模块重组：目录化 + line 拆分）
> 适用范围：app/src 下的 Rust 源码组织与新增文件放置。
> 变更原则：只做结构整理，不改业务逻辑、不改函数/类型签名、不引入依赖；模块路径变化见第 5 节。

## 1. 目录总览

~~~
app/build.rs            构建脚本：用 SDK 的 rc.exe 把图标与版本信息嵌进 exe（配合 scripts/release.bat）
app/assets/*.ico        窗口/任务栏图标源文件（默认 icon.ico，其余为各主题色）
app/src/
├── main.rs              入口：DPI、单实例、设置加载、窗口创建、各层组装（GUI 子系统，无控制台）
├── motion.rs            动效出帧节奏：60 / 90 / 120 / 屏幕刷新率限帧，绳窗与各独立窗共用
├── preview/             无边框单图预览卡（独立窗口：屏幕居中、图内左上角信息面板、可缩放，大图才露系统看图器）
│   └── mod.rs           预览卡状态/渲染/缩放/关窗，Target（进卡要的元数据）
├── shell/               壳层：跨窗口状态、设置窗、主题、文案、自启动
│   ├── mod.rs
│   ├── app_state.rs
│   ├── theme.rs
│   ├── i18n.rs
│   ├── autostart.rs
│   └── settings/        设置窗（按「壳 / 页面 / 构件」拆）
│       ├── mod.rs       页面枚举、SettingsView 状态与改键逻辑、open()
│       ├── window.rs    Render：标题栏（红绿灯）、侧栏、内容区、底栏、打开动效
│       ├── widgets.rs   行、木夹纸签单选、绳扣开关、操作札、绳子滑杆、当前调色板
│       ├── fonts.rs     字体下拉浮层
│       ├── resize.rs    边框/四角热区拖拽改大小（自绘，跟手循环）
│       └── pages/
│           ├── general.rs     常规页
│           ├── clipboard.rs   剪贴板页
│           ├── look.rs        外观页
│           ├── data.rs        数据管理页（概览 / 保留 / 旧版数据 / 操作 / 位置）
│           └── invoke/        呼出与快捷键页
│               ├── mod.rs     页面结构与状态
│               ├── keycap.rs  键帽 / 木夹 / 键帽组
│               └── rope.rs    绳段与三种动效
├── line/                晾衣绳主界面
│   ├── mod.rs           LineView 状态、筛选/分页/滚动、编辑保存、绳子几何
│   ├── render.rs        Render 实现：卡片、折叠卡、底部胶囊、动效
│   ├── cards.rs         卡片外观、失效判定、颜色解析、文件配色、临时拖出文件
│   ├── search.rs        搜索命中：字节区间、片段与 StyledText 高亮，只消费快照
│   ├── fileicon.rs      文件/文件夹十族格式图标（44×54 纸型 + 20×24 列表版，glyph 按 size/18 缩放）
│   ├── clip.rs          卡片夹五款造型、预览卡专属夹 B、回形针路径与配色
│   ├── fold.rs          时间范围折叠（三日内 / 一周内 / 更早前）
│   │   ├── catpick.rs   「添加到分类」弹窗（右键菜单的下一层，含无分类/新建分类）
│   ├── category.rs      分类八色/底栏胶囊/卡片标记/分类管理面板（P3）
│   ├── dye.rs           染色样卡：连续 HSV 取色 + HEX/RGB/HSL 输入
│   ├── note.rs          备注常驻展示（纸底便签 / 卡下票根）+ 备注弹窗（P3）
│   ├── jolt.rs          换一批 / 改一张的卡片反馈动效（A 整排拨动、B 单卡捏一下）
│   ├── overlays.rs      预览与编辑浮层
│   ├── peekimg.rs       预览/大图的按显示尺寸解码 + 有预算的自持图片缓存（内存）
│   ├── slide.rs         控件滑动让位：约 160 ms 缓动与反向折返，减少动效直接到位
│   ├── scale.rs         卡片缩放：80–150% 的几何、字号、页容量与窗口高
│   └── menu.rs          卡片右键菜单（方案 C：一叠便签 + 卡通回形针）、菜单几何与键盘
├── clipboard/           剪贴板域
│   ├── mod.rs           监听、解析、去重/上限/保留期、落库、复制写回
│   ├── source.rs        来源应用进程名 + 保留透明度的 PNG 图标（内容寻址落盘）
│   ├── text.rs          全文缓存与按需读取、库内搜索、缩略图回填
│   └── organize.rs      分类与备注的对外接口（P3）
├── storage/             数据与时间
│   ├── mod.rs           设置、便携数据目录（ClipLineData）与子目录
│   ├── model.rs         数据模型 ClipItem / Kind、去重指纹、列表摘要
│   ├── db/              SQLite 数据层（schema.sql 建表、单连接、PRAGMA、老库升级）
│   │   ├── mod.rs       连接、PRAGMA（WAL 降级）、meta、uid、v1→v2 升级
│   │   ├── item.rs      item / item_file / item_note 读写与淘汰
│   │   ├── source_app.rs 来源应用维表（每程序一行，图标挂这里）
│   │   ├── category.rs   分类增删改/排序/颜色 + 备注读写（P3）
│   │   ├── asset.rs     图片/图标内容寻址落盘 + asset 元数据 + 换字节（重压）
│   │   ├── stats.rs     数据概览统计、孤儿盘点、清空历史与重置清理
│   │   ├── sync.rs      同步数据层：设备、变更日志、游标、对象与分块、冲突、别名
│   │   ├── sync/        同步入库与裁决（`incoming.rs`：写入事务、等价首版认领、冲突表）
│   │   └── schema.sql   建表脚本（6 张表 9 个索引，无外键）+ sync.sql（10 张同步表）
│   ├── compress.rs      入库重编码：档位判定 + WebP 编码 + 16bit/动图识别
│   ├── repack.rs        存量重压后台任务（进度、取消、失败跳过）
│   ├── maintenance.rs   数据管理：概览统计、失效扫描/清理、清空、重置、数据目录迁移
│   ├── sync_crypto.rs   口令派生（Argon2id）→ 主密钥 → HKDF 三把钥匙、分块加解密
│   ├── sync_secret.rs   同步口令与凭据（DPAPI 槽、`keyfile.json` 读写）
│   ├── sync_object.rs   密文对象库与分块缓存（`sync/objects-v1`、`sync/files-v1`）
│   ├── sync_cache.rs    可重建缓存的周期回收与换档回收
│   ├── sync_batch.rs    变更批次组装：从日志按批取载荷、大小上限与顺序
│   ├── sync_dav.rs      WebDAV：目录枚举、对象传输、条件创建、限流冷却、单通道锁 `RUN`
│   ├── sync_worker.rs   WebDAV 后台轮询、手动推送单槽队列、退避与已确认进度
│   ├── sync_lan.rs      LAN 协议：发现包、六位码握手、身份证明与信封格式
│   ├── sync_lan_service.rs LAN 服务：监听、心跳 Ping、配对登记、整轮收发、正文副本队列
│   ├── sync_files.rs    附件与图片对象的收发（先对象后引用）
│   ├── sync_settings.rs 同步范围的逐字段白名单与裁决
│   ├── sync_activity.rs 同步状态快照（阶段、进度、纸签到状态位，供 UI 只读取用）
│   └── timefmt.rs       本地日期分组与时间文案
├── migrate/             旧数据迁移
│   ├── mod.rs           Tauri 旧 schema 映射、三策略、来源汇总
│   ├── legacy_json.rs   上一代 data.json → SQLite（改名留底）
│   └── view.rs          迁移提示窗
└── platform/            Win32 集成层
    ├── mod.rs
    ├── win_frame.rs     DPI 对齐、置顶、跟随鼠标定位
    ├── hotkey.rs        全局快捷键（支持改键）
    ├── hotkey_capture.rs 改键抓键钩子
    ├── global_click.rs  点外部收起
    ├── esc_hook.rs      Esc 收起
    ├── single_instance.rs
    ├── drag_out.rs      OLE 拖出
    ├── ghost.rs         拖拽图像窗口
    ├── shell_open.rs    交给外壳：用默认程序打开路径（文件夹 = 在资源管理器打开）
    ├── log_file.rs      日志落盘：接管 stdout/stderr 写 %APPDATA%\clipline.chenclub.top\clipline.log
    ├── clock.rs         本地时钟：今天本地 00:00 的时间戳（按日期分段用）
    └── tray.rs          托盘图标与菜单
~~~

### 数据同步的四层（2026-12-10）

| 层 | 文件 | 职责 |
|---|---|---|
| 数据 | `storage/db/sync.rs`、`storage/db/sync/incoming.rs`、`storage/db/sync.sql` | 10 张 `sync_*` 表；入站事务、冲突表与等价首版认领 |
| 密码与对象 | `sync_crypto.rs`、`sync_secret.rs`、`sync_object.rs`、`sync_cache.rs`、`sync_batch.rs` | 口令派生主密钥、HKDF 三把钥匙、分块加解密、密文对象库与缓存回收 |
| 传输 | `sync_dav.rs`、`sync_worker.rs`、`sync_lan.rs`、`sync_lan_service.rs`、`sync_files.rs` | WebDAV 单通道轮次（`RUN`）与手动队列；LAN 发现、握手、心跳、整轮收发与正文副本 |
| 状态与界面 | `sync_activity.rs`、`shell/settings/pages/sync.rs`、`line/menu.rs`、`line/multi.rs` | 只读状态快照（阶段、进度、纸签、队列位）；设置页两栏、右键二级菜单、晾衣绳两颗纸签 |

同步全程只读 UI 侧快照，不在渲染里查库；协议与裁决口径见 [`docs/design/sync.md`](design/sync.md)。

## 2. 分层与依赖方向

~~~
main.rs → app / line / clipboard / storage / migrate / platform
line → clipboard（数据）、storage（时间/设置）、app（主题/文案/状态）、platform（窗口/拖拽）
clipboard → storage（数据目录）
migrate → clipboard（ClipItem）、storage（设置）
platform → 只读 storage（热键位置）与 hotkey 句柄共享，不反向依赖 line/app
app → platform（窗口置顶/托盘）单向
~~~

- platform 只跟系统打交道：不持有业务状态，需要的数据通过参数传入。
- app 是壳层：窗口、设置、主题、文案；不直接操作剪贴板数据。
- line 是视图层：可以读剪贴板数据，但不负责监听/持久化；写入一律走 clipboard 的公开函数。
- clipboard / storage / migrate 是数据层，不直接操作通知窗口。剪贴板、热键等入口仅向 `notify` 的有界队列投递事件；UI 线程负责纸票窗口。不使用系统通知 API，纸票置顶但不激活、不进任务栏。音频解码和输出不占 UI 线程。

## 3. 文件组织标准

1. 一个文件一个职责：如 cards.rs 只放卡片相关（外观/失效/颜色/临时文件），fold.rs 只放时间范围折叠。
2. 超过 1000 行必须先评估：能按职责拆就拆（line 从 1723 行拆成 5 个文件）；确实强耦合的（一个函数里大量借 self 状态）保留现状，并在本文第 6 节记录理由。
3. 建议阈值（软约束）：单文件 ≤ 800 行舒适，800–1000 行需要在提交说明/文档里写原因。
4. 模块目录的入口文件用 mod.rs；子模块按功能命名，不用 utils.rs / helpers.rs / common.rs 这种无信息名字。
5. 每个 mod.rs 顶部写一行「这个目录管什么」；每个函数保留中文注释（工程既有约定）。

## 4. 按功能拆分原则

- 先按领域分目录（app / line / clipboard / storage / migrate / platform），再按职责分文件（渲染 / 元素构件 / 范围模型 / 浮层）。
- 判定归属时问一句：「这行代码改的是谁的状态？」
  - 系统句柄、DPI、钩子、托盘的 Win32 调用 → platform；
  - 卡片的绘制与点击 → line；
  - 剪贴板读写与持久化 → clipboard；
  - 设置/目录/时间格式 → storage；
  - 旧数据兼容 → migrate；
  - 跨窗口广播、主题、文案、设置窗 → app。
- 同一份状态只允许一个归属：例如卡片列表只在 line::LineView 的内存副本与 clipboard::STORE 之间同步，不允许在别的模块再存一份。
- 图片**落盘前**按档位重编码（`storage::compress`，档位在 `settings.image_compress`），**落盘后**一律按显示尺寸解码（`line/peekimg.rs`）。两条铁律：`sha256` 取压缩后的字节（同步靠它判对端缺不缺）；单张重编码超过 1600 万像素就不压，直接留原字节——40.5MP 实测有损编码峰值 615MB，这条闸门是内存硬指标的一部分。
- 判断「这个文件还是不是图片」只看文件头 12 字节的格式魔数（PNG / JPEG / GIF / BMP / RIFF…WEBP），不解码：`item_invalid` 每帧都在跑，只认 PNG 会把压过的图全判失效，「整理」就会把好卡删掉。
- 图片文件的生命周期靠三条：换文件的人负责刷新内存路径（`clipboard::asset_epoch` + `refresh_asset_paths`）；回收文件前先问 `blob_in_use`；启动时后台跑 `db::sweep_orphans`，只清「`ref_count <= 0` 且没有任何引用」的行与盘上没人认领的文件。
- **内存硬指标 50MB**（2026-12-02 改口径，原 250MB）：看板读数取 `maintenance::MEMORY_BUDGET`，Architecture 与看板、验收阈值三处同一个数，改一处必须同改三处。超了就在看板那格标出超出量，不静默。
- **保留规则的 `0` = 不限制**：`settings.retention_days` / `settings.max_items` 传 0 时 `db::prune` / `db::trim` 直接返回空，不把 0 当 1 用；上限下限只管非零值（`MAX_ITEMS_MIN = 100`）。
- **删数据的入口都在数据管理页**，且一律「先数后删」：扫描/统计是只读的，真删必须再点一次确认；重置不留 bak、两级确认。
- **数据目录可以搬**：指针文件 `%LOCALAPPDATA%\ClipLine\data-dir.txt` 在解析顺序里紧跟 `CLIPLINE_DATA_DIR`；迁移只复制不移动，因为数据目录是进程启动时定死的（`OnceLock`），换目录必须重启。
- 覆盖层与独立窗的**鼠标滚轮 / 拖拽 / 缩放键**一律走 platform 的低级钩子（`global_click` 转交 `preview::queue_wheel/queue_pan`、`esc_hook` 转交缩放键），
  不挂在元素监听上：绳窗是 `WS_EX_NOACTIVATE`、预览窗常拿不到焦点，Windows 只把滚轮发给焦点窗，gpui 的 `on_mouse_down` 也收不到；
  `.occlude()` 还会把祖先根的 hitbox 从命中列表里摘掉。详见 IMPLEMENTATION 16.34–16.38（待办与未验在 BACKLOG.md）。
- **设置窗是独立任务栏窗口**：客户区不留系统边框（`WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX`），最小化和任务栏恢复都回到同一扇窗，不再靠托盘或齿轮兜底；绿点最大化取当前显示器 `rcWork` 当外框，避开任务栏，还原用进入最大化前的完整矩形；拖边按绘制帧采样光标，不用固定 16ms 轮询；「取消」还原打开时的设置快照并同步热键、开机启动与通知开关，已确认的数据操作不撤销。详见 IMPLEMENTATION 16.47–16.48。

- **卡片置顶与收藏独立**：`storage/db/item.rs` 管理 `item_top`，`clipboard/mod.rs` 按置顶时间与入库时间维护同口径顺序。`line/top.rs` 管理折叠、封套与复制后的定位；`line/render.rs` 分开统计实际条数与分页格数。
- **快捷粘贴与多选**：`platform/hotkey.rs` 用 ID 1（呼出）+ 2–10（槽 1–9）逐槽注册，失败只标记该槽；槽位由 `line/mod.rs` 写进可见列表快照（只收真卡片，封套不占槽）。`line/multi.rs` 管多选状态、左上工具条与五项动作，`clipboard/selection.rs` 管合并组装（文件/混合图片 → `CF_HDROP`，纯文字类 → `CF_UNICODETEXT`）；合并与快捷粘贴走同一个后台队列与粘贴注入，目标窗口不合格时只复制。复制只计数与记时，不改 `item.rev` / `item.updated_at`。
- **搜索高亮与备注**：`storage/db/item.rs::search_ids` 把未删备注也纳入（`item_note.body` 的 EXISTS），命中集只回 id；`line/search.rs` 管字节区间、片段与 `StyledText::with_highlights` 的配色，`line/render.rs` 只消费快照（`search_deep` 里按需取的全文），渲染期不查库。可见命中原位高亮、被裁掉用片段窗；搜索态备注固定一行，只有备注自身悬停才换片段；`↑↓` 逐命中、`Esc` 两拍（先清词并退出输入，再收绳）。
- **卡片缩放**：`line/scale.rs` 是唯一真源（80–150%、`cs/pitch/font`、`window_height`、`capacity`）；设置滑杆与绳窗 `Ctrl+滚轮` 都写 `settings.card_scale`。缩小时按舞台宽尽量多挂（无 14 张上限），放大时窗口高 `max(427, ceil(183+235s))`；底栏胶囊与左上操作层不缩放。
- **动画帧率与启动状态**：`motion.rs` 统一出帧节奏（60 / 90 / 120 / 屏幕刷新率；0 跟随所在显示器，读不到回落 60，固定档还按屏幕刷新率封顶），输入事件、窗口首帧与业务定时器不受限流；`line/slide.rs` 的控件让位也走它。绳窗启动 `show: false` 只驻留托盘，热键与托盘才呼出；置顶区手动展开/收起写 `settings.top_collapsed`，复制定位造成的临时展开不写回。

- **版本与更新**：根 `Cargo.toml` 的 `workspace.package.version` 是版本真源；`version.rs` 提供运行时版本与比较，构建和发布脚本从 Cargo 取值。`shell/update.rs` 管检查频率与界面状态，齿轮红点独立刷新；`platform/update.rs` 在后台访问官方 GitHub Releases、校验便携 EXE 并准备替换。同目录副本校验通过后，系统 PowerShell 等旧进程退出再替换并保留 `.bak`；不可写时只提供发布页入口。

## 5. 模块路径变化（本次唯一接口层面的影响）

公开函数名/类型名/参数名均未改，仅模块路径因目录化改变；引用已全量更新（9 个文件）。旧路径 → 新路径：

| 旧 | 新 |
|---|---|
| crate::app_state | crate::shell::app_state |
| crate::settings_view | crate::shell::settings（`open()`） |
| crate::theme | crate::shell::theme |
| crate::i18n | crate::shell::i18n |
| crate::autostart | crate::shell::autostart |
| crate::timefmt | crate::storage::timefmt |
| crate::migrate_view | crate::migrate::view |
| crate::win_frame | crate::platform::win_frame |
| crate::hotkey / crate::hotkey_capture | crate::platform::hotkey / crate::platform::hotkey_capture |
| crate::global_click / crate::esc_hook | crate::platform::global_click / crate::platform::esc_hook |
| crate::single_instance | crate::platform::single_instance |
| crate::tray | crate::platform::tray |
| crate::drag_out / crate::ghost | crate::platform::drag_out / crate::platform::ghost |

不变：crate::clipboard、crate::storage、crate::migrate、crate::line（对应文件改为同名目录下的 mod.rs，路径不变）。

main.rs 里用 `use crate::shell::{app_state, settings, theme};` 引进来，业务代码只改模块路径。

更名：`src/app/` → `src/shell/`（2026-11-24）。原因：包目录本来就叫 `app/`，`app/src/app/` 读起来像重复目录；壳层叫 shell 更直白。设置窗同时拆分：`shell/settings/` 下 mod（状态+逻辑）/ window（外壳）/ widgets / fonts / pages/（含 invoke 的 keycap、rope）。

## 6. 本次未拆 / 暂缓与理由

| 文件 | 行数 | 判断 |
|---|---|---|
| clipboard/mod.rs | 953 | 单一领域（剪贴板读写），Win32 导入集中在顶部，与 next_id/自我写入抑制标记强耦合。2026-11-26 数据层重构时拆出 source.rs（来源应用/图标），回到 800–1000 的下沿 |
| clipboard/source.rs | 199 | 取所有者进程名 + 抽图标 + 内容寻址落盘，职责单一 |
| migrate/mod.rs | 903 | 一次性迁移管线，映射/策略/单测同在一个流程里，拆开主要制造跳转成本，保留；2026-11-26 已把上一代 data.json 的导入拆到 legacy_json.rs |
| migrate/legacy_json.rs | 185 | 上一代 data.json → SQLite：图片重登记、改名留底、失败回滚 |
| storage/db/item.rs | 858 | item/item_file/item_note/item_image 四表的读写与淘汰，与上面 7 张表强绑定，保留；P2 后又加了摘要装载/搜索/缩略图，v4 又把图片三列搬进 item_image |
| clipboard/text.rs | 103 | 全文缓存 + 按需读取 + 搜索 + 缩略图回填，单文件职责「正文按需」 |
| storage/db/source_app.rs | 168 | 来源应用维表读写（upsert/装载），职责单一 |
| storage/db/category.rs | 300 | 分类 CRUD/排序/颜色 + 备注读写；界面接线前暂挂 allow(dead_code)，接完删掉 |
| storage/db/upgrade_tests.rs | 200 | v1 快照 + 升级/幂等单测，只测试用 |
| storage/db/asset.rs | 560 | 内容寻址落盘 + 引用计数 + 替换字节（重压用） |
| storage/compress.rs | 430 | 入库重编码：档位判定、WebP 编解码、16bit/动图识别 |
| storage/repack.rs | 200 | 存量图片按当前档位重压的后台任务（进度、取消、单张事务） |
| storage/mod.rs | 400 | 设置 + 便携目录与指针文件解析（CLIPLINE_DATA_DIR → 指针 → exe 同级 → %LOCALAPPDATA%）+ 压缩档位的进程内副本 |
| line/render.rs | 1940 | 纯渲染实现，已超 1000：「继续拆需要把 render 函数切成多个方法，borrow 关系复杂、回归风险高」这条依然成立，暂缓（已把浮层拆到 overlays.rs、右键菜单拆到 menu.rs）；下次动这里优先抽「卡片网格」与「底栏」两个方法 |
| line/mod.rs | 1079 | 状态 + 业务方法（菜单、编辑浮层、复制、分页、滚动都在这里）；已超 1000，理由是这些状态共享借用关系，再拆要先抽出独立的交互状态机，本轮不做，记录在此 |
| line/clip.rs | 718 | 夹子造型库：五款卡片夹 + 预览夹 B + 回形针路径/配色，全是纯绘制函数，只依赖 palette 与尺寸参数；单文件职责单一（夹子），未超 800 |
| shell/settings/window.rs | 420 | 窗口外壳：标题栏/侧栏/底栏/页面分发，规模合适 |
| shell/settings/pages/look.rs | 563 | 外观页单页渲染 |
| shell/settings/mod.rs | 264 | 状态与逻辑 |
| shell/settings/pages/invoke/ | 275+204+80 | 呼出页按「页 / 键帽 / 绳」拆开 |

## 7. 影响范围说明

- Cargo.toml、包名、二进制名、数据目录、settings.json / data.json 结构：均未改动。
- 公开函数签名、参数名、行为：未改动（重构只移动定义位置）。
- 唯一变化是 crate 内部模块路径（见第 5 节），对最终二进制与用户行为无影响；cargo test 10 项通过，实机启动与卡片渲染冒烟通过。

## 8. 新增文件放置规则

1. 先判断领域目录；新建目录必须同时建 mod.rs 并在父 mod.rs 声明。
2. 文件名用「职责」而不是「层」：overlays.rs、cards.rs 合格；utils.rs 不合格。
3. 跨模块引用一律写 crate::领域::模块::项，禁止在别的目录里用裸模块名（main.rs 的 use 别名除外）。
4. 测试跟随被测模块（单元测试放同文件 #[cfg(test)]）；跨模块集成测试再新建 tests/（目前没有）。
5. 渲染细节只能放 line，Win32 调用只能放 platform；出现跨层调用先改结构。

## 9. 开发检查清单（每次改动照做）

- [ ] 构建前 taskkill /F /IM clipline-gpui.exe，再用 scripts/build.bat build（cmd 执行，先 vcvars64）。
- [ ] 改完跑 scripts/build.bat test，确认 test result: ok。
- [ ] UI 改动必须用沙箱数据目录验证：设环境变量 `CLIPLINE_DATA_DIR` 指向临时目录再启动（数据层重构后不再跟 APPDATA 走）；禁止对真实 exe 目录 / 真实 %APPDATA% 跑；验收看沙箱里的 `clipline.sqlite3` 与 `settings.json` 是否符合预期。
- [ ] 新增文件在正确目录、mod 已声明、无裸模块名引用。
- [ ] 单文件超过 800 行要写理由；超过 1000 行先评估拆分（第 3 节）。
- [ ] **性能与内存是硬指标**：新增功能先评估常驻内存与每帧开销；避免在 render/动画循环里做无谓的分配、克隆和大对象遍历；能用事件驱动就不要加轮询。
- [ ] **参照设计稿要尽量像素级复刻**：尺寸/间距/颜色/圆角/字号按设计稿量着写；无法复刻（GPUI 缺能力、字体/图标资源缺失、功能未实现）要在文档或回复里说明原因，并给出近似方案；截图验收时必须和设计稿对照（同尺寸、同状态），不要只看“能跑”。
- [ ] **交互必须有反馈**：hover / 按下 / 开关 / 弹窗都要有动效或状态变化，禁止“死跳转”；新增界面必须同时设计 hover、focus、打开/关闭动效（GPUI 里可用 .hover()/.cursor_pointer()/动画状态帧）。
- [ ] **任何卡片/浮层/胶囊都要考虑自适应**：长文字（来源名、标题、路径、URL）要截断或省略，不能压住右侧图标/按钮；宽度按可用空间算，不写死；设计稿阶段同样要按最长的真实内容自检一遍。
- [ ] 函数带中文注释；不改无关代码、不做无关格式化、不引入无关依赖。
- [ ] 同步更新本文（若目录规则变了）、`docs/IMPLEMENTATION.md` 索引与对应日期文件里的实现记录、`docs/BACKLOG.md` 的待办。
- [ ] **文档位置**：方案、数值表、交接与验收一律写进 `docs/`；`design/` 只放 `.html` / `.css` 设计稿本体，**不放 md**。

## 10. 待确认 / 假设

- 假设：本次不引入新依赖、不改 Cargo.toml；模块路径重排已在本文记录，如有外部脚本引用旧路径需同步（当前仓库内无外部引用）。
- 待确认：是否需要把 line 内部项（cards::card 等）提升为 pub(crate) 供未来跨模块复用；当前保持 pub(super) 最小暴露。
- 已清：main.rs 里的 --spike / --ime / --ime-normal / --bench 测试视图（SpikeView / ImeView / BenchView 约 300 行）随 M0 spike 收工一并删除，入口只留正式流程与 --settings。spike 结论见 docs/SPIKE.md。
- 暂缓：clipboard 与 line/render 的进一步拆分（理由见第 6 节），等对应功能扩张时再做。

## 11. 版本控制与仓库纪律（硬性要求，不加商量）

### 11.1 一改动一提交

1. 一个可独立描述的改动 = 一个提交；不要在同一个提交里拌两件事（例如「修折行 + 顺手改颜色」也不行）。
2. 每个提交必须自己站得住：单独 checkout 到它时能编译、能过 `scripts\build.bat test`。
3. **用户亲自验证通过才能提交。** 「能编译 + 过 test」只是底线，不是提交许可；必须用户自己跑起来看过、说「没问题」，才能 `commit`。
   - UI / 视觉 / 手感类改动按这条严格执行：这类效果常要来回调几版才到位，而每次改动往往只有几行，硬按「一改动一提交」会碎成一堆半成品提交。因此允许**一次 UI 调整横跨多轮编辑与多轮用户试看**，等用户确认「就这样」之后合成一个提交 —— 既不逐版催提交，也不把用户还没看过的 UI 改动提交上去。
   - 纯内部逻辑（数据层、迁移、平台层）同样需要用户点头，但不要求用户逐项实机操作：build/test 通过 + 关键路径走通即可请用户确认。
4. 提交前先跑 `scripts\build.bat check` / `test`，结果写进汇报（不只写「应该有改善」）。
5. 提交信息中文写：第一行一句话概要（≤ 50 字，可带 `docs:` / `fix:` 前缀），空行后逐条写动了什么，不加「改了什么」小标题；不写为什么改、影响文件、没验，也不写别的段落；不堆 emoji。
6. UI/视觉类改动附用户验证结论（谁在什么时候确认的）+ 截图路径或说明无法截图的原因。
7. 不攒大爆炸改动。改了十几个文件的提交必须在信息里逐条写清各处动了什么（按目录分组写也行）。
8. 不擅自 `commit` / `push` / 切分支 / 改历史 —— 用户明确要求时才做；用户要求过之后，后续同类改动就可以直接提交，不用每次再问（但第 3 条的用户验证仍然前置，不能跳过）。
9. 不把无关格式化、重命名、依赖升级混进功能提交。

### 11.2 design/clipline-rope 只放稿子本体

1. 该目录只允许 `.html` / `.css` / `.md`（以及稿子确实引用的小图标，需逐个说明用途）。
2. **禁止提交测试截图 / 评审截图 / 参考截图 / 壁纸图片。** 截图放各 agent 自己的目录或 `%TEMP%`，在聊天里以附件形式传，不落仓库。
3. 截图类路径已在 `.gitignore` 里封禁（`_shot_*.png`、`shot-*.png`、`shots/`、`refs/`），残留的文件会被静默忽略；发现有人加图先删再问。
4. 稿子需要「背景/壁纸」效果时用纯 CSS 画（参考 `settings.html` 的 `.backdrop`），不靠图片。
5. 评审要对照实机时，截图只作聊天附件；稿子里必要的对照说明用文字 + 数值写清楚。
