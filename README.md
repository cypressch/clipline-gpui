<p align="center">
  <img src="app/assets/icon-256.png" width="120" alt="ClipLine">
</p>

<h1 align="center">ClipLine-GPUI</h1>

<p align="center">按下快捷键，一条晾衣绳从屏幕顶上垂下来，刚剪过的东西都挂在那儿</p>

## 简介

Windows 剪贴板历史工具。复制的文字、链接、颜色、图片、文件会自动挂成一排卡片，按分类归堆、贴备注、搜得到、改得动，用完点一下就重新复制回剪贴板。

界面是一条「晾衣绳」：全屏宽的透明置顶覆盖层，绳子上的纸片卡用木夹、长尾夹、回形针夹着，底下一条彩色分类胶囊。呼出时不抢当前窗口的焦点，收起来就像没出现过。

前身是 Tauri v2 + WebView 的旧版 ClipLine，这一版用 Rust + GPUI 重写，直接 GPU 绘制，不再是网页套壳。

<p align="center">
  <img alt="version" src="https://img.shields.io/badge/version-0.1.0-8A5A87">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-edition%202024-CE422B?logo=rust&logoColor=white">
  <img alt="GPUI" src="https://img.shields.io/badge/GPUI-0.3.15-C0352B">
  <img alt="gpui-kit" src="https://img.shields.io/badge/gpui--kit-0.12.0-2B6CB0">
  <img alt="SQLite" src="https://img.shields.io/badge/SQLite-schema%20v4-003B57?logo=sqlite&logoColor=white">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D4?logo=windows&logoColor=white">
  <img alt="License" src="https://img.shields.io/badge/License-Apache--2.0-4A7C59">
</p>

技术栈一句话：Rust 2024 + GPUI 0.3.15（配 gpui-kit 0.12.0）负责界面，SQLite（rusqlite bundled）负责数据，Win32 只碰 GPUI 不给的那部分（透明置顶窗、全局热键、托盘、拖拽、DPI）。

## 为什么是 GPUI，不是 Tauri

| 维度 | Tauri v2 + WebView（旧版） | GPUI（本项目） |
|---|---|---|
| 渲染方式 | WebView2 里跑 HTML/CSS/JS，由浏览器引擎绘制 | Rust 直接 GPU 绘制，没有 WebView |
| 运行时构成 | Rust 后端 + WebView 前端，两套运行时同时活着 | 单一 Rust 进程 |
| 常驻开销 | 浏览器内核常驻，空闲时也要养着 | 没有内核常驻，静态画面零重绘（验收阈值：内存 <50 MB、空闲 CPU <1%） |
| 启动速度 | 要等 WebView 初始化 + 前端资源加载 | 直接建窗（验收阈值：冷启动 <800 ms、放下绳子首帧 <100 ms） |
| 动画能力 | CSS 什么都能做：transform、渐变、模糊、过渡 | **没有 transform、没有渐变、没有 backdrop-blur**，只能用位置、尺寸、透明度、阴影 |
| 系统能力 | 靠 Tauri 插件与本机桥接 | Win32 自己写，已落地的有透明置顶窗、`WS_EX_NOACTIVATE`、全局热键、托盘、OLE 拖出、逐屏 DPI |
| UI 迭代 | 改 HTML/CSS，热更新手感好 | 改 Rust，重编译再看；动效要自己排帧 |
| 生态成熟度 | Web 生态完整，库随便挑 | GPUI 仍是 pre-1.0，组件库版本要钉死 |
| 分发 | 依赖系统 WebView2（Win11 自带，Win10 有的机器要另装） | 单个 exe，无外部运行时 |
| 维护成本 | 前后端两套语言、两套构建 | 一套 Rust + 一套构建流程 |

**换掉的理由**：剪贴板工具是常驻进程，一天要开关几十次，用户对「按下快捷键到看见东西」的那几百毫秒非常敏感。WebView 的内核常驻与初始化开销跟这个场景正面冲突。而窗口层那堆活（透明置顶、不进任务栏、不抢焦点、全局热键、OLE 拖拽）本来就是 Win32 的事，用 Tauri 也一样要桥接，不如一步到位。

**付出的代价**：拿视觉自由度换性能。GPUI 的 `Style` 没有变换字段，卡片倾角、风摆、3D 翻页这类招牌效果只能靠整卡位移 + 绳子曲率 + 阴影滞后近似；没有渐变，木夹、皮革要拆成两三层实色圆角块；没有 z-index，压盖关系全靠绘制顺序排。这些降级逐条记在 [`docs/FEASIBILITY.md`](docs/FEASIBILITY.md) 的豁免清单里。

> 诚实说明：上表性能两行的数字是**项目验收阈值**，不是两版在同一台机器上的对照实测 —— 冷启动与常驻内存的旧版/新版实测对比还没做过。

## 功能一览

**捕获**

- 文字、链接、颜色（自动识别 `#RRGGBB` / `rgb()` 并显示色块）、图片（入库按档位压小、默认无损，卡片正文存「名称.格式」参与搜索）、文件（多选一次成一张卡）
- 事件驱动监听（`AddClipboardFormatListener`，失败回退 400 ms 轮询），复制即上绳
- 重复内容置顶去重；程序自己写回剪贴板的内容不会重复上绳
- 容量上限（默认不限制）与保留期清理

**组织**

- 分类：底栏彩色胶囊，8 个预设色 + 自定义取色（12 色相 × 3 明度共 36 格），支持增减、改名、改色
- 归类：把卡片拖到胶囊上，或按住右键拖过去
- 整理模式：多选后批量复制 / 收藏 / 删除
- 「设置 → 剪贴板」可开启「复制后放到前排」：从绳上再次复制普通历史卡时，将它移到置顶区之后。开启后可再启用「复制后跳到卡片」。两项默认关闭；不影响外部复制或已置顶卡的顺序
- 搜索：标题与全文一起搜（120 ms 防抖）；底栏总数跟随当前筛选，按日期浏览时只统计展开段，右侧时间札分别显示筛选后各自的条数
- 收藏（钉住不被清理）、预览、删除（带「撤销」toast）

**卡片**

- 标题与正文按像素宽度折行，中英混排不会乱断
- 卡片备注可选纸底便签或卡下票根；曾选「竖票」会显示为纸底便签，备注内容不变
- 编辑稿纸：横格纸 + 红边线，实时字数、「未保存」提示，`Ctrl+Enter` 保存，`Esc` 二次确认才丢弃，超 2 万字只提示不拦
- 夹子五款可换：木夹 / 金属长尾夹 / 塑料弹簧夹 / 皮质挂扣 / 回形针
- 多选：卡上露两道纸边（一叠的错觉）+ 绳上红吊牌「＋N」；预览里图片是可滚动的 3 列网格（点任意一张进无边框预览卡），文件 / 文件夹是 32 高列表；图片/文件/文件夹都能一键在资源管理器里打开所在位置（Win32），右键菜单是「打开所在目录」
- 文件卡按「十族纸型」出图标：图片 / 文档 / 表格 / 演示 / 代码 / 压缩 / 音频 / 视频 / 文件夹 / 未知（未知族直接在纸中央写扩展名，超过 4 字截成「TOR…」，无扩展名写 FILE）

**界面**

- 全宽透明置顶覆盖层，呼出不抢焦点、不进任务栏；呼出时整条绳从屏幕上方垂下来、收起时被拉上去（不是淡入淡出），悬停抬升与阴影
- 分类胶囊过多时用 `‹ ›` 翻页（覆盖窗收不到滚轮消息，所以不靠滚轮）
- 右键菜单、toast、主题与透明度、中英双语（跟随系统或手动切）
- 六套主题（粉 / 柔彩 / 银灰 / 棉麻 / 奶白 / 石墨）加可选强调色、可拖拽大小的设置窗：常规 / 呼出与快捷键 / 剪贴板 / 通知与音效 / 外观 / 数据管理
- 设置窗最小化后可从 Windows 任务栏恢复；绿点在当前显示器工作区最大化，再点还原到原位置和尺寸。设置即时预览，点「取消」还原本次打开前的偏好，不撤销已经确认的数据操作
- 设计稿在 [`design/clipline-rope/`](design/clipline-rope/)，纯静态 HTML + CSS，双击就能开

**系统**

- 全局热键呼出（默认 `Alt+V`，可在设置里改）
- 托盘图标：左键显示 / 隐藏绳子，右键菜单开设置或退出
- 拖出到资源管理器（OLE `DoDragDrop`），文件卡可生成副本
- 单实例、逐显示器 DPI 感知、日志落文件、便携数据目录
- 旧数据迁移：Tauri 旧版 `%APPDATA%` 与上一代 `data.json` 都能导

## 常用操作

| 想做的事 | 怎么做 |
|---|---|
| 呼出绳子 | 按全局热键（默认 `Alt+V`）；或托盘图标左键 |
| 收起绳子 | `Esc`，或点到绳子以外的地方 |
| 复制一条 | 单击卡片（会等一个双击窗口，约 120–300 ms 才真正复制） |
| 编辑内容 | 双击卡片 / 右键「编辑内容」/ 悬停后点左下角 ✎ |
| 预览 | 悬停卡片，点 ⌕ |
| 收藏 / 取消收藏 | 悬停卡片，点 ☆；或右键菜单 |
| 置顶 / 取消置顶 | 点收藏左边的图钉，或用右键菜单。先置顶的卡排在前面；点左上「已置顶」收成一张带夹子的封套，再点展开 |
| 删除 | 悬停卡片，点 ✕；或右键「删除」。删掉后可在 toast 上「撤销」 |
| 归类到分类 | 按住右键不动（≥250 ms）后拖动卡片，或按住左键拖，拖到分类胶囊上时会亮起圆角描边，光标右侧提示松手归类；在空白处松手则取消 |
| 打开右键菜单 | 右键快速按下松开（<250 ms 且没移动） |
| 拖出文件 | 把文件卡拖出窗口，丢到资源管理器 |
| 看大图 | 图片卡：悬停点 ⌕ 或按空格 → 屏幕正中的**无边框预览卡**（图内左上角七项信息）；多图预览里点任意一格也进这张卡；`Esc` 或右上 ✕ 关（绳子不会被收掉） |
| 预览卡缩放 | 滚轮 / `Ctrl`+滚轮、`=` `-` `0` 键、面板 −/+ 按钮，共四条入口；适应窗口起、最大 4 倍，面板显示的百分比是**真实比例**（画出像素 / 原图像素） |
| 预览卡平移 | 放大后按住左键拖，或按方向键（一次走短边 8%），到图边自动夹住；点面板里「缩放」那一行回适应窗口 |
| 交给系统看图器 | 长边 ≥2560 或像素 ≥600 万的图，预览卡右下角多一个「用系统看图器打开」（走外壳默认程序） |
| 打开所在目录 | 预览页脚「打开第一个」，或文件/文件夹/图片卡右键「打开所在目录」 |
| 筛选类型 / 分类 | 点底栏胶囊；分类多时用 `‹ ›` 翻页 |
| 搜索 | 底栏搜索框，边打边筛（含全文） |
| 批量操作 | 点底栏「整理」进多选，再批量复制 / 收藏 / 删除 |
| 管理分类 | 底栏「＋分类」进管理面板：增减、改名、改色 |
| 打开设置 | 底栏右下 ⚙，或托盘右键菜单 |
| 直接进设置页 | `clipline-gpui.exe --settings` |
| 调整通知与音效 | 设置 → 通知与音效；通知默认右上、3 秒；时长只有选中项用强调色，悬停纸票右上叉号可见关闭说明。卡片复制成功也弹纸票，图片显示缩略图，文件显示首项缩略图或类型图标。启动/复制/粘贴音效默认关闭 |

外部音效放入数据目录的 `sound/`（或 exe 同级的 `sound/`），支持 WAV、OGG、FLAC。点「重扫」后可选择并试听。同名文件以数据目录为准。复制通知会在桌面显示简短内容；不想显示时，可单独关掉「复制内容预览」。粘贴音效响应 `Ctrl+V` 或 `Shift+Insert`，不判断目标程序是否成功粘贴。

## 从源码构建

### 前提条件

| 需要 | 说明 |
|---|---|
| Windows 10 / 11 x64 | 只支持 Windows，Win32 相关代码没有跨平台分支 |
| Visual Studio 2022 | 装「使用 C++ 的桌面开发」工作负载，需要其中的 `vcvars64.bat`、`cl.exe` 和 Windows SDK |
| Rust | stable ≥ **1.100**（工程用 edition 2024）；仓库根的 `rust-toolchain.toml` 钉住 1.100.1，容器/CI 照它装即可，工具链 `x86_64-pc-windows-msvc` |
| 磁盘空间 | 构建产物默认写到 `D:\SDK\cargo-target\clipline-gpui`（见 `.cargo/config.toml` 的 `target-dir`），可以改成自己的盘 |

不需要预装 SQLite：`rusqlite` 用 `bundled` 特性自带源码编译，但要靠上面的 MSVC 工具链来编。

### 步骤

```bat
git clone https://github.com/cypressch/clipline-gpui.git
cd clipline-gpui

scripts\build.bat check            :: cargo check
scripts\build.bat test             :: 单元测试
scripts\release.bat                :: 构建 release 并复制到 dist\
```

产物：`dist\clipline-gpui.exe`（约 30 MB，无外部运行时依赖），双击即用。

### 说明

- 所有构建脚本内部先调 `vcvars64.bat` 再转给 cargo。直接在普通终端裸跑 `cargo build` 很可能报找不到 `link.exe` / SDK，那是环境没进，不是代码问题。
- `scripts/` 下只有 `build.bat` / `release.bat` 入库；本机的 PowerShell 辅助脚本（注入、截图、查窗口、造数据）全部在 `scripts/ps1/`，已被 `.gitignore` 忽略，不随仓库分发。
- 运行时的数据目录是便携式的，按这个顺序找：`CLIPLINE_DATA_DIR` 环境变量 → exe 同级的 `ClipLineData\` → `%LOCALAPPDATA%`。首次启动会建库并写默认 `settings.json`。
- `dist/`、`target/`、设计稿目录里的临时截图、`scripts/ps1/` 都不入库。
- 架构与分层规范见 [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)，改代码前先读；技术验证结论见 [`docs/SPIKE.md`](docs/SPIKE.md)。
- 文档分工：可行性论证在 [`docs/FEASIBILITY.md`](docs/FEASIBILITY.md)；每个功能怎么落地 / 踩过什么坑在 [`docs/IMPLEMENTATION.md`](docs/IMPLEMENTATION.md)（索引，正文按日期拆在 [`docs/implementation/`](docs/implementation/)，编号 16.x 不变）；还没做与未验在 [`docs/BACKLOG.md`](docs/BACKLOG.md)。
- 方案与设计说明统一放 `docs/`（设计相关的在 [`docs/design/`](docs/design/README.md)）；[`design/`](design/clipline-rope/) 只放 `.html` / `.css` 设计稿本体，**不放 md**。
