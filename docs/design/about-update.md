# 关于页 + 版本号单一真源 + 检查更新（方案）

现行调度与独立纸窗见 [16.78](../implementation/2026-12-22.md#1678-启动检查与更新纸窗) 和 [16.79](../implementation/2026-12-22.md#1679-工作区右下更新窗与连续曲率圆角)。更新纸窗位于光标所在显示器的工作区右下角，包含完整更新条目和纵向滚动，设计稿见 [更新纸窗](../../design/clipline-rope/update-window.html)。以下保留早期方案。

> 本期只出方案与设计稿：**不动产品代码、不提交**。1:1 造型落在 `design/clipline-rope/settings.html` 的「关于」页；标了行号的地方均按 `39d07c0` 实测，没读到、没跑过的标「未验证」。

> 当前实现已迁移到 `ureq`，不再启用 `Win32_Networking_WinHttp`。更新器逐跳校验官方 HTTPS 地址；代理从环境变量读取，不再使用 WinHTTP 的系统自动代理。下文的 WinHTTP 描述是原方案。

## 0. 目标一句话

设置里补一页「关于」：软件简介带版本号、检查更新与四档检查频率；同时把版本号收成**根 `Cargo.toml` 一处**，改完 build、exe 资源、日志、关于页、更新比较、出包名全部跟着变。

## 1. 现状与假设

### 1.1 已经量到的

- 版本号其实**已经是单源**：根 `Cargo.toml` 的 `[workspace.package] version = "0.1.0"`；`app/Cargo.toml` 用 `version.workspace = true`。`app/build.rs` 用 `CARGO_PKG_VERSION` 生成 Windows 的 `FILEVERSION`/`PRODUCTVERSION` 与 `FileVersion`/`ProductVersion`；`platform/log_file.rs:52` 的日志启动行也用 `env!("CARGO_PKG_VERSION")`。
- 缺的是「用起来」：`app/src` 里**没有**版本常量模块，UI 无处可读；当时的 `scripts/release.bat` 只把 exe 拷成 `dist\clipline-gpui.exe`，文件名不带版本（现已固定为 `dist\ClipLine-GPUI.exe` 并附带 `.sha256` 与 `version.txt`）；设计稿侧栏脚注写死 `v1.12`。
- 设置页只有 6 页：`shell/settings/mod.rs:25` 的 `Page::{General, Invoke, Clipboard, Notify, Look, Data}`，`Page::all()` 与 `window.rs` 的侧栏图标都是 6 项；**没有关于页**。
- 设计稿里「关于」是 `disabled` + 「待定」（`settings.html` 侧栏最后一项），常规页还挂着一行「软件更新（待定）」的 disabled 分段；这两处本轮一起收拾。
- 更新链路**完全没有**：`app/Cargo.toml` 没有任何 HTTP 客户端；`windows` 依赖也没开 `Win32_Networking_WinHttp`。`notify` 有现成的纸票通道，但本轮不打算用它做更新提示（见 §3.4）。
- GitHub 仓库地址：`github.com/cypressch/clipline-gpui`（`scripts/release.bat` 与 README 里一致）。

### 1.2 未验证

- WinHTTP 直连 `api.github.com` 在系统代理、公司网络、证书被替换的环境下表现如何（要按系统代理走，不能自己拼 socket）；本机直连没试。
- GitHub Releases API 的 `assets[].digest`（`sha256:...`）在当前 API 版本是否稳定返回；没在线核过，所以方案里留了「正文 `SHA256:` 行 / `.sha256` 资产」两级兜底。
- 便携 exe 自替换：`move /y` 在 exe 同目录、被 Windows Defender 扫描时会不会占用文件；没实机跑过。
- 各 DPI 下关于页版本卡的 64×64 图标与两行构建信息排版；稿是 1:1 画的。

## 2. 版本号：一处改、全局生效

### 2.1 唯一真源

**根 `Cargo.toml` 的 `[workspace.package] version`**（现在就是它，不新增第二个文件）。改这一行后：

| 用在哪 | 怎么拿到 |
| --- | --- |
| `app` 包版本、`cargo metadata`、`CARGO_PKG_VERSION` | 由 Cargo 继承 `version.workspace = true`，自动 |
| Windows 资源（属性页里的文件/产品版本） | `build.rs` 已经在读 `CARGO_PKG_VERSION`，自动 |
| 日志启动行 | `platform/log_file.rs:52` 已经用它，自动 |
| 关于页、更新比较、`--version` | 新模块 `app/src/version.rs` 暴露常量（下条） |
| 出包文件名与 `dist\version.txt` | `release.bat` 从 `cargo metadata` 取，不手写 |
| 设计稿 | 演示值，标注「占位」；不是真源 |

### 2.2 新模块 `app/src/version.rs`

```rust
//! 版本号的唯一出口：只读 Cargo 给的版本，不在任何 UI/脚本里写死。

pub const VERSION: &str = env!("CARGO_PKG_VERSION");          // 例：0.1.0
pub const CHANNEL: &str = if cfg!(debug_assertions) { "dev" } else { "portable" };
pub fn build_stamp() -> &'static str {                         // 例：2026-12-05 · 39d07c0
    option_env!("CLIPLINE_BUILD_STAMP").unwrap_or("dev")
}

/// 只认三段数字 + 可选预发布后缀（0.2.0 / 0.2.0-rc.1），比较时预发布 < 正式。
pub fn parse(tag: &str) -> Option<(u32, u32, u32, Option<&str>)>;
pub fn is_newer(remote: &str, local: &str) -> bool;            // 去 `v`、大小写不敏感
```

- `build.rs` 追加一行注入：用 `git show -s --format=%cs %h HEAD` 拿到提交日期与短哈希（失败就 `option_env!` 回落 `dev`），`println!("cargo:rustc-env=CLIPLINE_BUILD_STAMP=...")`；`cargo:rerun-if-changed=../.git/HEAD` 让换提交后会重编。**不引入 chrono**，日期来自 git 提交本身，构建可复现。
- 单测：`is_newer("v0.2.0","0.1.0")` 真、`is_newer("0.1.0","0.1.0")` 假、`0.2.0-rc.1` 小于 `0.2.0`、非法串不 panic。

### 2.3 `release.bat` 也走同一真源

- 从 `cargo metadata --no-deps` 读 `version`，产物只有固定名 `dist\ClipLine-GPUI.exe`（发布资产与自更新都按它找），另写 `dist\ClipLine-GPUI.exe.sha256` 校验文件与 `dist\version.txt`（版本 + git 短哈希）。
- 更新包资产名统一叫 `ClipLine-GPUI.exe`，与固定名一致。

### 2.4 防回退（硬约束）

- `rg -n "0\.[0-9]+\.[0-9]+" app/src scripts README.md` 应只剩 0 处（`Cargo.lock` 与设计稿演示值除外）。以后谁要显示版本，只能 `use crate::version::VERSION`。
- 更新比较、跳过版本、关于页、日志、exe 资源五处都读同一来源，**不新增 `VERSION` 文件或环境变量**。

## 3. 检查更新

### 3.1 设置字段（`Settings`，全部 `serde(default)`）

| 字段 | 取值 | 默认 | 作用 |
| --- | --- | --- | --- |
| `update_check` | `daily` / `three` / `weekly` / `never` | `weekly` | 四档检查频率；`never` 完全不联网 |
| `update_last_check` | Unix 毫秒 | `0` | 上次真正发请求的时间，用来算间隔与「上次检查：3 天前」 |
| `update_skipped` | 版本串，空 = 没跳过 | `""` | 点「跳过此版本」记这里；出现更高版本仍提示 |

### 3.2 时机与节流

1. 启动后 **12s**（首帧、剪贴板监听、图片回填都稳了）后台线程查一次「该不该查」：`never` 直接跳过；否则看 `now - last_check` 是否 ≥ 间隔（1/3/7 天）。
2. 之后每 **6 小时**醒一次只看时间，不发请求；真正到点才联网。
3. 关于页「检查更新」按钮：手动检查，**绕过节流**，但有 5 秒冷却防连点；`never` 时也能手动查一次（按钮旁写「手动检查一次」），查完不改 `update_check`。
4. 所有网络操作在后台线程，结果通过现有 `LineView` 轮询拿到，不阻塞渲染帧。

### 3.3 请求与解析

```text
GET https://api.github.com/repos/cypressch/clipline-gpui/releases/latest
Accept: application/vnd.github+json
User-Agent: ClipLine/0.1.0 (+https://github.com/cypressch/clipline-gpui)
超时：连接 4s / 总 8s
```

- 用 `windows` 的 **WinHTTP**（`Win32_Networking_WinHttp`）：走系统代理与证书库，**不新增 HTTP crate**；`serde_json` 已有，直接解析。
- 取 `tag_name`（去 `v`）、`html_url`、`body`、`assets[]`；更新包只认资产名 `ClipLine-GPUI.exe`（兜底：唯一一个 `.exe` 资产）。
- 哈希来源优先级：`assets[].digest`（`sha256:` 前缀）→ 正文里的 `SHA256: <64 hex>` 行 → 同名 `.sha256` 资产；三者都没有则该版本**只提供「打开下载页」**，不自动更新。
- 结果：
  - 远端 > 本地且 ≠ `update_skipped` → `available`；
  - 否则 `latest`；
  - 网络/超时/非 200/JSON 解析失败 → `error`，只记日志，下次到点重试（不弹任何东西）。

### 3.4 提示方式（不打扰）

- **不弹通知纸票**、不抢焦点。只在两处出「有新版本」：关于页标题旁一枚 6×6 琥珀点 + 标题文案，以及底栏设置齿轮右上 6×6 琥珀点。
- 打开关于页即视为「已看到」，红点消失；状态仍保留在页内，直到下载、稍后或跳过。
- 若需要在纸票里提醒，后续在「通知与音效」加一个「软件更新」类别再走纸票通道（本期不做，见 §9）。

## 4. 下载与替换

1. 点「下载并更新」→ 下载到 `ClipLineData\update\clipline-gpui-<ver>.exe.part`；每 64KB 回报一次进度（百分比按 `Content-Length`，没有长度就只显示已下载字节）。
2. 完成校验：大小相等 + SHA-256 匹配；不匹配 → 删 `.part`，状态 `error`，文案写明「哈希不符，已丢弃」，给「重试」「打开下载页」。
3. 校验通过改名为 `.exe`，写 `ClipLineData\update\update.bat`：

   ```bat
   @echo off
   :wait
   tasklist /FI "IMAGENAME eq ClipLine-GPUI.exe" | find /I "ClipLine-GPUI.exe" >nul && (
     ping -n 2 127.0.0.1 >nul & goto wait
   )
   move /y "ClipLine-GPUI.exe" "ClipLine-GPUI.exe.bak"
   move /y "ClipLineData\update\<下载落盘>.exe" "ClipLine-GPUI.exe"
   start "" "ClipLine-GPUI.exe"
   del "%~f0"
   ```

4. 点「重启并更新」：先 `hide_rope`、停监听线程、保存设置，再交给系统 PowerShell 等旧进程退出后 `[IO.File]::Replace`（实装口径，见 16.59；不落 `update.bat`，上面的批处理只是等价流程示意）并退出；下次启动就是新版。
5. 只读目录（U 盘写保护、装在 `Program Files`）：启动时预检 `exe_dir` 可写；不可写就把按钮换成「打开下载页」，不下载、不替换。
6. 回滚：旧 exe 留 `ClipLine-GPUI.exe.bak`；关于页「上次更新」行写清 `.bak` 位置。**不做自动回滚**（要 watchdog，超出本期）。
7. 安全边界：只连 `api.github.com`、`github.com`、`objects.githubusercontent.com` 三个域；拒绝 302 到别的域；只接受 HTTPS；不执行下载内容里的任何脚本（`update.bat` 由本项目生成）。
8. 隐私：请求只带 UA，不带机器码、使用统计、剪贴板内容；`never` 时零请求。

## 5. 关于页 UI（1:1 在 `settings.html`）

分区顺序（内容区 max_w 720，沿用设置窗口径）：

1. **版本卡**：62×62 纸卡 logo、`ClipLine`、版本徽标 `v0.1.0`（等宽）、`便携版`/`dev` 渠道签、一句话简介、构建 `2026-12-05 · 39d07c0` + 数据目录名；右侧「检查更新」主按钮与「上次检查：3 天前」。
2. **软件简介**：两行说明 + 四枚小胶囊（全程本地 / 便携免安装 / 零上传 / 开源 Apache-2.0）。
3. **版本更新**：右上「检查频率」四张木夹纸签（每天 / 每三天 / 每周 / 永不更新，24 高）；下方状态行（圆点颜色随状态）；下载时多一条 240×4 麻绳进度条 + `42% · 2.0 / 4.8 MB`；发现新版时展开「新版本卡」（版本、发布日期、大小、三条更新说明、`下载并更新 / 稍后 / 跳过此版本`、以及「保留 .bak / 数据不受影响」的小字）。
4. **数据与帮助**：数据目录（打开 / 复制路径）、日志（打开）、项目主页与问题反馈。
5. **开源与致谢**：Apache-2.0 一句 + 组件胶囊（GPUI / gpui-kit / SQLite / libwebp / rodio / serde）。
6. 页脚不参与「保存」：关于页所有按钮都是即时动作；设置窗底部「取消/保存」保持现状（保存只管别的页）。

状态机（6 态，稿里可逐一点）：

| 状态 | 圆点 | 主文案 | 副文案 | 额外 |
| --- | --- | --- | --- | --- |
| `idle` | 灰 | 还没检查过 · 点右侧「检查更新」 | 检查频率：每周 | — |
| `checking` | 琥珀 | 正在检查… | 正在访问 GitHub 公开的发布页 | 按钮置灰 |
| `latest` | 绿 | 已是最新 · v0.1.0 | 每周自动检查一次，只在发现新版本时提醒 | — |
| `available` | 红 | 发现新版本 v0.2.0 | 上次检查：刚刚 | 展开新版本卡 |
| `downloading` | 红 | 正在下载 v0.2.0 | 下载完先校验 SHA-256… | 进度条 + 取消 |
| `error` | 砖红 | 检查失败 · 网络不可用或 GitHub 暂不可达 | 下次自动重试，也可以稍后再点 | 重试 / 打开下载页 |

- 检查频率选「永不更新」时：状态固定成 `idle`，文案「更新检查已关闭（永不更新）」，副文案「需要时仍可手动检查；不会主动联网」。
- 无障碍：红点用 `title`/可读名「有新版本」；四张纸签 `aria-pressed`；进度条 `aria-valuenow`。

## 6. 逐条执行（出稿后再动手时照这个做）

1. 根 `Cargo.toml`：`[workspace.package] version` 保持唯一真源；`app/Cargo.toml` 的 `windows` features 加 `Win32_Networking_WinHttp`。
2. 新增 `app/src/version.rs`（§2.2），`main.rs` 加 `mod version;`；`build.rs` 注入 `CLIPLINE_BUILD_STAMP`。
3. `storage/mod.rs`：`Settings` 加 §3.1 三字段与默认值，补 serde 往返测试。
4. 新增 `app/src/platform/update.rs`：WinHTTP `get_json` / `download`（进度回调）/ `sha256_file` / `can_write(dir)` / `write_update_script`；纯函数拆成 `version::is_newer` 可测。
5. 新增 `app/src/shell/settings/pages/about.rs`：按 §5 渲染；状态用 `SettingsView` 里的 `Option<UpdateState>`；`settings/mod.rs` 的 `Page` 加 `About`（第 7 项），`window.rs` 侧栏补图标与文案，`i18n.rs` 补中英文。
6. 启动检查：`main.rs` 12s 后按 §3.2 起后台任务；`update_last_check` 只在真发请求后写。
7. `line/`：底栏齿轮加「有新版本」红点（读一个原子量，不查网络）。
8. `scripts/release.bat`：产物名与 `version.txt` 跟随 Cargo 版本；README 出包段同步。
9. 验：`build.bat check`、`build.bat test`；沙箱 `CLIPLINE_DATA_DIR` + 本地假 API（回放六种 JSON）走一遍六态；只读目录验退化；`rg` 查硬编码版本。

## 7. 验收清单

- [ ] 只改根 `Cargo.toml` 的版本：exe 属性页、日志首行、关于页、`dist` 产物名、`version.txt` 全部变成新版本。
- [ ] `rg "0\.[0-9]+\.[0-9]+" app/src scripts README.md` 只剩 0 处。
- [ ] 关于页：版本徽标、渠道、构建戳（日期+短哈希）正确；数据目录路径与真实目录一致。
- [ ] 四档检查频率即时保存并生效；「永不更新」后不再发任何请求（抓包确认）。
- [ ] 假 API 六种回放：idle / checking / latest / available / downloading / error 文案与按钮正确。
- [ ] 发现新版：只出两处红点，不弹纸票、不抢焦点；打开关于页红点消失。
- [ ] 跳过 v0.2.0 后不再提示；远端出现 v0.2.1 仍提示；「不再跳过」恢复。
- [ ] 下载进度与总大小正确；哈希不符会丢弃并给「重试 / 打开下载页」。
- [ ] 「重启并更新」：程序退出、exe 被替换、新版本自动启动，`.bak` 还在。
- [ ] 只读目录：按钮变「打开下载页」，不发生下载与替换。
- [ ] 断网 / 超时 / 非 200：状态 `error`，不弹任何提示，不写 `update_last_check` 以外的状态。
- [ ] 深色主题（石墨）下版本卡、纸签、进度绳、红点都读得清。

## 8. 禁止项（没批就不做）

- 禁止在 UI、脚本、README 里写死版本号；只能读 `version::VERSION` 或 Cargo 版本。
- 不自动下载、不自动安装、不静默替换（本期一律由点击触发）。
- 禁止把更新包放到非官方仓库域；禁止接受非 HTTPS 或跨域 302。
- 禁止跳过 SHA-256 校验（没有哈希的版本只能引导手动下载）。
- 禁止用通知纸票做更新提示（本期口径见 §3.4）。
- 禁止把「永不更新」做成仍会后台请求。
- 禁止在 `design/` 放 md。

## 9. 待确认（3 条）

1. 默认检查频率定为 **每周**（最省请求）；需要更勤时改默认 `daily`，字段与 UI 不变。
2. 发现新版**不弹纸票**，只两处红点；若需要「右下角弹一张更新票」，在通知页加一个「软件更新」类别再接纸票。
3. 更新包只接受单文件便携 `ClipLine-GPUI.exe`；以后要是出安装包（MSI/NSIS），再扩资产选择与静默升级。
