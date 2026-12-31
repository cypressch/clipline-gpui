# 代码结构与模块职责

> 本文以 S15 提交 `4dd3f1c` 的工作区结构为基准。阶段记录与验收边界见[模块拆分实施记录](MODULE_SPLIT.md)。

## 1. 目录总览

根 `Cargo.toml` 声明 `members = ["app", "crates/*"]`。工作区包含 10 个库和 1 个二进制包。`app/src` 共 11 个 Rust 文件、1769 行。源码统计以 `git ls-files 'app/src/*.rs' | xargs wc -l` 为准。

| 包 | 主要路径 | 职责 |
|---|---|---|
| `clipline-gpui` | `app/src/main.rs`、`app/src/tray_menu.rs`、`app/src/update_window.rs`、`app/src/motion.rs`、`app/src/shell/mod.rs`、`app/src/shell/update.rs`、`app/src/shell/settings_hooks.rs`、`app/src/storage/` | `main.rs` 按启动顺序组装 DPI、单实例、设置、回调、托盘、热键与主窗生命周期：启动不创建绳窗，呼出时创建，收起动画结束后销毁并整理工作集。`shell` 保留更新状态和设置回调，更新纸窗订阅同一下载状态。`storage` 保留存储回调、DPAPI 与跨同步通道的维护协调。`motion.rs` 保留动效入口的接线。 |
| `clip-core` | `crates/clip-core/src/model.rs`、`crates/clip-core/src/time.rs`、`crates/clip-core/src/cadence.rs`、`crates/clip-core/src/scale.rs`、`crates/clip-core/src/version.rs`、`crates/clip-core/src/vertical.rs` | 基础模型、指纹、日期、帧率、缩放数值、纵向布局几何和版本常量。 |
| `clip-store` | `crates/clip-store/src/db/`、`crates/clip-store/src/history.rs`、`crates/clip-store/src/paths.rs`、`crates/clip-store/src/settings.rs`、`crates/clip-store/src/compress.rs`、`crates/clip-store/src/repack.rs`、`crates/clip-store/src/maintenance.rs`、`crates/clip-store/src/privacy.rs` | SQLite 连接、建表与升级、通用表读写、历史快照、全文缓存、数据目录与设置、压缩与维护。隐私规则在本地派生标记，采集前过滤与显示遮盖共用策略。 |
| `sync` | `crates/sync/src/db/sync.rs`、`crates/sync/src/db/sync/incoming/`、`crates/sync/src/sync_dav/`、`crates/sync/src/sync_worker.rs`、`crates/sync/src/sync_worker/dav_panel.rs`、`crates/sync/src/sync_lan.rs`、`crates/sync/src/sync_lan_service/`、`crates/sync/src/sync_crypto.rs`、`crates/sync/src/sync_activity.rs` | 同步表读写、入站裁决、加密、WebDAV、LAN、后台轮次与状态快照。 |
| `clip-win` | `crates/clip-win/src/clipboard/`、`crates/clip-win/src/win_frame.rs`、`crates/clip-win/src/rope.rs`、`crates/clip-win/src/memory.rs`、`crates/clip-win/src/hotkey.rs`、`crates/clip-win/src/global_click.rs`、`crates/clip-win/src/esc_hook.rs`、`crates/clip-win/src/tray.rs`、`crates/clip-win/src/update.rs`、`crates/clip-win/src/open_apps.rs` | 剪贴板采集与写回、窗口与 DPI、绳窗生命周期事件与工作集整理、系统钩子、热键、托盘、更新安装和可见应用枚举。 |
| `migrate` | `crates/migrate/src/plan.rs`、`crates/migrate/src/map.rs`、`crates/migrate/src/import.rs`、`crates/migrate/src/fs.rs`、`crates/migrate/src/legacy_json.rs` | 旧库检测、映射、导入与资源读取。Tauri 源数据只读。 |
| `ui-kit` | `crates/ui-kit/src/app_state.rs`、`crates/ui-kit/src/theme.rs`、`crates/ui-kit/src/widgets.rs`、`crates/ui-kit/src/motion.rs`、`crates/ui-kit/src/overlay.rs`、`crates/ui-kit/src/i18n.rs`、`crates/ui-kit/src/i18n/zh-CN.json`、`crates/ui-kit/src/i18n/en-US.json`、`crates/ui-kit/build.rs` | 设置与主题共享状态、基础控件、动效调度、跨窗类型和双语词表。构建脚本校验语言表键集合。 |
| `ui-card` | `crates/ui-card/src/cards.rs`、`crates/ui-card/src/clip.rs`、`crates/ui-card/src/fileicon.rs`、`crates/ui-card/src/dye.rs`、`crates/ui-card/src/note.rs`、`crates/ui-card/src/peekimg.rs`、`crates/ui-card/src/search.rs` | 卡片、木夹、图标、染色、备注绘制、图片解码与纹理缓存、搜索高亮。 |
| `ui-rope` | `crates/ui-rope/src/mod.rs`、`crates/ui-rope/src/actions.rs`、`crates/ui-rope/src/render/`、`crates/ui-rope/src/menu/`、`crates/ui-rope/src/category/`、`crates/ui-rope/src/overlays/`、`crates/ui-rope/src/multi.rs`、`crates/ui-rope/src/multi/dav_panels.rs`、`crates/ui-rope/src/scroll_motion.rs`、`crates/ui-rope/src/render/text_card.rs`、`crates/ui-rope/src/render/vertical.rs` | `LineView` 的状态、筛选分页、舞台与底栏、置顶、多选、卡片菜单、分类、横向卡面与纵向单列绘制及窗内浮层。 |
| `ui-overlay` | `crates/ui-overlay/src/preview/mod.rs`、`crates/ui-overlay/src/preview/view.rs`、`crates/ui-overlay/src/notify/`、`crates/ui-overlay/src/migrate_view.rs`、`crates/ui-overlay/src/conflict.rs` | 独立预览、冲突裁决窗、通知纸票与音效、旧版迁移窗。 |
| `ui-settings` | `crates/ui-settings/src/mod.rs`、`crates/ui-settings/src/window.rs`、`crates/ui-settings/src/resize.rs`、`crates/ui-settings/src/fonts.rs`、`crates/ui-settings/src/hooks.rs`、`crates/ui-settings/src/pages/`（含 `privacy.rs`） | 设置窗状态、布局、拖边、字体选择、隐私与过滤等各设置页及应用层回调。 |

### 晾衣绳的两种布局

`clip-core::vertical` 定义纵向几何。`clip-win::win_frame` 按本机布局偏好定位和滑动原生窗，布局与缩放变更在当前渲染归还窗口后调整原生尺寸，`global_click` 把无焦点绳窗的自由滚动增量交给界面，横向平滑模式和纵向共用 `ui-rope::scroll_motion` 的刻度变速、贝塞尔过渡和回到起点逻辑。`ui-rope::render::vertical` 使用现有筛选和卡片动作，按视口渲染单列纸卡，复用搜索、分类、菜单和绳尾收纳袋的状态。`ui-rope::multi::dav_panels` 与 `sync::sync_worker::dav_panel` 为横竖版提供共用的上传和拉取明细纸签。设计规格见[纵向布局](design/vertical-layout.md)。

### 数据同步的四层

| 层 | 文件 | 职责 |
|---|---|---|
| 数据 | `crates/clip-store/src/db/sync.sql`、`crates/sync/src/db/sync.rs`、`crates/sync/src/db/sync/incoming/` | 建表与触发器由 `clip-store` 管理。同步表读写、入站事务和冲突裁决归 `sync`。 |
| 密码与对象 | `crates/sync/src/sync_crypto.rs`、`crates/sync/src/sync_secret.rs`、`crates/sync/src/sync_object.rs`、`crates/sync/src/sync_cache.rs`、`crates/sync/src/sync_batch.rs` | 口令派生、分块加解密、密文对象库、缓存回收和变更批次。应用通过 `app/src/storage/sync_dpapi.rs` 注入 DPAPI。 |
| 传输 | `crates/sync/src/sync_dav.rs`、`crates/sync/src/sync_worker.rs`、`crates/sync/src/sync_lan.rs`、`crates/sync/src/sync_lan_service.rs`、`crates/sync/src/sync_files.rs` | WebDAV 单通道轮次、手动队列与可配置周期。本机日志合并到下一轮 WebDAV 自动同步，默认间隔 30 分钟，自动周期下限 5 分钟。LAN 负责发现、握手、心跳、整轮收发与正文副本。 |
| 状态与界面 | `crates/sync/src/sync_activity.rs`、`crates/ui-settings/src/pages/sync.rs`、`crates/ui-rope/src/menu/`、`crates/ui-rope/src/multi.rs` | 同步活动提供只读快照，设置页、二级菜单与晾衣绳纸签消费快照。 |

同步协议与裁决口径见[数据同步设计](design/sync.md)。

## 2. 分层与依赖方向

从底到顶的层次为 `clip-core`、`clip-store`、`sync` / `clip-win` / `migrate`、`ui-kit`、`ui-card`、`ui-rope` / `ui-overlay` / `ui-settings`、`app`。层次顺序不等于逐层依赖，例如 `ui-kit` 不依赖三项服务库。下表列出 `cargo metadata --no-deps --offline --format-version 1` 返回的全部仓内直接依赖，方向为左栏依赖右栏。

| 包 | 仓内直接依赖 |
|---|---|
| `clip-core` | 无 |
| `clip-store` | `clip-core` |
| `sync` | `clip-core`、`clip-store` |
| `clip-win` | `clip-core`、`clip-store` |
| `migrate` | `clip-core`、`clip-store` |
| `ui-kit` | `clip-core`、`clip-store` |
| `ui-card` | `clip-core`、`clip-store`、`ui-kit` |
| `ui-rope` | `clip-core`、`clip-store`、`clip-win`、`sync`、`ui-kit`、`ui-card`、`ui-overlay` |
| `ui-overlay` | `clip-core`、`clip-store`、`clip-win`、`migrate`、`sync`、`ui-kit`、`ui-card` |
| `ui-settings` | `clip-core`、`clip-store`、`clip-win`、`migrate`、`sync`、`ui-kit`、`ui-card` |
| `clipline-gpui` | `clip-core`、`clip-store`、`clip-win`、`migrate`、`sync`、`ui-kit`、`ui-card`、`ui-rope`、`ui-overlay`、`ui-settings` |

`clip-store` 不依赖 `ui-kit`。`ui-card` 与 `ui-overlay` 均不依赖 `ui-rope`。`ui-settings` 不依赖 `ui-overlay`。库不反向依赖二进制包。跨层接线由 `app` 注册回调，通知事件由 `ui-overlay` 的有界队列交给 UI 线程。纸票置顶但不激活、不进任务栏，音频解码与播放不占 UI 线程。

## 3. 文件组织标准

Rust 单文件上限为 1000 行。800 至 1000 行的文件在提交说明或文档中记录保留原因。入口保留状态、公开项与模块声明，子文件按职责命名。单元测试随被测模块迁移，注释用中文说明意图。

## 4. 按功能拆分原则

- 卡片外观和缓存归 `ui-card`，舞台内的点击、拖拽、筛选与选中状态归 `ui-rope`。绘制消费快照，搜索全文按需读取，渲染期间不查询数据库。
- 图片落盘前由 `clip_store::compress` 按档位重编码，`sha256` 按落盘字节计算。超过 16,777,216 像素保留原字节。显示端由 `ui_card::peekimg` 按显示尺寸解码并管理缓存预算；绳窗卡片缩略图与独立预览窗各用一份 12 MB 缓存，淘汰和清空时通过 `Window::drop_image` 释放纹理。
- 图片失效检查只读文件头魔数。换图后通过 `asset_epoch` 与 `refresh_asset_paths` 刷新内存路径，回收前通过 `blob_in_use` 检查引用，启动后由 `sweep_orphans` 清理孤儿。
- 数据管理阈值由 `clip_store::maintenance::MEMORY_BUDGET` 提供，当前目标为 50MB。`retention_days` 和 `max_items` 的 `0` 表示不限制。数据清理先计数再执行，清空与重置采用两级确认，重置不留 `.bak`。
- 数据目录按 `CLIPLINE_DATA_DIR`、`%LOCALAPPDATA%\ClipLine\data-dir.txt` 指针、EXE 同级、`LOCALAPPDATA` 顺序解析。迁移只复制，重启后生效。
- 预览滚轮、平移、缩放键走 `clip_win::global_click` 与 `clip_win::esc_hook`。设置窗独立占用任务栏入口，最大化采用当前屏幕 `rcWork`，取消还原设置快照，已经确认的数据操作不撤销。
- 托盘右键从原生线程投递屏幕坐标，由 `app/src/tray_menu.rs` 绘制主题菜单。监听偏好由设置持久化，采集入口暂停读取并在恢复时跳过当前剪贴板序号。绳窗每次显示时重排置顶窗口，设置窗按登记句柄排在预览与绳窗之上。[托盘菜单设计](design/tray-menu.md)
- 呼出与快捷粘贴经 `RegisterHotKey` 注册。多选、搜索、设置和置顶四项由 `esc_hook` 在绳窗显示时匹配，通过绳窗事件通道交给应用界面线程。同一按压只触发一次，绳窗收起后按键继续传给前台。
- `ui-rope` 维护置顶封套、多选和快捷槽位，封套不占快捷槽。`clip-win` 逐槽注册快捷键并执行剪贴板写回，目标窗口不合格时只复制。复制计数和时间不改同步修订号。
- 卡片缩放数值归 `clip_core::scale`，GPUI 单位换算归 `ui_card::scale`。纯帧率换算归 `clip_core::cadence`，窗口刷新率查询归 `clip_win::motion`，动效调度归 `ui_kit::motion`。输入事件和首帧不受动效限帧。
- 根 `Cargo.toml` 的 `workspace.package.version` 是版本真源。`app/src/shell/update.rs` 管检查频率与界面状态，`crates/clip-win/src/update.rs` 管发行资产检查、下载验证和替换。

## 5. 模块路径变化

左栏为 v0.2.0 时代的历史路径，右栏为拆分后的代码位置或调用路径。库内部子模块不因此成为公开接口。

| 旧路径 | 新位置 |
|---|---|
| `app/src/line/**` | `ui_rope::LineView` 及 `crates/ui-rope/src/` 内的舞台、菜单、分类和窗内浮层。卡片绘制、文件图标、图像缓存、搜索着色与备注样式归 `ui_card`。 |
| `app/src/shell/settings/**` | `ui_settings`。公共控件归 `ui_kit::widgets`，更新与设置回调留在 `app/src/shell/`。 |
| `app/src/shell/{app_state,theme,i18n}.rs` | `ui_kit::{app_state,theme,i18n}`。 |
| `app/src/preview/**`、`app/src/notify/**`、`app/src/migrate/view.rs` | `ui_overlay::{preview,notify,migrate_view}`。共用窗口类型归 `ui_kit::overlay`。 |
| `app/src/migrate/**` 的导入管线 | `migrate` 与 `migrate::legacy_json`。 |
| `app/src/platform/**` 和 `app/src/shell/autostart.rs` | `clip_win`。 |
| `app/src/clipboard/**` | Win32 交互归 `crates/clip-win/src/clipboard/`，入口由 `clip_win` 重导出，历史与全文归 `clip_store::history`。 |
| `app/src/storage/{model,timefmt}.rs` | 模型和纯日期逻辑归 `clip_core`，本地时间适配归 `clip_win::timefmt`。 |
| `app/src/storage/db/**` | 通用表与建表归 `clip_store::db`，同步表读写归 `sync::db`。 |
| `app/src/storage/sync_*.rs` | 同步领域代码归 `sync`，DPAPI 和应用维护协调在 `app/src/storage/`。 |

## 6. 拆分取舍

- `menu`、`category`、`overlays`、`catpick` 与 `multi` 共用 `LineView` 状态。菜单、分类和浮层在 `ui-rope` 内按职责拆开，不另建库。只有独立成窗的预览、纸票和迁移窗归 `ui-overlay`。
- `crates/ui-rope/src/render.rs` 保留 `Render` 入口和共用渲染数据，舞台、卡片层与底栏分别拆入 `crates/ui-rope/src/render/stage.rs`、`crates/ui-rope/src/render/cards.rs`、`crates/ui-rope/src/render/dock.rs`。卡片层保留 `LineView` 的绘制上下文。
- WebDAV 的 `Method` 随请求实现放在 `crates/sync/src/sync_dav/client.rs`，原 `sync_dav` 模块重导出该类型。附件收发共用 `crates/sync/src/sync_dav/objects.rs`。旧日志包格式与合并整理分别位于 `crates/sync/src/sync_dav/bundle.rs` 与 `merge.rs`，拉取遇到散块 404 的回退查找位于 `pull.rs`。代码标记流的独立包格式和拉取位于 `code_bundle.rs` 与 `code_pull.rs`，由 `code_marks.rs` 接入。两条流共用 `merge.rs` 的维护请求预算，各自保留能力标记和本地整理状态。
- v2 批次、字段依赖、裁决和入站事务位于 `crates/sync/src/sync_v2`。独立日志、冲突引用与水位由 `crates/clip-store/src/db/sync_v2/log.rs` 管理。CLT2 正文位于 `sync_lan_service/transfer/v2.rs`。
- WebDAV 字段级会话位于 `sync_dav/field`。首发快照持久化在 SQLite，`base.rs` 发布紧凑分块及完整性标记，`stream.rs` 管理各设备单水位和批次，`bundle.rs` 整理已认证散块。附件收发沿用 `objects.rs`，请求冷却沿用 `client/pacing.rs`。
- 加入时，`sync_v2/field_join.rs` 先比对本机记录，再将初始回放、冲突分支和启用状态一并提交。旧云端兼容与迁移模块已移除；正常同步入口只使用统一的 `field/` 布局。
WebDAV 与局域网常规正文使用字段同步。同步范围直接可用。首次 WebDAV 同步按根核对旧水位，已绑定的根沿用原进度。无法核对时暂停，可在数据同步页继续。图片和缩略图延后传输。
- v2 本地业务事件由 `crates/clip-store/src/db/sync_v2/triggers.rs` 和 `emit.sql` 写入独立日志，激活前不产生 v2 业务事件。入站回放使用同一个写连接的抑制标记，避免业务写入触发二次发布。
- 卡片来源图标由 `crates/clip-store/src/db/source_icon.rs` 和 `source_icon.sql` 管理。覆盖层引用单独计入资产，同名应用仍保留共享默认。v2 正文轮次通过 `crates/sync/src/db/sync/incoming/v2.rs` 落地业务字段。
- v2 白名单设置以 `sync_setting_applied_v2` 指向最近实际应用的片段。被过滤的逻辑头仍保留血缘，设置覆盖读取和重新启用边界由 `crates/sync/src/db/sync/scope.rs` 管理。
- LAN 自动同步的本地范围策略与簿记见 `clip-store/src/db/device_scope.rs`，记录分类、依赖判断与批次证据由 `sync/src/db/sync/device_scope.rs` 接入 LAN 传输。跳过账本与接收水位在同一次事务内提交。
- `render/rope_pocket.rs` 按需读取本机删卡和失效引用。主卡 `deleted_at` 和版本标记同事务入库，附件引用保留到确认彻底删除。云端纸签只读本机最新十条 WebDAV 日志，悬停期间刷新。
- 底层库不引 `ui-kit`。展示侧按可用类型取词，无类型的错误保留原详情，不通过匹配错误字符串推断错误类型。系统语言由 `clip-win` 读取，启动时由 `app` 注入 `ui-kit`。

## 7. 影响范围说明

拆分调整了包边界、路径和接线，不改变二进制名称、数据目录格式、数据库结构、同步协议或加密格式。UI 文案集中到两份内嵌词表，既有可见内容和未知键回退保持原样。沙箱构建与测试结果不等同于桌面或真实同步验收，限制见[实施记录 16.72](implementation/2026-12-11.md)。

## 8. 新增文件放置规则

新增文件归入实际拥有状态或实现的库。库间调用走公开入口，库内可见性保留在最窄范围。新增 Win32 调用归系统集成层，独立窗口提供的原生窗口适配留在对应窗口模块。新增视图按窗口与交互状态归属，不按文件体量跨库迁移。

## 9. 开发检查清单

- 构建检查与测试通过 `scripts\build.bat check` 和 `scripts\build.bat test` 执行。桌面验收使用独立 `CLIPLINE_DATA_DIR`。
- 新增代码遵守库依赖方向、文件行数上限和中文注释约定。结构变化同步更新本文与实施记录，未验事项记录在 [BACKLOG.md](BACKLOG.md) 或对应阶段文档。
- 滚动目标为至少 55 fps，常驻内存目标低于 50 MB，空闲 CPU 低于 1%，冷启动低于 800 ms，首帧低于 100 ms，静态状态不重绘。托盘启动阶段按需弹通知，首次呼出时创建绳窗。收起后按配置延迟销毁绳窗、清全文缓存并整理工作集，默认 5 分钟。启动和代码预览的专用工作集、私用提交、分阶段测量与优化目标见 [晾衣绳内存优化](design/memory-optimization.md)。
- 界面验收对照同尺寸、同状态的设计稿，覆盖悬停、按下、焦点、开关和弹窗反馈。长文字按可用宽度截断，不挤压图标和按钮。

## 10. 适用范围与限制

本文描述正式运行路径与工作区结构。早期测试视图及其结论见 [SPIKE.md](SPIKE.md)。模块拆分未验路径见 [MODULE_SPLIT.md](MODULE_SPLIT.md) 第 11 节。

## 11. 版本控制与仓库纪律

一个可独立描述和验证的改动对应一个提交。提交前须通过构建检查与测试并获得明确许可。UI 改动须提供实机验收和截图路径，例外须另行确认并记录未验项。推送、切分支和改历史需要单独授权。提交信息首行用中文概述，空行后逐条列实际改动。不混入无关格式化、重命名或依赖升级。

`design/clipline-rope/` 只存 `.html` 与 `.css` 设计稿本体。说明、数值表与验收记录归 `docs/`。截图不纳入仓库，稿件背景由 CSS 绘制。
