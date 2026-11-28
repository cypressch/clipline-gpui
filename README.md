# ClipLine-GPUI

基于 Rust + GPUI 重写的 Windows 剪贴板历史工具。按下快捷键，一条「晾衣绳」从屏幕顶部垂下来，剪过的文字、图片、文件都夹在绳上，看一眼就捡回来。

> 前身是 Tauri + WebView 版的 ClipLine；这次换成 GPUI 直接 GPU 绘制，为了冷启动、首帧和常驻内存。

## 它长什么样

- **绳子窗口**：贴主屏顶部的透明置顶覆盖层，`WS_EX_NOACTIVATE`，不抢焦点、不进任务栏
- **卡片**：180×204 的纸片挂在绳上，木夹 / 长尾夹 / 弹簧夹 / 皮质挂扣 / 回形针五款可选
- **分类**：底栏彩色胶囊，拖卡片到胶囊上即归类，胶囊过多用 `‹ ›` 翻页
- **备注**：每张卡可以贴一条便签，三种展示（纸内便签 / 竖票 / 卡下票根）
- **编辑**：双击卡片或点左下角 ✎ 打开稿纸卡，`Ctrl+Enter` 保存

设计稿在 [`design/clipline-rope/`](design/clipline-rope/)，纯静态 HTML + CSS，可直接双击打开对照。

## 技术栈

| 项 | 取值 |
|---|---|
| 语言 | Rust edition 2024（`rust-version` 1.92） |
| UI | GPUI 0.3.12 + gpui-kit 0.9.1 |
| 存储 | SQLite（rusqlite bundled），schema v4 |
| 平台 | Windows MSVC x64，Win32 交互全部收在 `platform/` |

## 目录

```
app/src/
  main.rs      入口：DPI 感知、单实例、设置加载、窗口创建、全局钩子
  shell/       壳层：主题、设置窗、全局状态、i18n
  line/        主界面：绳、卡片、分类胶囊、右键菜单、备注、编辑稿纸、预览
  clipboard/   剪贴板域：监听、去重、内容归一化、图片/文件卡片
  storage/     数据层：建表与迁移、设置、图片与图标落盘
  migrate/     旧版 data.json 迁移与提示窗
  platform/    Win32：窗口框架、全局热键、托盘、拖出、Esc 钩子、日志
design/        设计稿（静态演示，不参与构建）
docs/          架构 / 可行性 / spike 结论 / 数据层说明
scripts/       构建与验收脚本
```

## 构建

需要 Visual Studio 2022（提供 `vcvars64.bat`）。

```bat
scripts\build.bat check            :: cargo check
scripts\build.bat test             :: 单元测试
scripts\build.bat build --release  :: 或 scripts\release.bat
```

产物在 `dist\clipline-gpui.exe`。数据目录是便携式的：优先 `CLIPLINE_DATA_DIR`，其次 exe 同级 `ClipLineData\`，最后 `%LOCALAPPDATA%`。

`dist/`、`target/` 不入库。

## 现状

能用：剪贴板监听与去重、五种内容卡（文本 / 链接 / 图片 / 文件 / 颜色）、分类与归类、搜索、备注、编辑、设置窗、托盘、拖回资源管理器、旧数据迁移。

还没验收：卡片拖拽排序（面板行与底栏胶囊）只有代码级，实机按下无反馈；100% / 200% DPI 与深色主题下的白票边界未测；全局热键默认 `Alt+V` 会被旧 Tauri 版占用。

## 文档

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) —— 分层与规范（改代码前先读）
- [`docs/FEASIBILITY.md`](docs/FEASIBILITY.md) —— 可行性评估与技术决策
- [`docs/SPIKE.md`](docs/SPIKE.md) —— M0 技术验证结论
