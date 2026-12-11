# 模块拆分实施记录（M1–M5）

> S0–S15 的代码拆分与文案收口已经完成。S16 只同步文档。出包与实机验收不属于 S16。
>
> 本文件记录拆分过程与当时的实测值，不作为约束来源。强制约定与逐条检查命令见 [RULES.md](RULES.md)。

## 0. 结论

S0–S15 共 **31 条提交**，统计区间为 `8a5f59a..4dd3f1c`。工作区为 **10 个库 + 1 个二进制包**。`app/src` 共 **9 个 Rust 文件、953 行**，只保留启动装配、更新状态、设置回调与数据维护接线。全仓受 Git 跟踪的 Rust 文件中，超 1000 行的文件为 **0**，最长为 `crates/ui-rope/src/render/cards.rs` 的 **996 行**。双语词表各 **754 键、756 行**，扁平键为 **0**。

## 1. 拆分基线

`8a5f59a` 对应 v0.2.0。拆分前根工作区只有 `app` 包，`app/src` 共 53,318 行、100 个 Rust 文件，其中 16 个超过 1000 行。基线测试为 297 项通过、0 失败。

## 2. 工作区目录

根 `Cargo.toml` 的成员为 `["app", "crates/*"]`。两个入口层级分别是 `app/` 的二进制包和 `crates/` 的十个库。当前完整目录与职责见[架构第 1 节](ARCHITECTURE.md#1-目录总览)。

## 3. 依赖方向

仓内直接依赖以 [架构第 2 节](ARCHITECTURE.md#2-分层与依赖方向)为准。`clip-store` 不依赖 `ui-kit`。`ui-card`、`ui-overlay` 不依赖 `ui-rope`，`ui-settings` 不依赖 `ui-overlay`。`clip-win` 可依赖 `clip-store`，不依赖 `sync` 或 UI 库。`migrate` 不依赖 `clip-win`。`ui-kit` 不直接依赖 Win32；GPUI 依赖树可间接引入 `windows`。

## 4. 文件去向

新旧路径见[架构第 5 节](ARCHITECTURE.md#5-模块路径变化)。通用表读写、同步表建表与触发器归 `clip-store`。同步表读写及入站裁决归 `sync`。存储、通知、设置和窗口入口的回调由 `app` 装配。`AppState` 保留设置与主题，没有新增独立 `Handles` 层。

## 5. 双语词表

`crates/ui-kit/src/i18n.rs` 通过 `include_str!` 嵌入 `crates/ui-kit/src/i18n/zh-CN.json` 与 `crates/ui-kit/src/i18n/en-US.json`，首次使用时经 `OnceLock` 解析。`crates/ui-kit/build.rs` 校验两表键集合。`t(lang, key)` 返回 `&'static str`，未知键原样回退。系统语言由 `clip-win` 读取并由 `app` 注入。配置值 `auto`、`zh`、`en` 不变。

词表只收录实际显示的文案。展示侧按现有类型或枚举查词，无类型的错误详情保持原样。日志、断言、测试数据、SQL、协议字段与内部标识不进入词表。

## 6. 1000 行规则

Rust 文件上限为 1000 行，800 至 1000 行的文件记录保留原因。拆分优先按职责划分同库子模块，具有关联状态的绘制方法不为降低行数跨库拆散。超标筛选使用 `git ls-files '*.rs' | xargs -n1 wc -l | awk '$1 > 1000'`，逐文件计数，不把 `wc` 的合计行算作文件。

## 7. 分步实施

S0–S3 落地数据层，S4–S5 迁出系统集成与导入，S6–S7 迁出公共 UI 与晾衣绳，S8–S12 拆分卡片、窗口、设置与同步传输，S13–S15 收口文案。各步可包含多条独立验证的提交。以下行数与依赖均为对应阶段当时的记录。

进度：S0 已完成（提交 `10759eb`），`scripts\build.bat check` 零告警、`scripts\build.bat test` 297 过 0 失败、`cargo tree -d` 无重复 `gpui` 系列；`release.bat` 未实跑。实测偏差两条：空的 `crates/*` 通配符会让 Cargo 去找不存在的清单，S0 只列 `app`，首个库落地时再加通配符；`gpui` / `gpui-pre` 不在 app 的直接依赖里，未额外声明。

进度：S1 已完成（提交 `fa23642`），`clip-core` 落地（`model` / `version` / `time` / `scale` / `keep` / `sort`，最长文件 273 行），`check` 零告警、`test` 298 过 0 失败（新增日期跨午夜与跨年两组），`cargo tree -p clip-core` 只有 `serde`。实测偏差三条：排序键原本在 `clipboard/mod.rs` 而非 `db/item.rs`；保留期边界抽自 `db/item.rs::prune`；版本标签解析与更新器断言留在 `app`，`clip-core::version` 只留版本号与渠道常量。

进度：S2 已完成（提交 `93b3b86` 与 `2d35ab0`），`clip-store` 落地 27 个文件、最长 538 行；`check` 零告警、`test` 299 过 0 失败（`clip-core` 8 + `clip-store` 60 + `app` 231）；`cargo tree -p clip-store` 无 `gpui` / `windows`；`app/src` 里 `rusqlite` 只剩 6 个同步文件（70 处），S3 清零；超 1000 行文件 16 → **14**。钩子落在 `clip-store::hooks`（9 个可注册回调，未注册时静默返回），`Db` 开放 `connection()`，同步方法由 `app` 自己的 `ConflictDbExt` / `IncomingDbExt` / `SyncDbExt` 承接，S3 平移到 `sync`。实测偏差：`db/sync.rs` 与 `incoming.rs` 本轮未搬（它们是同步专用 SQL，与 `Batch` / `ImageObject` / `Peer` / `DavBadge` 绑在一起），所以“SQL 只在 `clip-store`”改成“通用表 SQL 在 `clip-store`，同步表读写跟着 `sync`”；S2 末 `app/src` 的 `rusqlite` 清零延期到 S3（当时基线 6 个文件 70 处，只减不增）。

进度：S3 已完成（提交 `b7bd540` 与 `46cc55b`），`sync` 落地 22 个文件，最长 764 行；`check` 零告警、`test` 300 过 0 失败（`clip-core` 8 + `clip-store` 60 + `app` 130 + `sync` 102）；`app/src` 的 `rusqlite` 清零，三个扩展 trait 平移进 `sync`，DPAPI 改由 `app` 注入（实现落 `app/src/storage/sync_dpapi.rs`，新增 1 项往返与损坏数据测试）；超 1000 行 14 → **12**。实测偏差：`sync_dav.rs`(2352) 与 `sync_lan_service.rs`(1831) 随库搬入仍超线，拆分留后续步；WebDAV 系统证书经 `schannel` 用到 `windows-sys`，属间接依赖，验收改为只看 `windows` 本体。

进度：S4 已完成（提交 `d2a6af9` 与 `140df12`），`clip-win` 落地 27 个文件，最长 807 行；`check` 零告警、`test` 300 过 0 失败（`clip-core` 8 + `clip-store` 60 + `clip-win` 26 + `app` 104 + `sync` 102）；`app/src` 的 `platform::` 与 `clipboard::` 均为零命中，`cargo tree -p clip-win -e normal` 无 `gpui` 与 `sync`；超 1000 行 12 → **11**。实测偏差：`app_icon` / `drag_out` / `win_frame` 收的是 `gpui_kit::Window`，改成泛型 `HasWindowHandle` 取 `HWND`，app 调用点仍直接传 `&Window`；`store()` / `asset_epoch()` / `load_items` / `reload_from_disk` 与 `clipboard/text.rs`、`organize.rs` 落 `clip-store::history`（110 + 80 + 103 行）；`notify/ticket.rs` 留 `app`；`app` 保留 `windows` 直接依赖。

进度：S5 已完成（提交 `94dc6c4` 与 `b4769c5`），`migrate` 落地 `lib` / `plan` / `map` / `import` / `fs` / `legacy_json`，最长 484 行；`check` 零告警、`test` 300 过 0 失败（`clip-core` 8 + `clip-store` 60 + `clip-win` 26 + `app` 93 + `migrate` 11 + `sync` 102）；超 1000 行 11 → **10**；`migrate` 依赖树无 `gpui` / `sync` / `clip-win`。实测偏差：`migrate/mod.rs:274` 的时间戳改成由 `app/src/migrate_view.rs` 回调传入，`migrate` 不引 `clip-win`；`migrate/view.rs` 改名 `app/src/migrate_view.rs`，S10 再进 `ui-overlay`。

进度：S6 已完成（提交 `8b16696` 与 `04e0d66`），`ui-kit` 落地 `theme`(201) / `i18n`(113) / `app_state`(76) / `motion`(104) / `widgets`(555) + `build.rs`(20)；`check` 零告警、`test` 301 过 0 失败（新增 1 项键集合回归）；超 1000 行保持 **10**。实测偏差：`gpui-kit` 自身已带 `windows 0.62.2`（经 `gpui-base` / `gpui-component` / `gpui-pre` / `accesskit_windows`），「`ui-kit` 依赖树无 `windows`」不成立，验收改成只看直接依赖与源码引用；旧文案表实数是 **358** 键而非 357，两份 JSON 同集合；`ui-kit::motion` 只放调度，纯帧率换算下沉 `clip-core::cadence`，取 HWND 与刷新率留 `app`；系统语言判定落 `clip_win::locale`，由 app 启动注入一次。

进度：S7 已完成（提交 `6c1645a` 与 `9b73cf8`），`ui-rope` 落地 22 个文件（`line/**` 20 个 + `hooks` + `actions`），最长 `render.rs` 2898；`check` 零告警、`test` 301 过 0 失败（`ui-rope` 80）；`app/src/line` 已搬空；超 1000 行 10 → **9**。实测偏差：`mod.rs` 拆成 `mod.rs`(762) + `actions.rs`(666)；`render.rs` 原样随库搬入，是一整个 `impl Render for LineView` 的方法体，拆它要先抽方法，顺延到 S8；`ui-rope` 直接依赖 8 个（`clip-core` / `clip-store` / `clip-win` / `gpui-kit` / `image` / `svgtypes` / `sync` / `ui-kit`），设置、预览、通知与窗口刷新率改由 app 注册回调；`category.rs`(1488)、`menu.rs`(1441)、`overlays.rs`(1276) 随库搬入仍超线，留 S9。

进度：S8 已完成（提交 `219987e` 与 `ae2e48e`），`ui-card` 落地 9 个模块（`cards` 659 / `clip` 719 / `fileicon` 532 / `note` 370 / `peekimg` 337 / `search` 79 / `dye` 35 / `scale` 11 / `lib` 72）；`ui-rope` 的 `render.rs` 降到 368，拆为 `render/{stage 926, cards 999, dock 805}`；`check` 零告警、`test` 301 过 0 失败（`ui-card` 24、`ui-rope` 56）；超 1000 行 9 → **8**。实测偏差：`dye.rs` 与 `note.rs` 里直接操作 `LineView` 的交互留在 `ui-rope`（`dye_picker` 117、`note_editor` 243），只有无状态绘制进 `ui-card`；`category.rs` 只移走两个共用样式类型。

进度：S9 调整了库边界。菜单、浮层、分类和多选共用 `LineView` 状态，留在 `ui-rope` 内拆分。`ui-overlay` 只收独立成窗的预览卡、通知纸票与迁移窗（S10），设置窗归 S11。

进度：S9 已完成（提交 `ee64b97`），`ui-rope` 的 `menu` / `overlays` / `category` 各拆为入口 + 子目录：`menu.rs`(10) + `menu/model.rs`(452) + `menu/view.rs`(994)；`overlays.rs`(31) + `overlays/{editor 505, preview 972, category_panel 452}`；`category.rs`(17) + `category/{colors 96, manager 465, marks 375, pills 77}`。`check` 零告警、`test` 301 过 0 失败，23 项迁移测试体逐项一致；超 1000 行 8 → **5**。偏差：浮层第四份保留为绘制顺序入口（`overlays.rs` 31 行）；分类面板绘制归 `overlays/category_panel.rs`，管理状态与动作归 `category/manager.rs`；`multi.rs` 实测 619 行，保持原样。

进度：S10 已完成（提交 `aa9ac37` 与 `1b68cc3`），`ui-overlay` 落地 8 个文件：`lib` 5、`migrate_view` 486、`notify/{mod 362, sound 268, ticket 719}`、`preview/{mod 589, view 493}`；直接依赖 12 个（`clip-core` / `clip-store` / `clip-win` / `migrate` / `ui-card` / `ui-kit` / `async-channel` / `gpui-kit` / `image` / `rodio` / `url` / `windows`），正常树中 `ui-rope` / `ui-settings` / app 均零命中；`check` 零告警、`test` 301 过 0 失败（app 降到 3）；超 1000 行 5 → **4**。偏差：`PreviewTarget` 为结构体、`NotifyClass` 为枚举，二者落在 `ui-kit::overlay`（52 行）；迁移窗由 app 传入原设置安装函数；刷新率查询改为共用 `clip_win::motion::window_hz`。

进度：S11 已完成（提交 `c0c9685` 与 `368efb6`），`ui-settings/src` 落地 6 个顶级 Rust 文件与 16 个页面目录下的 Rust 文件（`mod` 486 / `hooks` 128 / `fonts` 65 / `resize` 341 / `window` 470 / `about` 732 / `look` 595 / `notify` 479 / `invoke` 557+203+64 / `data` 938 + `data/overview` 479 / `sync` 124 + `sync/{actions 538, lan_view 382, review 314, view 703}`）；直接依赖 9 个（`clip-core` / `clip-store` / `clip-win` / `migrate` / `sync` / `ui-card` / `ui-kit` / `gpui-kit` / `zeroize`），正常树中 `ui-rope` / `ui-overlay` / app 零命中；`check` 零告警、`test` 301 过 0 失败（app 降到 1）；超 1000 行 4 → **2**，`app/src` 仅剩 931 行。偏差：`SyncTab` 落在 `ui-kit::overlay`；`UpdateBadge` 留在 `ui-rope`；音效选项 `Cue` 与默认键移入 `ui-kit::notification_sound`，播放留 `ui-overlay`。

进度：S12 已完成（提交 `aec39a5`），`sync_dav.rs`(2352) 拆为入口 67 + `client` 751 + `round` 93 + `pull` 248 + `push` 573 + `objects` 674；`sync_lan_service.rs`(1831) 拆为入口 46 + `peers` 152 + `pairing` 563 + `service` 436 + `transfer` 705；只改模块边界、导入与可见性，`lib.rs` 与其它调用点无差分。`check` 零告警、`test` 301 过 0 失败；全仓超 1000 行 **2 → 0**，本步拆出的文件最长 751 行；`git diff --check 368efb6 aec39a5` 通过。偏差：`Method` 随请求实现走，附件收发共用 `objects.rs`，WebDAV 16 项与 LAN 14 项迁移测试体逐项一致；未连真实 WebDAV、未做双机配对。

进度：S13 已完成（提交 `f65ac6a` 与 `e5a18b1`），两份 JSON 从 358 键增到 **731 键**、各 733 行、键集合一致；`ui-settings` 静态双语调用清零（249 → 9 处，余下为单参数查表），`ui-rope` 的 `words(` 29 → 0；373 个新增键均有引用。`check` 零告警、`test` 301 过 0 失败；超 1000 行仍为 0（最长 `ui-rope/src/render/cards.rs` 996）；`git diff --check aec39a5 HEAD` 通过。偏差：`ui-card` 实测无 `tr(`，未产生空提交；日志、运行时诊断、断言与测试数据、SQL、协议字段、路径模板、键盘键名未迁；两种语言原本都写中文的标签也未重译。

进度：S14 已完成（提交 `a01c6b1` / `4efe65e` / `cd582d6` / `1a59cdc` / `e65275c` / `cc6eed0` 六批，按库各一条），两份 JSON 从 731 键增到 **786 键**，各 788 行、键集合一致，新增 55 键均有源码引用。展示侧查词落点：迁移窗按 `Conflict` 枚举取冲突提示，设置页收 LAN 占位与维护错误模板，`ui-kit` 统一计数文案。`check` 零告警、`test` 301 过 0 失败；超 1000 行仍为 0；`clip-store` 正常依赖树无 `ui-kit`。偏差：托盘右键菜单仍由 `clip-win` 直接交给 Windows，WebDAV 活动记录只给双语字符串与 HTTP 状态码、错误类型到不了展示侧，两者保留原详情；日志、断言、测试数据、协议字段、路径模板与键名未迁。底层库按本轮口径不入表，`clip-core` / `clip-store` / `clip-win` / `migrate` / `sync` 的中文字面量行数均不变。

进度：S15 已完成（提交 `4dd3f1c`）。358 个扁平键中，326 个改名、12 个复用中英文完全相同的分层键、20 个无查词调用的键清理。两表各从 786 键减至 754 键，均为 756 行、顺序一致、无扁平键。保留的 338 项与原有 428 个分层键的双语值逐项一致；配置标识和底层通知标识不变。工作区与独立归档均为 301 项通过、0 失败、0 Rust 告警。

## 8. 验收证据

- S16 沙箱复跑 `scripts\build.bat check --offline --locked` 与 `scripts\build.bat test --offline --locked`，结果为 0 Rust 告警、301 项通过、0 失败。
- `cargo metadata --no-deps --offline --format-version 1` 返回 11 个包，仓内依赖与架构表一致。
- `git diff --check` 用于检查差分空白问题。源码、依赖、词表和脚本不在 S16 差分内。

## 9. 风险与限制

拆分后的增量构建耗时未测。S4 的图片入站测试和 S8 的同步表单凭据测试各有一次首轮失败，分别在新沙箱复跑通过，根因未确认。沙箱测试不代表桌面交互、性能或端到端同步验收。

## 10. 未纳入拆分的范围

界面布局、同步协议、加密格式和数据库结构保持不变。原生托盘菜单和没有类型信息的动态错误详情保留原输出。S16 不出包、不推送，不触碰现用进程、数据、云端和配对状态。

## 11. 已定的归属与待实机项

- **已定。** 通用表 SQL、同步建表与触发器归 `clip-store`，同步表读写归 `sync`。`peekimg` 的解码与缓存归 `ui-card`。通知纸票建窗、绘制与播放归 `ui-overlay`，不另建通知库。词表使用点号分层，未引入统一 `UiError`，未重译既有双语值。
- **仍待实机。** 界面交互、hover、菜单、热键与钩子时序、字体缩放与跨屏帧率、冷启动、出包、同步端到端均未验。同步实机范围包含真实 WebDAV 与双机 LAN。相关记录见[实施记录 16.72](implementation/2026-12-11.md)。
