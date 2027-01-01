# 预览与编辑：独立浮窗、信息区与 JSON 视图

> [窗口与按钮设计](workbench.md) · [交互稿](../../design/clipline-rope/workbench.html) 覆盖字段裁决、普通预览、文本编辑及设置动作，最新实现见[实施记录 §16.169–174](../implementation/2027-01-01.md#16169-窗口与字段裁决)。

日期：2026-12-12
状态：独立浮窗与 JSON 视图已实施，当前资源生命周期见第 10 节。
配套设计稿：`design/clipline-rope/preview-window.html`

## 1. 目标

把文本预览与编辑从绳窗内的居中纸片改成独立浮窗：默认屏幕居中或跟随鼠标、可拖动、可拖边缩放；预览补齐使用频次类信息；文本内容为 JSON 时提供格式化着色视图、压缩与格式化复制；编辑提供简易 JSON 编辑视图。以下几何与交互章节保留首轮方案，实施和实测记录见第 8–10 节。

## 2. 实施前基线

| 项 | 现状 | 位置 |
|---|---|---|
| 文本预览 | 绳窗内纸片，640×360，按绳窗宽高居中 | `crates/ui-rope/src/overlays/preview.rs:19` |
| 编辑稿纸 | 绳窗内纸片，640×300，横格行高取 Textarea 实测值 | `crates/ui-rope/src/overlays/editor.rs:178` |
| 图片预览 | 已是独立 `WindowKind::PopUp` 窗，按图尺寸定大小、居中、置顶 | `crates/ui-overlay/src/preview/mod.rs:484` |
| 绳窗高度 | 约 427 逻辑 px，纸片贴绳会被窗口裁 | 同上文件注释与 `clip-win/src/win_frame.rs` |
| 无边框拖动 | `begin_window_drag` 发 `WM_NCLBUTTONDOWN(HTCAPTION)`；Windows 后端的 `start_window_move` 是空实现 | `clip-win/src/win_frame.rs:621` |
| 拖边缩放 | 设置窗自绘 6 px 手柄，拖边采样光标后 `SetWindowPos` | `crates/ui-settings/src/resize.rs:19` |
| 粘贴信息 | `item.paste_count`、`item.last_pasted_at` 已在模型里，预览未展示 | `crates/clip-core/src/model.rs:121` |
| 全文 | 列表只留 160 字摘要，预览按需 `history::full_text(id)` 取 | `overlays/preview.rs` |
| 组件库 | `gpui-kit` 默认开 `component`，`gpui_component` 已在 `Cargo.lock:2372`；现用 `Textarea` 取自同一模块 | `crates/ui-rope/src/mod.rs:8` |

假设（未验证）：预览与编辑共用同一套几何记忆字段；GPUI 0.3.15 的 `WindowKind::PopUp` 加自绘手柄可以稳定缩放，无需系统边框。

## 3. 方案

### 3.1 窗口形态与几何

- 预览与编辑各开一扇独立浮窗，形态与图片预览窗一致：`WindowKind::PopUp`、`is_resizable: false`（由自绘手柄接管）、透明背景、先隐藏后显示、`set_topmost`。
- 默认位置：屏幕工作区正中。设置项新增「预览位置：窗口正中 / 跟随鼠标」，默认正中。
- 跟随鼠标：取光标所在显示器工作区，原点落在光标右下 12 px，超出工作区时反向偏移并钳进边缘 8 px。
- 默认尺寸：文字预览 720×520；编辑窗 760×560；图片预览沿用现有按图尺寸计算。
- 尺寸边界：最小 420×280；最大取工作区 90%。拖边期间按帧采样光标，每次调尺寸都应用边界。
- 记忆：设置新增 `floating_view` 字段（`x`、`y`、`w`、`h`、`monitor_id`），关闭时写入逻辑 px；打开时若目标显示器不存在或矩形有八成落在工作区外，回落到居中默认尺寸。字段只存一套，预览与编辑共用。
- 纸面从客户区顶边下方 10 px 开始，木夹居中伸出纸顶 10 px。纸面顶栏高 28 px，拖动提示和右上角关闭按钮在栏内垂直居中。拖动区常态铺浅棕色高亮底，按下时加深。关闭按钮和缩放热区优先响应各自的操作。类型行紧接顶栏，来源图标排在来源信息左侧。
- 预览和编辑窗由共用纸面绘制四角，基准半径为 12 逻辑 px，随「外观 → 圆角」的 50–200% 实时调整圆角尺寸与连续曲率的过渡。编辑正文透明，白纸底由共用纸面绘制。顶栏高亮沿用纸面的上圆角。
- 缩放带：四边与四角 6 px，复用设置窗手柄逻辑；光标进入手柄区换 `SizeNWSE` / `SizeNS` / `SizeWE`。
- 键盘：Esc 关闭当前浮窗；拖动与缩放过程中 Esc 不关窗。Ctrl+滚轮维持正文字号缩放，不缩放窗口。
- 文本重排：拖边时正文随客户区实时重排，松手停止预约帧。窗口以最终客户区尺寸隐藏绘制首帧，随后显示。

### 3.2 预览信息区

信息区默认位于右侧（宽 208 px），窄窗移到底部并按需换行。

| 项 | 数据 | 格式 |
|---|---|---|
| 粘贴次数 | `paste_count` | `0` 显示「还没复制过」，其余 `N 次` |
| 最近复制 | `last_pasted_at` | 60 秒内「刚刚」、1 小时内「N 分钟前」、24 小时内「N 小时前」，更早 `MM-DD HH:mm` |
| 创建时间 | 现行卡片 UID 的生成时刻，旧记录回退到 `ts` | 本地 `YYYY-MM-DD HH:mm` |
| 修改时间 | `item.updated_at`，开窗时读取 | 本地 `YYYY-MM-DD HH:mm`，缺失显示 `–` |
| 字符统计 | 全文按需计算 | 文本卡 `1 234 字符 · 56 行`；文件卡 `N 项`；图片卡不显示 |

口径：字符数为 Unicode 标量值个数；行数为 `lines().count()`；按千分位分组。超过 1 MiB 的文本只算一次并随预览缓存，不重复扫描。图片、颜色、链接卡的字符统计按正文实际文本计算，颜色卡显示十六进制值。

### 3.3 JSON

识别（全部满足才算）：

1. 卡片类型为文本；
2. 全文 ≤ 1 MiB；
3. 去掉首尾空白后首字符是 `{` 或 `[`；
4. `serde_json::from_str::<serde_json::Value>` 成功，且顶层是对象或数组。

预览：默认格式化（2 空格缩进）只读着色，键、字符串、数字、布尔与 null、标点各一色；行数超过 400 时折叠中段，显示「省略 N 行 · 点击展开」；超宽横向滚动。

按钮组：`复制`、`压缩复制`、`格式化复制`。后两个只在 JSON 卡出现。压缩复制取 `to_string`，格式化复制取 `to_string_pretty`；两者都写回剪贴板与「复制次数 +1」，与普通复制同一口径。

编辑：JSON 卡进编辑给两个标签：`文本`（现有稿纸，不动）、`JSON`（代码编辑器 + 行号 + 状态条）。JSON 标签提供 `格式化`、`压缩` 两个动作，改动只落在编辑区文本，`保存` 时写回原文、不隐式格式化。

校验：输入后 250 ms 防抖，失败显示「第 N 行第 M 列：原因」，并置灰保存；切回文本标签可照常保存。校验不阻断输入。

### 3.4 组件结论

代码编辑器用现成组件，不自研：

- `gpui_component::input::Editor`（多行、自带行号槽与滚动）已随 `gpui-kit` 的 `component` 特性编进依赖树，`gpui_component` 在 `Cargo.lock:2372`。构造方式为 `EditorState::new(window, cx).language("json")`，高亮走 `set_highlighter("json", cx)`；语言名 `json` 在组件注册表里同时认 `json` 与 `jsonc`（`highlighter/languages.rs:181`）。
- 高亮后端两条路，成本不同：

| 路线 | 改动 | 代价 | 判断 |
|---|---|---|---|
| 不引依赖 | 用 `Editor`，`set_highlighter` 拿不到后端时退成纯文本；预览着色自写 JSON 词法（约 180 行，只有 6 类 token） | 0 新依赖 | 第一版采用 |
| `syntect` | `gpui-kit` 特性加 `syntect` | 本地已缓存 `syntect 5.3.0`，只差 `two-face 0.4.5` 一个小包；体积约 +3 MB（语法与主题数据） | 第二版可选，视体积决定 |
| `tree-sitter` + JSON 语法 | 需直接依赖 `gpui-component` 并自开特性 | `gpui-kit` 特性表没有 `tree-sitter-json` 透传；本地 registry 无 tree-sitter 系列缓存，要联网拉多包并编 C 代码 | 不采用，成本高于收益 |

不做的：树形 JSON 编辑器（增删节点、折叠拖拽）。自研量按节点树、编辑命令与撤销栈估算远超本轮预算，且 GPUI 没有现成树形编辑器可复用。

当前 `ui-overlay` 已启用 `gpui-kit` 的 `syntect` 特性，JSON 编辑器使用组件库的 syntect 后端。JSON 预览使用自研词法与折叠逻辑，JSON 对象和数组继续沿用对应的预览入口。多语言代码预览独立使用 `StyledText`，具体语言与资源边界见 [代码条目方案](code-clipboard.md#6-性能与资源边界)。

纸窗正文保留原有行宽和完整路径。底部滑块、横向滚动手势和 Shift + 滚轮均可横向浏览。右侧滚动条使用绳色轨道和圆角滑块，支持上下拖动。两轴只在对应内容溢出时显示滚动条，Ctrl + 滚轮控制字号。JSON 列表按需渲染可见行并保留折叠，独立图片窗放大后可拖动平移。

### 3.5 文件落点与拆分预算

| 步骤 | 文件 | 说明 |
|---|---|---|
| 1 | `crates/ui-overlay/src/preview/window.rs` | 浮窗骨架：几何记忆、拖动带、缩放带、Esc |
| 2 | `crates/ui-overlay/src/preview/body.rs` | 正文渲染：文本 / 图片 / 文件；配色与字号沿用现有 |
| 3 | `crates/ui-overlay/src/preview/json.rs` | JSON 识别、格式化、词法着色 |
| 4 | `crates/ui-overlay/src/preview/info.rs` | 信息区与时间格式 |
| 5 | `crates/ui-rope/src/overlays/editor.rs` | 保留稿纸，加「文本 / JSON」标签与校验状态条 |
| 6 | `crates/clip-win/src/resize.rs` | 从 `ui-settings/src/resize.rs` 提到 `clip-win`（那里有 `windows::`，`ui-kit` 不放窗口 API），设置窗与浮窗共用 |
| 7 | `crates/clip-store/src/settings.rs` | 新增 `floating_view` 与 `preview_position` |
| 8 | `crates/ui-kit/src/i18n/{zh-CN,en-US}.json` | 新增键，两份键数保持相等 |

单文件上限 1000 行（现状最长 970）。预览侧现有 1082 行会随拆分下降；`overlays/preview.rs` 迁移完成后只留遮罩与调用入口。

## 4. 分步交付

1. 浮窗骨架：预览搬到独立窗，居中/跟随鼠标二选一，拖动与缩放可用；编辑窗同批搬。
2. 信息区：粘贴次数、最近复制、创建时间、修改时间、内容统计。
3. JSON 预览：识别、着色、折叠、三个按钮。
4. JSON 编辑：标签、编辑器、校验状态条。
5. JSON 编辑器随代码条目批次启用 `syntect` 高亮。

每一步都能单独编译与验收，不留半成品分支。

## 5. 验收

| 项 | 口径 |
|---|---|
| 位置 | 居中模式在 100%、150%、200% 缩放下四边等距；跟随鼠标模式不越出工作区 |
| 记忆 | 移动缩放后关闭再开，位置尺寸一致；换显示器后不越界 |
| 拖动 | 顶部 28 px 按下可拖，按钮区按不拖 |
| 缩放 | 四边四角 6 px 可缩放，钳在 420×280 至工作区 90% |
| 信息区 | 复制三次后次数为 3、最近复制为「刚刚」；空文本行数为 1 |
| JSON 预览 | 1 KiB、1 MiB、含嵌套与转义字符串三种样例着色与折叠正确 |
| 复制动作 | 压缩复制结果为单行、格式化复制为 2 空格缩进，字节可比 |
| JSON 编辑 | 破坏一个逗号后报错带行号，保存置灰；切回文本可保存 |
| 回归 | `scripts\build.bat check` 0 告警、`test` 不低于 360 条；词表两份键数相等 |

## 6. 禁止项

- 未经批准不新增第三方依赖；`syntect` 与 `tree-sitter` 都需先报体积数字。
- 不改帧格式、表结构、`CLT1` 通道、WebDAV、release 与 dist。
- 不做树形 JSON 编辑器。
- 不在预览渲染期读库；全文仍按需取一次。
- 不动图片预览现有的按图定尺寸与解码预算。

## 7. 未验证

- `WindowKind::PopUp` 加自绘手柄在 200% 缩放下的边界行为（仓库现有设置窗是 `WindowKind::Normal`，预览窗是 `PopUp`，两者混用未实测）。
- 拖动进行中 `WM_NCLBUTTONDOWN` 原生移动循环与 GPUI 重绘的交互（进入移动循环时是否丢帧）。
- `Editor` 在无高亮后端时的滚动与行号表现（只读过源码，未渲染验证）。
- 1 MiB JSON 的着色耗时（自写词法按 1 MiB 估 8–15 ms，未测）。
- 跟随鼠标模式在多显示器 DPI 混合下的换算。

## 8. 实施记录

### 第一轮：浮窗与信息区（2026-12-13）

落地文件：

| 文件 | 内容 |
|---|---|
| `crates/ui-overlay/src/preview/window.rs` | 浮窗骨架：`Shell` 外壳、几何计算、拖动带 28 px、缩放带 6 px、Esc、关闭时写回几何 |
| `crates/ui-overlay/src/preview/body.rs` | 预览正文与 JSON 前置的文本快照，全文按需取一次 |
| `crates/ui-overlay/src/preview/info.rs` | 粘贴次数、最近复制、字符统计与时间分档 |
| `crates/clip-win/src/floating.rs` | 显示器枚举、按窗口与按坐标定位、逻辑与物理 px 换算 |
| `crates/clip-win/src/resize.rs` | 从 `ui-settings/src/resize.rs` 迁出，设置窗与纸窗共用一套手柄 |
| `crates/ui-rope/src/overlays.rs` | `PaperWindow` 与 `close_paper`，纸窗生命周期收口 |
| `crates/ui-rope/src/overlays/{preview,editor}.rs` | 入口改为 `window::open`，绳窗内纸片移除 |

取值与方案一致：预览 720×520、编辑 760×560、最小 420×280、最大工作区 90%、拖动带 28 px、缩放带 6 px、信息栅 208 px。`Settings` 新增 `floating_view`（`Option<FloatingView>`，x / y / w / h / monitor_id，逻辑 px）与 `preview_position`（`center` / `cursor`，默认 `center`），两者均带默认值，旧设置文件可直接读。

几何与统计的断言：

- `remembered_geometry_uses_logical_pixels_and_rejects_lost_or_offscreen_windows`：1920×1080、缩放 1.5 的副屏上，保存的 600×400 还原为物理 900×600；偏移到只剩两成可见时回落居中默认尺寸；`monitor_id` 不在枚举内同样回落。
- `cursor_placement_flips_at_edges_and_stays_inside_small_work_areas`：贴右下边时整窗翻到光标左上；工作区小于窗口最小尺寸时仍收在工作区内。
- `text_stats_count_unicode_scalars_and_keep_one_empty_line`：空文本为 0 字符 1 行；`汉😀\r\n字\n` 为 6 字符 2 行；千分位按 123 456 789 分组。
- `copy_labels_cover_zero_and_four_time_bands`：0 次、3 次、59.999 s、60 s、1 h、24 h 六档文案。
- `preview_snapshots_full_text_and_counts_more_than_one_mib`：超过 1 MiB 的正文仍按全文统计（600 000 字符、300 000 行），快照另有上限。

`check` 退出 0、零告警；`test` 365 通过、0 失败、1 忽略；词表 793/793 且键一致；最长 Rust 文件 942 行（`crates/ui-settings/src/pages/data.rs`）。

桌面侧未完成：单实例锁挡住沙箱运行（本机已有 ClipLine 在跑），浮窗拖动、八向缩放、Esc 收起、位置记忆与绳窗焦点行为均未实点。

## 9. 首开尺寸修复与桌面实测

### 9.1 缺陷

浮窗开启后的客户区为 1536×1095 逻辑 px，规格为 720×520，位置也按该错误尺寸居中。数值与 `gpui-pre-0.3.15/src/window.rs:90` 的 `DEFAULT_WINDOW_SIZE`（1536×1095）一致，即窗口停在了后端默认尺寸。

成因：`window::open` 隐藏创建时未传 `window_bounds`，随后由 `cx.spawn` 调用 `apply_window_frame_raw`（内部为 `SetWindowPos`）；首帧 `show_window` 时后端按 `retrieve_window_placement` → `display.default_bounds()` 重新套用矩形，覆盖前述设置。

### 9.2 改法

1. `WindowOptions` 增加 `window_bounds: Some(WindowBounds::Windowed(logical_bounds(frame, scale)))`，创建即以目标逻辑矩形占位。
2. 显示并激活后追加一次客户区校正：读 `client_screen_rect` 与 `window_frame` 反推外框，再调 `apply_window_frame_raw`，消除边框与阴影偏移。
3. `crates/clip-win/src/win_frame.rs` 新增 `client_screen_rect`，返回客户区屏幕原点与宽高（物理 px），供校正与落库共用。
4. `frame()` 的计算结果同时提供 `logical_bounds()`，逻辑与物理两套换算集中在同一处。

### 9.3 桌面实测（125%，工作区 2560×1570 物理，原点 0,30）

| 项 | 期望 | 实测 |
|---|---|---|
| 首开客户区 | 720×520 逻辑（900×650 物理） | `PAPER_RECT=900×650@830,490`，居中零误差 |
| 顶栏拖动 | 位移等于鼠标位移 | 按 250×160 拖动，客户区 830,490 → 1080,650 |
| 右边缘缩放 | 左边缘不动 | 宽 900 → 1100 |
| 下边缘缩放 | 上边缘不动 | 高 650 → 530 |
| 右下角缩放 | 两边同步 | 1220×430（右 +120、下 −100） |
| 拖动中按 Esc | 不关闭 | 窗口仍在；位移被系统移动循环自身的 Esc 取消 |
| Esc 收起 | 关闭并落库 | 窗口消失，`settings.json` 写入 `floating_view` |
| 位置记忆 | 按保存值重开 | 1220×430@1080,650 原样还原 |
| 跟随鼠标 | 光标右下 12 逻辑 px | 光标 625,500 物理 → 客户区 640,515 |

`floating_view` 落库值为 `{"x":864.0,"y":496.0,"w":976.0,"h":344.0,"monitor_id":"\\.\DISPLAY1"}`，逻辑 px、相对工作区左上，与物理 1220×430@1080,650 在 125% 下互为换算。

### 9.4 沙箱夹具

`CLIPLINE_PAPER_DESKTOP=1` 与 `CLIPLINE_PAPER_PREVIEW=1` 组合，进程启动后自动种入文本卡并开预览，在首开校正结束后输出一行 `PAPER_RECT=宽×高@x,y`；夹具不经单实例互斥，可与正式实例并存。三条已知限制：同一数据目录重复启动会因夹具固定 `id` 触发 `UNIQUE constraint failed: item.id`，需先清 `clipline.sqlite3`；`settings.json` 带 UTF-8 BOM 时解析失败并回写默认值，`floating_view` 随之丢失；300 秒定时退出后进程可能仍短暂滞留。

### 9.5 回归

初轮 `check` 零告警；最终预览/JSON 批次 `test` 375 通过、0 失败、1 忽略，`git diff --check` 通过。后续浮窗修复的最近一次构建为 377 通过、0 失败、1 忽略。新增首开几何、缩放、统计、JSON 与设置恢复断言，详见实施记录。

浮窗改动已由桌面操作验收：125% 缩放下预览窗 900×650、编辑窗 950×700；拖动、缩放与设置圆角联动由实测者确认无明显问题。页面事件化的 debug 版在手工操作时反馈非常卡顿，具体交互的性能归因未完成；因此事件化只按功能行为验收，不主张页面操作流畅度或 CPU 收益。真实双端云端/LAN 同步推送不在本轮实施范围。

未验：100% 与 200% 缩放的完整桌面操作、多显示器混合 DPI、同步状态事件订阅。

## 10. 窗口与预览资源生命周期

- 纸窗 `Shell` 和图片 `PreviewCard` 注册系统关闭回调，应用内关闭与 `WM_CLOSE` 经 GPUI `remove_window` 回收窗口。清理图片预览缓存时，在原生窗口仍有效时提交纹理释放。
- 代码正文和着色区间由当前纸窗持有。后台着色最多一项执行、一项等待，只保留最新等待项。关闭预览或切换语言使旧请求失效，工作线程逐行检查取消状态，界面回写前再次检查。着色正文上限 64 KiB，语义区间上限 256 KiB，超限显示等宽纯文本。切换明暗主题时复用已解析区间。
- 正文按需从 `history::full_text` 取得。独立于窗口的全文缓存最多 64 条、4 MiB 正文长度，绳窗按节约内存延迟销毁后统一清理。代码预览的解析语法由 `clip-core` 跨窗口复用，空闲满 10 秒且没有解析借用时从后台回收。已生成的样式由纸窗持有。JSON 编辑器使用组件库语法集。
- 首次代码高亮、首次 JSON 预览和首次 JSON 编辑分别测量。关窗后追踪私用提交、存活窗和未结束的任务，结合专用工作集判断回收。验收步骤见 [晾衣绳内存优化](memory-optimization.md)。
