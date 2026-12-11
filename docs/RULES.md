# 硬规矩

> 本文件是强制约定的单一出处。每条约定对应一条可执行检查，改约定先改本文件，再改代码。
> 拆分过程与历史数据见 [MODULE_SPLIT.md](MODULE_SPLIT.md)，架构关系见 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 1. 发布说明

每次 GitHub Release 正文按固定四节书写，顺序不变：

1. `## 新增`
2. `## 变更`
3. `## 修复`
4. `## 已知限制`

规则：

- 正文开头写清提交区间、条数与基线版本，例如「自 v0.2.0（`8a5f59a`）以来共 39 条提交」。
- 某一节没有内容时写明原因，保留小节标题。修复为空写「本版没有可见缺陷的修复条目」，并说明该区间的提交构成。
- 只写可观察的行为与可核验的数值。推测、未验证项要标注，不把未做的写成已做。
- 正文必须含 `SHA256: <hex>` 一行，值与上传的 exe 一致。
- 资产固定两个：`ClipLine-GPUI.exe` 与 `ClipLine-GPUI.exe.sha256`。
- tag 为 `v<版本>` 注释标签，指向发布提交。
- 发布完成后从 Release 页面下载 exe 重新回算 sha256，与正文一致才算完成。仅比对本地文件不成立。

检查四节是否齐全：

```bash
TOKEN=$(cat "C:/Users/Admin/AppData/Roaming/OpenBot/provider-state/github/token")
curl -sS -H "Authorization: Bearer $TOKEN" \
  "https://api.github.com/repos/cypressch/clipline-gpui/releases/tags/v0.3.0" \
  | node -e "const d=JSON.parse(require('fs').readFileSync(0,'utf8'));for(const s of ['## 新增','## 变更','## 修复','## 已知限制'])console.log((d.body||'').includes(s)?'ok '+s:'缺 '+s);console.log(/^SHA256: /m.test(d.body||'')?'ok SHA256':'缺 SHA256')"
```

v0.3.0 实测：四节齐全，`SHA256` 行在场，资产 46,609,408 字节与 66 字节，下载回算一致。

## 2. 模块拆分

工作区固定为 **10 个库加 1 个二进制**，根 `Cargo.toml` 的成员为 `["app", "crates/*"]`。库为 `clip-core`、`clip-store`、`sync`、`clip-win`、`migrate`、`ui-kit`、`ui-card`、`ui-overlay`、`ui-rope`、`ui-settings`。

| 约定 | 检查命令 | 现行实测 |
|---|---|---|
| 单个 Rust 文件不超过 1000 行 | `find crates app -name '*.rs' \| xargs wc -l \| awk '$1>1000 && $2!="total"'` | 0 个；最长 996 行（`crates/ui-rope/src/render/cards.rs`） |
| 通用表 SQL 只在 `clip-store` | `grep -rn "FROM item\|INTO item\|UPDATE item\|FROM asset\|INTO asset" crates/sync/src crates/clip-win/src --include=*.rs \| awk -F: '{print $1}' \| sort \| uniq -c` | 生产代码 0 处。命中 173 行，全部在 `db/sync/**/tests*.rs` 与 `sync_lan_service/transfer.rs` 第 518 行起的 `#[cfg(test)]` 模块内，属测试夹具 |
| 同步表读写随 `sync` | 同步表建表与触发器在 `clip-store/src/db/sync.sql`，读写与入站裁决在 `sync` | 符合 |
| `app` 不直连数据库 | `grep -rn "rusqlite" app/src --include=*.rs \| wc -l` | 0 |
| `sync` 不依赖界面库 | `cargo tree -p sync \| grep -c ui-overlay` | 0 |
| `clip-store` 不依赖 `ui-kit` | `cargo tree -p clip-store \| grep -c ui-kit` | 0 |
| `ui-kit` 源码不直接使用 Win32 | `grep -rn "windows::" crates/ui-kit/src --include=*.rs \| wc -l` | 0；GPUI 依赖树可间接引入 `windows`，不视为违规 |
| 界面库不反向依赖 `ui-rope` | `cargo tree -p ui-card \| grep -c ui-rope` | 0；`ui-overlay`、`ui-settings` 同 |
| `ui-settings` 不依赖 `ui-overlay` | `cargo tree -p ui-settings \| grep -c ui-overlay` | 0 |
| 界面文案只在词表 | `grep -c '":' crates/ui-kit/src/i18n/zh-CN.json` 与 `en-US.json` 相等 | 各 757 键，`build.rs` 校验键集合一致 |

补充口径：

- `clip-win` 可依赖 `clip-store`，不依赖 `sync` 与界面库。`migrate` 不依赖 `clip-win`。
- `ui-*` 可单向依赖 `clip-win`，`ui-kit` 是例外，保持无直接 Win32 依赖。
- 接收侧对通用表的写入经 `clip-store` 的 `records::*` 完成，`sync` 只调用函数。
- 新增依赖前先核上表，跨层调用改为在 `clip-store` 加函数，不在调用方写 SQL。
- 超过 1000 行先按职责拆分再落功能，不为过线而合并文件或放宽上限。

## 3. 改动后的固定动作

- 编译只走 `scripts\build.bat check` 与 `scripts\build.bat test`，不用裸 `cargo` 命令替代。
- 提交前跑 `git diff --check`，一条提交只做一件事。
- 出包前执行 `taskkill /F /IM clipline-gpui.exe`，再走 `scripts\release.bat`。
- 推送 `github.com` 需带 `-c http.proxy=http://127.0.0.1:7890`；`api.github.com` 与 `uploads.github.com` 直连不带代理。
