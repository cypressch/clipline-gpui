# 置顶功能：独立关联表、置顶区、折叠堆叠卡、两个复制开关（方案）

> **状态：已开发并验收（2026-12-04）。** 本文是当时只出方案与设计稿的交付物，现在功能已落地（16.49–16.51），实机验收已过；1:1 造型与交互演示见 `design/clipline-rope/top-pin.html`。
> 本文数值都是按当前代码量的（不是按旧稿），量到的地方标了文件与行号。

## 0. 目标一句话

给卡片加「置顶」这一种轻量状态：置顶卡永远排在绳的最前面（多张按置顶先后），左上角一个胶囊统一折叠/展开，折叠时收成一张有专属叠法的封套卡；设置里给「复制后放前排」「复制后跳过去」两个开关。

## 1. 现状与假设

### 1.1 命名冲突（必须先解决）

`item.pinned` 已经是**收藏**（`schema.sql` 的 `pinned INTEGER`、`ClipItem.pinned`、菜单「收藏/取消收藏」、卡片右下角 ★）。本次「置顶」另起一套命名，避免把收藏改坏：

| 概念 | 数据 | 代码 | 界面 |
| --- | --- | --- | --- |
| 收藏（现状） | `item.pinned` | `pinned` / `toggle_pin` | 收藏 / 取消收藏 |
| 置顶（本次） | `item_top.topped_at` | `topped_at` / `toggle_top` | 置顶 / 取消置顶 |

### 1.2 已核到的现状

- 表结构 7 张（item / item_image / item_file / item_note / category / asset / source_app），一律不建外键、侧表 `WITHOUT ROWID`、`uid` 是同步标识（`app/src/storage/db/schema.sql`）；`SCHEMA_VERSION = 4`（`db/mod.rs:35`），建表每次启动 `CREATE TABLE IF NOT EXISTS` 执行，加新表不用写数据迁移。
- 列表装载 `load_items_in` 用 `ORDER BY ts DESC, id DESC`（`db/item.rs:133`），内存 `store()` 顺序 = 这条 SQL 的顺序，渲染直接按数组顺序摆卡（`render.rs:155`）。
- 去重：`find_duplicate(kind, text)` 返回 `(id, pinned)`（`db/item.rs:312`），`push_item` 删旧行、继承收藏与粘贴次数、新行 `list.insert(0, item)`（`clipboard/mod.rs:391`、`:436`）。
- 保留期与上限：`prune` / `trim` 都排除 `pinned = 0` 之外的收藏卡（`db/item.rs:399`、`:420`）；`max_items = 0` 与 `retention_days = 0` 都是「不限制」。
- 卡片 180×204 r10，节距 `PITCH = 200`（`wind.rs:26`）；一屏张数 `max_cards = floor(stage_w / 200)`，上限 14（`render.rs:200`）；分页位移 `scroll_target = page * page_size * PITCH`（`render.rs:524`），平滑翻页 0.22s ease-out（`mod.rs:582`）。
- 四角按钮只在 `hovered == Some(id)` 时画：左上 ⌕ 预览、左下 ✎ 编辑（仅文字/链接/颜色）、右上 ✕ 删除、右下 ★ 收藏，都是 24×24 白色圆钮，内缩 4px（`render.rs:702-830`）；收藏激活后不悬停也有 22×22 常驻星（`cards.rs:271`）。来源徽标在左下 `left 10 / bottom 7`、最宽 104（`cards.rs:334`）。
- 右键菜单 196 宽、行高 32、虚线分隔 11、上下内边距 6（`menu.rs:11-19`），菜单高度按行数算（`menu.rs:214`）；置顶功能要插在第 3 行「收藏」下面（`menu.rs:126`）。
- 今日牌居中于屏幕 `top 20 / h 31`，牌底 51（`fold.rs:38-50`）；多选吊牌在卡外右上（`left 136 / top −30`，`render.rs:1272`）；右侧时间札右对齐、右缘 13（`fold.rs:145`）。**左上角（x 12~360，y 14~38）目前是空的**，折叠按钮放这里不与任何元素相撞。
- 窗口是整屏宽 × 427 高透明覆盖窗（`main.rs:35-63`）。
- 设置「剪贴板」页现在 4 行：滚动方式 / 显示来源 / 图片压缩 / 存量重压（`shell/settings/pages/clipboard.rs:11-40`）；设置行支持「被总闸旁路」的灰化款 `row_desc_with_hint(..., dimmed)`（`settings/widgets.rs:44`）。

### 1.3 验证情况

- 堆叠、折叠、复制后同页与跨页跳转、靠窗口下沿的菜单翻转：2026-12-04 实机验收通过（16.49）。
- 角标让位与左上胶囊滑排（仅置顶/同时收藏两种角标、键帽滑开与悬停提示、减少动效）：2026-12-05 复验通过（16.54）。
- 今日牌/时间札只显示文案、条数只在底栏：实测确认，不重复计数。

## 2. 交互口径（决定）

1. **置顶区永远在最前**：多条按 `topped_at` **升序**（先置顶的在前，即「先来后到」）；新置顶的排在置顶区末尾，不会插到最前。
2. **置顶区不受日期分段约束**：开着「按日期」时，置顶卡仍然常驻第一排；日期札的数字与今日牌都**不含**置顶卡（避免同一张卡数两次），底栏「共 N 条」**含**置顶卡（它是当前真正能看到的卡数）。
3. **置顶卡只受类型 / 分类 / 搜索 / 只看收藏四个筛选约束**：筛选掉了就不显示，也不计入左上角按钮的数字。
4. **置顶卡不参与保留期与上限淘汰**（与收藏同口径），要删得先取消置顶或手动删。
5. **折叠/展开记在设置里**，默认展开：手动收起后写 `settings.top_collapsed`，收起绳子再呼出、重启都保持；复制定位造成的临时展开不覆盖这个偏好（16.55 改为持久化，原稿写的是会话状态）。
6. **折叠时占 1 格**：置顶区换成一张封套卡摆在第 1 格，这一页剩下的格位由后面的普通卡补上；置顶卡不占格。
7. **复制后放前排（开关 A）**：只针对「从晾衣绳里再次复制」的卡（单击/回车/右键复制/多选复制）——开了就把它当成刚剪进来的一次（`ts = now`）并重排到置顶区之后第一位；关掉就留在原位，只加粘贴次数。外部新复制的内容本来就是最新的，开关 A 不会改变它的位置。
8. **复制后跳过去（开关 B）**：只有 A 开着才有意义，A 关时整行灰掉、点击无效（复用现有 `dimmed` 款）。默认两个都关。
9. **置顶卡复制后不离开置顶区**：命中第 7 条的置顶卡只刷新 `ts`，位置仍由 `topped_at` 决定。

> 第 7 条是本次唯一的语义分叉：若主人要的是「外部新复制的卡也强制压到置顶后面并同步跳到它」，那与默认行为一致、不需要开关；所以我按「历史卡再复制要不要搬家」来定义 A。**如果不对，说一声，我改这一条即可，其余不受影响。**

## 3. 数据层

### 3.1 新表（`app/src/storage/db/schema.sql`）

```sql
-- 置顶：一张卡最多一行；不在 item 上加列，置顶是少数派状态，不值得占热行宽度
CREATE TABLE IF NOT EXISTS item_top (
  item_uid   TEXT PRIMARY KEY,              -- → item.uid；一卡一行
  topped_at  INTEGER NOT NULL,              -- 置顶时刻（Unix 毫秒），先来后到的排序键
  updated_at INTEGER NOT NULL,              -- 最后修改时间
  rev        INTEGER NOT NULL DEFAULT 1,    -- 本地修订号，同步用
  deleted_at INTEGER                        -- 预留墓碑列（当前删除走硬删，与 item_file/item_note 一致）
) WITHOUT ROWID;

-- @indexes
CREATE INDEX IF NOT EXISTS idx_item_top_order ON item_top(topped_at ASC) WHERE deleted_at IS NULL;
```

- `SCHEMA_VERSION` 4 → 5（只改常量，不做数据迁移）；老库靠 `CREATE TABLE IF NOT EXISTS` 自动长出这张表，`upgrade()` 不用加分支。
- 删卡必须同事务删 `item_top`（改 `delete_ids`，`db/item.rs:326`），否则留孤儿行；`sweep_orphans` 不碰它（无资源引用）。
- 单条置顶时间戳就是排序键，`ON CONFLICT(item_uid) DO UPDATE SET topped_at = excluded.topped_at` 保证重复置顶不叠加行。

### 3.2 装载与排序（唯一口径）

`load_items_in` 改成：

```sql
SELECT i.id, i.uid, i.kind, i.preview, i.ts, i.pinned, i.paste_count, i.last_pasted_at,
       i.source_app_id, i.content_hash, i.category_id, t.topped_at
FROM item i
LEFT JOIN item_top t ON t.item_uid = i.uid AND t.deleted_at IS NULL
WHERE i.deleted_at IS NULL
ORDER BY (t.topped_at IS NULL), t.topped_at ASC, i.ts DESC, i.id DESC
```

内存侧用一个**同口径**比较器（`clipboard::sort_items`），所有改动列表的地方（置顶/取消置顶/复制搬家/载入）都调它，避免 SQL 与内存两套顺序：

```rust
// (topped_at.is_none(), topped_at.unwrap_or(0), -ts, -id)
```

不去动 `idx_item_live`（搜索、trim、prune 都用它，`(pinned DESC, ts DESC)` 不变）。

### 3.3 数据层新方法（`db/item.rs`）

| 方法 | 作用 |
| --- | --- |
| `set_topped(&mut self, ids: &[u64], topped: bool)` | 置顶：`INSERT ... ON CONFLICT DO UPDATE`，`topped_at = now`；取消：`DELETE FROM item_top WHERE item_uid = ...` |
| `topped_count(&self) -> usize` | 左上角按钮数字（叠加当前筛选由界面层算） |
| `find_duplicate` 返回 `(id, pinned, topped_at)` | 去重换行时把置顶状态带过去（否则同一内容复制一次就掉出置顶区） |
| `delete_ids` 加一行 `DELETE FROM item_top` | 同事务清侧表 |
| `prune` / `trim` 加 `AND NOT EXISTS (SELECT 1 FROM item_top t WHERE t.item_uid = item.uid AND t.deleted_at IS NULL)` | 置顶卡不淘汰 |
| `replace_all` 搬 `item_top` | **整理/撤销会清空重插 id**，必须按 uid 重建置顶行，否则整理一次就全丢置顶 |

### 3.4 模型（`storage/model.rs`）

`ClipItem` 加 `#[serde(default)] pub topped_at: Option<i64>`，附 `pub fn is_topped(&self) -> bool`。旧 JSON 导入、迁移窗、`replace_all` 的临时项都按未置顶处理（默认 None）。

### 3.5 数据层测试（`db/item.rs` 的 `mod tests`）

1. `set_topped` 后 `load_items` 顺序 = 置顶升序 + 其余 `ts` 降序。
2. 重复置顶只更新 `topped_at`，表里仍 1 行。
3. `trim` / `prune` 不删置顶卡（与 `trim_keeps_pinned` 同构）。
4. `delete_ids` 之后 `item_top` 无残留。
5. `replace_all` 保留置顶（按 uid 重建）。
6. `find_duplicate` 返回 topped_at，去重重插后仍置顶。

## 4. 业务层（`clipboard/mod.rs`）

- `toggle_top(id) -> bool`：写库 → 改内存 → `sort_items(&mut list)` → 结果票据（`nt_topped` / `nt_untopped`）。
- `set_topped_many(ids, true)`：多选批量（可选入口）。
- `promote_to_front(id) -> Option<usize>`：只在 A 开时由 `copy_item` 调；把 `ts` 改成 now、库里 `UPDATE item SET ts`、内存重排，返回新下标（给跳转用）。
- `push_item`：去重分支带上 `topped_at`；新卡插入位置从 `list.insert(0, ...)` 改成「插到最后一个置顶卡之后」（`let at = list.iter().take_while(|i| i.topped_at.is_some()).count();`）。
- `notify` 文案 key：`nt_topped` / `nt_untopped` / `nt_top_all_off`。

## 5. 界面（`line/`）

### 5.1 可见列表与分页

`render.rs` 组 `visible_items` 时：

```
置顶卡（过筛选）           → 直接进 visible_items（不看日期段、不计 date 计数）
其余卡                     → 原来的日期段判断
折叠时：置顶区 1..n 换成一张合成项（Synthetic::TopStack）占 1 格
```

- `rows_total` 自然含置顶卡（底栏口径不用改）；`range_counts` 只数非置顶卡。
- 翻页、`scroll_target`、`max_cards` 全沿用；折叠后页数会变少，`page` 越界沿用现有 `self.page.min(pages-1)` 回夹。
- 切换/取消折叠时 `page = 0`、`scroll_target = 0`，与切日期段一致。

### 5.2 左上角胶囊按钮（新）

| 项 | 值 |
| --- | --- |
| 位置 | `top 14`，高 24，圆角 999；`left 12`，最宽 116px；有可见置顶时多选在 `left 132`，没有时滑回 `left 12`；展开/收起跟随多选，间距 4px |
| 底 | `rgba(255,255,255,.92)` + `shadow_sm`，悬停 `#FBE9E6` 底 + 琥珀字 |
| 内容 | 12×12 自绘图钉（琥珀 `#C08A2E`）+ 8 + `已置顶 N` 11px + 6 + 1×12 竖线 + 6 + `收起 ▴` / `展开 ▾` 11px |
| 出现条件 | 当前筛选下置顶卡 ≥ 1；0 张整颗不画（不留死控件） |
| 宽度兜底 | 与今日牌 `board_left` 间距 < 8 时收成「图钉 + N」（≤ 76 宽）；`compact` 判据为 `board_left < 132` |
| 点击 | 切 `top_collapsed`；右键无菜单；悬停 300ms 出提示「折叠/展开所有置顶」 |

### 5.3 卡片上的置顶按钮（悬停四角组）

- 悬停位置：**收藏左边** `right 32 / bottom 4`，24×24 圆钮。仅置顶未收藏时，非悬停图钉占 `right 4 / bottom 4`，悬停向左滑开、移出滑回；已收藏则一直靠左。
- 激活态：琥珀实底 `#C08A2E` + 白针。
- 常驻（激活后不悬停也显示）：22×22 琥珀圆标 `right 30 / bottom 5`（与悬停按钮同中心，差 1px 不跳），**放在收藏红星左侧**，两颗徽标 `4` 间距；来源徽标最宽到 x 114，置顶常驻徽标左缘 x 124，留 10px。
- 置顶卡左缘加 `3px` 琥珀竖条（`left 0 / top 12 / h 180`，r 2），静止与悬停都画——比单靠徽标更好扫。
- 置顶按钮不触发卡片复制（沿用四角按钮的 `skip_card_click` 手法）。

### 5.4 右键菜单

在第 3 行「收藏 / 取消收藏」下面插一行「置顶 / 取消置顶」（`MenuAction::Top`，字形用自绘图钉的静态替代 `⇧`，红字规则不适用）。菜单从 7 行变 8 行（有备注的 8 → 9），高度 247 → 279 / 311。`place()` 的翻转与 `clamp` 不用改，但要实机看 427 高窗口里靠下的卡。

### 5.5 折叠后的堆叠封套卡（核心造型）

不是「再画一张幽灵纸」：现有三套叠法都只露纸边，封套卡是**唯一带内容清单的叠法**，一眼能分清。

| 叠法 | 层叠方向 | 露出的东西 | 现有/新增 |
| --- | --- | --- | --- |
| 多选/多文件卡 | 右下 `(+9,+8)` `(+5,+4)` | 两张棕灰幽灵纸 + 卡外红吊牌「＋N」 | 现有（`render.rs:1161`） |
| 文件夹卡 | 无叠 | 单卡牛皮文件夹图标 44×54 | 现有 |
| 日期时间札 | 右上 `(+5,−4)` `(+9,−8)` | 顶部段色带 + 日期范围 + 条数 + 捆绳 | 现有（`date-fold.html`） |
| **置顶封套（新）** | **正下 `(+3,+3)` `(+6,+6)`** | 两层琥珀纸边 + 顶部居中夹子和 36px 琥珀标题条 + 4 行内容清单 + 右上计数胶囊 + 左缘 3px 琥珀条 | 新增 |

封套卡 1:1 结构（180×204 r10）：

- 底层 `#EAD7B4` 全尺寸 `+6,+6`；中层 `#F5E8CE` `+3,+3`；面层白 `#FFFFFF`。
- 封套复用晾衣绳夹子，沿 180px 纸面居中，画在裁切纸面外。沿用卡片和夹子整体下移 3px、夹子相对纸顶上提 1px 的挂点；绳线在上移 5px 后再上移 3px，静止挂点处绳线下缘与纸顶留 7px。
- 顶部 36px 标题条：`#FDF3E3`，上留 16px 给夹子，左 8 起 12×12 图钉 + 6 + `置顶 · 5 张`（11px / `#8A6118`）。
- 清单 4 行（每行 30 高，行间 1px `#F1EAE1`）：`类型图标 14` + `8` + 一行 10.5px 摘要（文字取 `preview` 前 16 字；图片写「图片」、文件写首个文件名、文件夹写文件夹名、颜色写色值、链接写域名）。第 5 行起折叠成 `还有 3 张`。
- 底部 22px：`展开全部 ⌄`（11px 琥珀）+ 右侧 `⌘·右键` 提示不给（保持简洁）。
- 右上角计数胶囊：`right 6 / top 6`，h 18 / px 6 / r 999 / `#C08A2E` / 白字 11px `5`。
- 交互：点卡片任意空白 = 展开；右下角悬停出「展开」圆钮（与收藏同位，图标 `▾`）；右键 = 两行菜单「展开全部置顶」「取消全部置顶」（红字，执行后出一张结果票「已取消 N 张置顶」，不做撤销——置顶是轻量状态，可逐张恢复）。
- 卡片**不是**一条剪贴板记录：不响应单击复制、不参与双击编辑、不显示编号徽标与来源徽标。

### 5.6 动效

| 场景 | 做法 | 参数 |
| --- | --- | --- |
| 折叠 | 置顶卡逐张上收淡出（写 top / opacity），再淡入封套卡 | 单卡 0.14s，从右往左错开 22ms；封套淡入 0.10s |
| 展开 | 封套留原位，卡片从封套左侧 18px 处淡入落位 | 单卡 0.18s ease-out，错开 26ms |
| 当前页跳转 | 目标卡抬 6px 落定 + 琥珀光环 | 落定 140ms；光环 spread 2→10、alpha .35→0、520ms |
| 跨页跳转 | 先走整排缓动翻页（比普通翻页长 20ms），到位后目标卡落绳 + 光环 | 滚动 240ms ease-out；落绳 −8→0 160ms；光环同上 |
| 新置顶卡落绳 | 复用现有 `drop_in`（−36→0 / 0.22s），落定后补一圈琥珀光环 | 0.22s + 520ms |
| 减少动效 | 全部不做位移：折叠/展开直接切换 + 200ms 淡入；跳转只给 2px 琥珀描边 420ms | — |

实现落点：`jolt.rs` 的 B 段可用「单卡位移」，光环另开 `flash: Option<(u64, Instant)>` 写进 `LineView`，渲染时按 `elapsed` 算 spread/alpha，结束即清零（保持静态零重绘）。跨页跳转复用 `advance_scroll`，只把 `scroll_duration` 由 0.22 提到 0.24 的分支加在跳转路径上。

## 6. 设置：剪贴板页两行

| 行 | 控件 | 说明文案 |
| --- | --- | --- |
| 复制后放到前排 | 开关，默认关 | 从晾衣绳里再次复制某张卡时，把它挪到置顶区后面的第一位；关掉就留在原位。 |
| 复制后跳到卡片 | 开关，默认关；上一项关时整行 0.5 透明度且不响应 | 复制后自动翻到那张卡并高亮；要靠上一项打开才生效。 |

字段：`copy_to_front: bool`、`copy_jump: bool`（都 `#[serde(default)]`，旧 settings.json 回落 false）。第二行用 `row_desc_with_hint(label, Some("需先开启上一项"), desc, switch, dimmed)`，与「偶发阵风」同一套灰化手法。

## 7. 文案（`shell/i18n.rs`）

| key | 中 | 英 |
| --- | --- | --- |
| `top` | 置顶 | Keep on top |
| `untop` | 取消置顶 | Remove from top |
| `topped_count` | 已置顶 {n} | {n} on top |
| `top_collapse` | 收起 | Collapse |
| `top_expand` | 展开 | Expand |
| `top_stack_title` | 置顶 · {n} 张 | {n} on top |
| `top_expand_all` | 展开全部置顶 | Expand all |
| `top_clear_all` | 取消全部置顶 | Remove all |
| `top_stack_more` | 还有 {n} 张 | {n} more |
| `copy_to_front` | 复制后放到前排 | Move to front after copy |
| `copy_jump` | 复制后跳到卡片 | Jump to the card after copy |
| `copy_jump_need_prev` | 需先开启上一项 | Turn on the row above first |
| `nt_topped` | 已置顶 {n} 张 | Pinned {n} to top |
| `nt_untopped` | 已取消置顶 | Removed from top |
| `nt_top_all_off` | 已取消 {n} 张置顶 | Removed {n} from top |

## 8. 执行步骤（照这个顺序做，一步一验）

1. **建表 + 版本号**：改 `schema.sql`（加 `item_top` 与索引）、`db/mod.rs` 的 `SCHEMA_VERSION = 5`；跑 `scripts\build.bat check`，用 `CLIPLINE_DATA_DIR` 指到沙箱启动一次，确认新库里 `item_top` 与 `idx_item_top_order` 都在（`sqlite3 .schema item_top`）。
2. **模型 + 装载**：`model.rs` 加 `topped_at`；`db/item.rs` 改 `load_items_in` 的 SQL 与行解析；加 `set_topped` / `topped_count`、`delete_ids` 清侧表、`prune`/`trim` 排除置顶、`replace_all` 搬置顶、`find_duplicate` 带 `topped_at`。补 6 条测试（§3.5），`build.bat test` 全绿。
3. **业务层**：`clipboard/mod.rs` 加 `sort_items` / `toggle_top` / `set_topped_many` / `promote_to_front`，改 `push_item` 的插入位置与去重携带；补内存顺序测试（置顶在前、升序、ts 降序）。
4. **四角与徽标**：`render.rs` 四角组加置顶按钮（`right 32 / bottom 4`），`cards.rs` 加常驻徽标（`right 30 / bottom 5`）与左缘 3px 琥珀条；自绘图钉 helper 放 `render.rs`（canvas 路径，不依赖字体）。验：悬停出两颗钮、取消悬停后激活态仍留徽标、点钮不触发复制。
5. **排序 + 日期段 + 折叠状态**：`render.rs` 组可见列表时把置顶卡前置且跳过日期段，`range_counts` 只数非置顶；`mod.rs` 加 `top_collapsed` 与 `toggle_top_collapse()`；折叠时把置顶区换成合成项。验：开「按日期」后置顶卡仍在第一排、时间札数字不变、底栏总数含置顶。
6. **左上角胶囊**：`render.rs` 画按钮（几何见 §5.2），点按切折叠、0 张不画、与今日牌挤压时收窄。
7. **封套卡**：新增合成项渲染（§5.5 全部尺寸），点卡展开、右键两行菜单、`top_clear_all` 走批量取消。
8. **右键菜单**：`menu.rs` 插「置顶 / 取消置顶」行 + `MenuAction::Top` 分支；验菜单高度（8 行 279）与 `place()` 翻转。
9. **两个开关**：`storage/mod.rs` 两字段、`settings/pages/clipboard.rs` 两行（第二行灰化）、`i18n.rs` 文案；`copy_item` 里接 `promote_to_front` 与跳转。
10. **跳转动效**：`mod.rs` 加 `flash` 与 `jump_to(id)`（算页 → 走滚动 → 落绳 → 光环），`reduced_motion` 分支；`jolt.rs` 只复用 B 段，不改参数。
11. **docs 同步**：`ARCHITECTURE.md`（数据层新表与排序口径）、`IMPLEMENTATION.md` 16.49、`STORAGE_SQLITE.md`（DDL + 排序）、`BACKLOG.md`、`README.md`（用户可见行为）。
12. **出包前**：`taskkill /F /IM clipline-gpui.exe`，跑 `build.bat test`，干净 worktree 复跑，实机过 §9。

## 9. 验收清单

> 2026-12-04（16.49）与 2026-12-05（16.54）我实机走过界面全部项，数据层由自动测试覆盖，下面全部通过。

数据层（自动测试可覆盖）：

- [x] 置顶顺序 = 先来后到（早置顶在前），取消再置顶排到末尾。
- [x] 同一内容复制一次，置顶状态不丢（去重要带过去）。
- [x] 上限/保留期清理不动置顶卡；删卡不留 `item_top` 行。
- [x] 整理（合并）与撤销之后置顶还在。

界面（实机）：

- [x] 左上角胶囊：0 张不出现；3 张显示「已置顶 3」；点一下收成封套卡并停在第 1 格；再点展开回原样。
- [x] 折叠后页数变少、后面的卡补进第 1 页，底栏总数不变。
- [x] 开「按日期」时置顶卡仍在第一排；时间札三个数字不含置顶卡。
- [x] 卡片悬停右下两颗钮（置顶在收藏左）；置顶后不悬停也有琥珀徽标 + 左缘竖条。
- [x] 右键菜单出现「置顶 / 取消置顶」，位置在「收藏」下面；427 高窗口里靠下卡片的菜单不越界。
- [x] 封套卡内容清单 4 行准确，混合类型（图片/文件/文件夹/文字）图标可辨；点卡展开。
- [x] 设置里 A 开 B 关时 B 是灰的、点不动；A 开后 B 可点。
- [x] A 开 + 从第 2 页再复制第 5 张：卡片搬到第 1 页置顶区之后；B 开时跨页缓动 + 落绳 + 光环。
- [x] A 开 + 在当前页复制：不翻页，只有落定 + 光环。
- [x] 「减少动效」开：折叠/展开直接切换、跳转只描边，无位移。
- [x] 静态零重绘：所有动效结束后不再预约帧（连续呼出/收起观察 CPU）。

## 10. 禁止项（主人没批）

- 禁止改 `item.pinned`（收藏）的语义与界面；禁止把收藏数据当置顶迁过去。
- 禁止动 `idx_item_live`、搜索 SQL、图片压缩与通知链路。
- 禁止给 `item` 主表加置顶列（本次明确要求独立关联表）。
- 禁止在本次提交任何产品代码改动、禁止 commit / push / 切分支。
- 禁止把置顶做成「拖动排序」（本次只要先来后到，拖拽排序留 BACKLOG）。
- 禁止在 `design/` 放截图或外部资源；背景纯 CSS。

## 11. 交付物

| 文件 | 内容 |
| --- | --- |
| `docs/design/top-pin.md` | 本文：口径、数据层、界面几何、动效参数、步骤与验收 |
| `design/clipline-rope/top-pin.html` | 1:1 设计稿：绳上置顶区与折叠按钮、封套卡与五种叠法对照、卡片四角与常驻徽标、右键菜单、设置两行（含灰化）、跳转动效分帧 |
| `docs/design/README.md` | 方案文档索引（设计稿本体的索引） |

评审要点按「屏幕 / 任务 / 来源」三段写在 `top-pin.html` 顶部；改稿只动 `design/`（只放 .html/.css，md 一律在 `docs/`）。

## 12. 待主人确认（1 条）

第 2 节第 7 条：「复制后放到前排」只作用于**从晾衣绳里再次复制**的卡（外部新复制的内容本来就在前排）。如果主人要的是别种口径（比如关掉时连新复制的内容也不许插到最前），说一声我改这一条。
