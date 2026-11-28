# M0 技术验证 spike 记录

> 日期：2026-11-11 · 对应 docs/FEASIBILITY.md 第 13 节 S1–S5
> 本文件记录每次 spike 的环境、结论与证据，作为后续实现的依据。

## 一、构建环境

| 项 | 值 |
|---|---|
| Rust | rustc 1.99.1 / cargo 1.99.1，stable-x86_64-pc-windows-msvc |
| MSVC | Visual Studio 2022 Community，vcvars64.bat 可用（构建脚本 scripts/build.bat 负责调用） |
| CMake | 系统未安装；当前依赖链未用到，暂不影响构建 |
| 依赖源 | crates.io 可访问（index/static 均 200） |
| 显示器 | 单显示器 \\\\.\\DISPLAY1，逻辑 1707×1067，物理 2560×1600（150% 缩放） |
| 构建目录 | 通过 .cargo/config.toml 指到 D:/SDK/cargo-target/clipline-gpui（E 盘空间紧张） |

## 二、工程状态

- 工作区：Cargo workspace，成员仅 app（clipline-gpui 0.1.0，edition 2024）。
- 依赖：gpui-kit 0.9.1（锁定 gpui-pre 0.3.12，见 FEASIBILITY 6.2 / P-08）。
- 首次构建 2 分 25 秒；增量约 8–10 秒；release 首次 3 分 46 秒。
- 代码约定：每个函数都有中文注释。

## 三、S1 透明置顶覆盖窗 —— 通过

窗口参数：主屏顶部、整屏宽、306 逻辑像素高、无标题栏、WindowKind::PopUp、focus: false、WindowBackgroundAppearance::Transparent。

实测窗口样式：

\`\`\`
exstyle = 0x200188
       = 0x08    WS_EX_TOPMOST
       | 0x80    WS_EX_TOOLWINDOW
       | 0x100   WS_EX_WINDOWEDGE
       | 0x200000 WS_EX_NOREDIRECTIONBITMAP
\`\`\`

- 截图对比：窗口覆盖区域像素与关闭窗口时一致，背景真透明；中文渲染正常。
- 创建时不抢焦点。

### 发现 1：组件库会给根表面铺背景色（必须覆盖）

gpui-component 的 RootPlugin 在 style() 里设置 bg(cx.theme().tokens.background)，只设 window_background 仍会得到白底。解决办法：自建 Root 并用实例样式覆盖：

\`\`\`rust
cx.open_window(options, |window, cx| {
    let view = cx.new(|_| SpikeView);
    cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
})
\`\`\`

### 发现 2：客户区偏移的根因是进程 DPI 感知（已修复）

首轮实测窗口矩形 (-7,-3) 1721×313、客户区 (0,-3) 1706×306。根因是进程未声明 DPI 感知，Windows 做了坐标虚拟化并位图放大（发虚）。

修复：启动时 SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)（win_frame::enable_per_monitor_dpi）；创建后用 SetWindowPos 把客户区对齐到显示器左上角并按 DPI 换算高度（win_frame::fit_client_to_monitor）。

修复后实测：window (-11,0) 2582×470，client (0,0) 2560×459（2560 = 物理宽；459 = 306 × 150%）。

### 发现 3（修正前期调研结论）：可以拿到原生 HWND

Window 实现了 raw_window_handle::HasWindowHandle，用 UFCS 即可取原生句柄：

\`\`\`rust
let handle = raw_window_handle::HasWindowHandle::window_handle(&window)?;
if let raw_window_handle::RawWindowHandle::Win32(h) = handle.as_raw() {
    let hwnd = h.hwnd.get();
}
\`\`\`

### 发现 4：非活动窗口默认被限到 30fps

WindowOptions.inactive_frame_interval 默认约 30fps，覆盖层永不获得焦点会被限帧。S5 首测 30fps；设为 None 后升到 237fps（debug）。正式实现必须关闭该项。

### 发现 5：GPUI 已内置系统文件拖入，不能重复注册 IDropTarget

自注册 RegisterDragDrop 返回 0x80040101（已注册）。GPUI 把系统拖入翻译成 ExternalPaths 内部拖放，应用用 can_drop/on_drop::<ExternalPaths> 接收即可，不需要自研 OLE。

### 发现 6：中文 IME 在覆盖层窗口可用（复测通过）

用户复测：两种窗口都能输入中文、候选框可见；普通窗口候选框在屏幕中部，覆盖层在顶部；两者表现一致。首轮“看不到候选框”未复现，最可能是输入框未聚焦。已加「焦点」指示便于自查。

### 发现 7：GPUI 的 Windows 后端没有「拖出到系统」

PlatformWindow::can_start_external_drag() / start_external_drag() 的默认实现返回 false，gpui-pre 的 Windows 后端没有覆盖，因此 external_drag_payload 在 Windows 上不触发系统拖拽，拖拽幽灵只画在自家窗口里，进入资源管理器即消失、层级也压不住。

修复：自研系统级 OLE 拖出（app/src/drag_out.rs）：

1. SHCreateShellItemArrayFromIDLists + BHID_DataObject 构造 IDataObject（CF_HDROP）；
2. 自实现 IDropSource；
3. UI 线程调用 DoDragDrop；
4. 交互改为「按下 + 移动超过 6px」触发。

脚本模拟拖拽验证：DRAG out finished, dropped=true。

### 发现 8：拖出曾把样本文件移走（已修）

复测时发现 docs/SPIKE.md 消失：拖出同时提供了 DROPEFFECT_COPY | DROPEFFECT_MOVE，被目标以「移动」接受，源文件被取走。

修复：拖出只提供 DROPEFFECT_COPY，目标只会复制；源文件保留。SPIKE.md 已恢复。后续「按住 Shift 移动」作为独立能力另做，不与默认拖出混在一起。

### 发现 9：系统拖拽默认只有光标、没有图像（S4b 验收项）

DoDragDrop 默认用 DRAGDROP_S_USEDEFAULTCURSORS，只显示系统光标，不显示任何图像；GPUI 的窗口内幽灵又被裁在自家窗口里，所以「拖拽图像」看不到。

修复：新增 app/src/ghost.rs，用 Win32 置顶分层窗口画一块粉色 "SPIKE.md" 预览，由后台线程每 16ms 跟随光标；窗口带 WS_EX_TRANSPARENT（不参与命中测试，不影响 OLE 找目标）与 WS_EX_NOACTIVATE（不抢焦点）。

实测（脚本模拟拖拽并截图）：

- 拖拽中：光标位置对应的图像区域粉色占比 93%（两次采样），图像跟随光标；
- 松手后：同一区域粉色占比 0%，窗口已销毁；
- 拖拽结束 dropped=true，源文件 docs/SPIKE.md 仍在（仅复制）。

用户人工确认：拖拽时**粉色「SPIKE.md」图像跟随光标移动**，符合预期。

自动化限制：Windows 11 资源管理器是多标签页，脚本无法稳定地把「droptest」文件夹单独开成一个可定位的窗口（会在已有的「Others」窗口里开标签），因此「拖到资源管理器后生成文件」这一条仍需人工确认。

## 四、S2–S5 状态

| 编号 | 状态 | 说明 |
|---|---|---|
| S2 多屏定位 | 受限 | 当前只有 1 块显示器，只能验证单屏落位；多屏行为需要第二块屏。 |
| S3 中文 IME | 通过（用户实测） | 覆盖层与普通窗口都能输入中文，候选框跟随光标。见发现 6。 |
| S4 外部拖入 | 通过（用户实测） | 拖文件到覆盖层，%TEMP%\clipline-gpui-drop.log 有路径输出。 |
| S4b 拖出 | 通过（2026-11-16 用户确认） | 用户确认粉色「SPIKE.md」图像跟随光标（发现 9）；拖拽日志 dropped=true、源文件保留已自动化验证；2026-11-16 用户确认资源管理器里能生成 SPIKE.md 副本（此前因 Win11 标签页无法脚本定位窗口而待确认）。 |
| S5 性能 | 通过（基线） | debug 平均 4.21ms/帧（p95 5.57）；release 平均 4.43ms（p95 6.88、max 16.88）。真实卡片负载待复测。 |

## 五、下一步

1. 修正窗口落位的帧边界补偿（已完成，见发现 2）。
2. 补 S5 性能基线（已完成，release 与真实负载待补测）。
3. S3 中文 IME 实测（已通过）。
4. S4b 拖出验收（拖测试卡到资源管理器，确认拖拽图像与文件复制）。
   - 更新（2026-11-16）：拖拽图像与「仅复制、源文件保留」已自动化验证；资源管理器内生成副本已由用户人工确认通过（见第四节 S4b 行）。

> 更新（2026-11-16）：M0 事项已收尾并进入 M1–M3 实现；实施进度与下一步统一记录在 docs/FEASIBILITY.md 第 16 节，本节保留 M0 原始清单以便追溯。

## 六、M1–M3 实现进度摘要（2026-11-16）

| 阶段 | 状态 | 要点 |
|---|---|---|
| M1 骨架 | 基本完成 | 透明覆盖窗、DPI 对齐、全局快捷键、单实例、设置持久化、6 主题、绳与卡片、设置四页 |
| M2 主链路 | 完成首版 | 文本/图片/文件监听、去重/上限/保留期、data.json、图片落盘、单击复制（含自我写入抑制） |
| M3 交互浮层 | 部分完成 | 筛选/收藏/搜索、悬停四角、预览、双击编辑、文件彩色标签、来源徽标 |

剩余项与验收证据见 docs/FEASIBILITY.md 第 16.3 / 16.4 节。
