//! 「添加到分类」弹窗：列出全部分类 + 「无分类」（取消归类）+ 「＋ 新建分类」入口。
//!
//! 为什么单开一个文件：它是右键菜单的下一层浮层，有自己的命中范围、自己的 Esc/点外关闭、
//! 自己的归类语义（含「取消分类」）。塞进 `category.rs`（1500+ 行）或 `render.rs`
//! （2300+ 行）都只会让那两份更重。

use std::time::Instant;

use gpui_kit::*;

use crate::clipboard;
use crate::line::menu;
use crate::shell::app_state;
use crate::shell::i18n::{t, Lang};
use crate::shell::theme::{with_alpha, Palette};

use super::{fs, rs, LineView};

/// 弹窗宽：跟右键菜单同宽，读起来像「从菜单里长出来的一层」。
const W: f32 = 196.0;
/// 行高与内边距。
const ROW_H: f32 = 30.0;
const PAD: f32 = 6.0;
/// 翻页条行高（只有真需要翻页时才画，不占平时的高度）。
const PAGE_H: f32 = 22.0;
/// 每页最少给几行：窗口再矮也得看得出这一页有什么。
const MIN_ROWS: usize = 3;
/// 弹窗上下各留 8（跟 `menu::place` 的边距一致），面板不许顶到窗口边。
const EDGE: f32 = 16.0;
/// 不属于分类行的固定高度：上下内边距 + 「无分类」一行 + 底部「＋ 新建分类」一行 + 它上面那 6 间距。
const CHROME: f32 = PAD * 2.0 + ROW_H * 2.0 + PAD;
/// 翻页条占的高度（条本身 + 上间距），只有真翻页时才加。
const PAGE_BAR: f32 = PAGE_H + 4.0;

/// 一屏能放几行分类：按窗口高度算，**不写死**。
///
/// 写死过一次 10 行，150% 缩放下窗口只有 290 逻辑高，面板下沿直接被窗口裁掉 ——
/// 用户看到的就是「分类超过 10 个之后没有滚动」。返回（不翻页能放几行、翻页时每页几行）。
pub(super) fn rows_that_fit(avail_h: f32) -> (usize, usize) {
    let plain = ((avail_h - EDGE - CHROME) / ROW_H).floor().max(0.0) as usize;
    let paged = ((avail_h - EDGE - CHROME - PAGE_BAR) / ROW_H).floor() as usize;
    (plain, paged.max(MIN_ROWS))
}

/// 翻页几何：返回（页首下标、末行下标不含、页数、当前页序号）。
///
/// `first` 先对齐到页首再夹进合法范围，外面不用自己判边界 —— 分类被删掉、
/// 页码越界、每页行数随窗口变化都会自然收敛。
pub(super) fn page_window(
    total: usize,
    first: usize,
    rows: usize,
) -> (usize, usize, usize, usize) {
    let rows = rows.max(1);
    let pages = total.div_ceil(rows).max(1);
    let last_page_first = (pages - 1) * rows;
    let first = ((first / rows) * rows).min(last_page_first);
    let end = (first + rows).min(total);
    (first, end, pages, first / rows)
}

/// 弹窗状态：目标卡片、出现位置、打开时刻（动效用）。
#[derive(Clone, Copy)]
pub(super) struct CatPick {
    /// 要归类的那张卡。
    pub item: u64,
    /// 出现位置（右键菜单原来那个光标点）。
    pub at: Point<Pixels>,
    /// 打开时刻。
    pub opened: Instant,
    /// 这一页从哪个分类下标开始（打开时是当前分类的下标，渲染时对齐到页首）。
    pub first: usize,
    /// 每页几行 —— 渲染时按窗口高度算出来写回，翻页要用同一个数。
    pub rows: usize,
}

impl LineView {
    /// 打开「添加到分类」弹窗。右键菜单那一下先收菜单，浮层永远只有一层。
    pub(crate) fn open_cat_pick(&mut self, item: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.batch_category = None;
        // 打开就直接翻到这张卡当前分类所在那一页，不然分类一多还得自己找那颗 ✓。
        let current = self
            .items
            .iter()
            .find(|candidate| candidate.id == item)
            .and_then(|candidate| candidate.category_id);
        let first = current
            .and_then(|id| self.categories.iter().position(|category| category.id == id))
            .unwrap_or(0);
        self.cat_pick = Some(CatPick {
            item,
            at,
            opened: Instant::now(),
            first,
            rows: 0,
        });
        self.cat_pick_bounds = None;
        self.menu = None;
        self.menu_bounds = None;
        cx.notify();
    }

    /// 关掉弹窗（Esc / 点外面 / 选完）。
    pub(crate) fn close_cat_pick(&mut self, cx: &mut Context<Self>) {
        self.batch_category = None;
        if self.cat_pick.is_none() && self.cat_pick_bounds.is_none() {
            return;
        }
        self.cat_pick = None;
        self.cat_pick_bounds = None;
        cx.notify();
    }

    /// 翻一页（只在分类超过一屏时才有那条翻页条）。
    ///
    /// 页码夹在合法范围内，越界就是不动 —— 边界判断只留在这里，渲染那边不重复一遍。
    pub(crate) fn turn_cat_pick_page(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(pick) = self.cat_pick.as_mut() else {
            return;
        };
        let rows = pick.rows.max(1);
        let (_, _, pages, page) = page_window(self.categories.len(), pick.first, rows);
        let next = (page as i32 + delta).clamp(0, pages as i32 - 1) as usize;
        if next == page {
            return;
        }
        pick.first = next * rows;
        cx.notify();
    }

    /// 选中一个分类：`None` = 取消分类。写库 + 同步内存 + 1.2s 提示 + 关弹窗。
    pub(crate) fn pick_category(
        &mut self,
        item_id: u64,
        category_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        let name = category_id.and_then(|id| {
            self.categories
                .iter()
                .find(|category| category.id == id)
                .map(|category| category.name.clone())
        });
        // 已经是这个分类就不重复写库（免得白涨一次 rev）。
        let ids: std::collections::HashSet<_> = self.batch_category.take().unwrap_or_else(|| vec![item_id]).into_iter().collect();
        let changed: Vec<_> = self.items.iter().filter(|item| ids.contains(&item.id) && item.category_id != category_id).map(|item| item.id).collect();
        if !changed.is_empty() {
            clipboard::assign_category(&changed, category_id);
            for item in self.items.iter_mut().filter(|item| ids.contains(&item.id)) {
                item.category_id = category_id;
            }
            self.category_counts = clipboard::category_counts();
        }
        let text = match (name, lang) {
            (Some(name), Lang::Zh) => format!("已归到「{name}」"),
            (Some(name), Lang::En) => format!("Filed to \"{name}\""),
            (None, Lang::Zh) => t(lang, "category_cleared").to_string(),
            (None, Lang::En) => t(lang, "category_cleared").to_string(),
        };
        self.cat_toast = Some((text, Instant::now()));
        self.cat_pick = None;
        self.cat_pick_bounds = None;
        // 1.2s 后自己散掉（与拖拽归类同一个提示条）。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.cat_toast.is_some() {
                    view.cat_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 画这一层。没有打开时返回 None。
    pub(super) fn render_cat_pick(
        &mut self,
        lang: Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pick = self.cat_pick?;
        // 目标卡片没了（被删/被清理）：这一层直接散掉，不要指着一张不存在的纸。
        let Some(item) = self.items.iter().find(|item| item.id == pick.item) else {
            self.cat_pick = None;
            self.cat_pick_bounds = None;
            return None;
        };
        let current = item.category_id;
        let total = self.categories.len();
        // 能放几行看窗口高度；放不下就翻页（滚轮在这扇窗收不到，见 rows_that_fit 的注释）。
        let (fit_plain, fit_paged) = rows_that_fit(height.as_f32());
        let paging = total > fit_plain;
        let rows = if paging { fit_paged } else { total.max(1) };
        let (first, end, pages, page) = page_window(total, pick.first, rows);
        if let Some(open) = self.cat_pick.as_mut() {
            open.rows = rows;
        }
        let categories: Vec<_> = self.categories[first..end].to_vec();
        // 行数：「无分类」+ 这一页的分类 + 底部「＋ 新建分类」；
        // 翻页时列表固定一屏高（末页剩下的位置留白，面板不会一页一个高矮）+ 一条翻页条。
        let body_rows = 1 + if paging { rows } else { categories.len() };
        let rows_h = body_rows as f32 * ROW_H + ROW_H + if paging { PAGE_BAR } else { 0.0 };
        let total_h = rows_h + PAD * 2.0;
        let pos = menu::place(pick.at, total_h, size(width, height));
        self.cat_pick_bounds = Some(Bounds {
            origin: pos,
            size: size(px(W), px(total_h)),
        });

        // 出现：落 10px + 90ms 淡入（与右键菜单同一套，不做花活）。
        let t_open = pick.opened.elapsed().as_secs_f32();
        let rise = 1.0 - (1.0 - (t_open / 0.12).clamp(0.0, 1.0)).powi(3);
        let alpha = (t_open / 0.09).clamp(0.0, 1.0);

        let mut panel = div()
            .absolute()
            .left(pos.x)
            .top(pos.y - px(10.0 * (1.0 - rise)))
            .w(px(W))
            .h(px(total_h))
            .py(px(PAD))
            .flex()
            .flex_col()
            .bg(palette.card)
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .shadow_lg()
            .opacity(alpha)
            // occlude 必须有：gpui 的 hit_test 不带 BlockMouse 时会把下层命中盒全收上来，
            // 缺了它点弹窗里的行时，背后那张卡也会收到按下（引发 pending_copy → 白复制一张）。
            .occlude()
            // 点弹窗内部不算点空白（否则一下就把绳子收了）。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, _cx| {
                    this.swallow_blank = true;
                }),
            );

        // ① 「无分类」：一行虚线色点，读作「把分类摘掉」。
        let none_selected = current.is_none();
        panel = panel.child(
            div()
                .id(ElementId::Name("cat-pick-none".into()))
                .h(px(ROW_H))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(move |s| s.bg(with_alpha(palette.accent, 20)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_category(pick.item, None, cx);
                }))
                .child(
                    // 空心小圆：跟分类色点同尺寸，但只有一圈边 —— 「这里没有颜色」。
                    div()
                        .w(px(10.))
                        .h(px(10.))
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.))
                        .border_1()
                        .border_color(with_alpha(palette.ink_soft, 140)),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(fs(12.))
                        .text_color(palette.ink)
                        .child(t(lang, "no_category")),
                )
                .child(if none_selected {
                    div()
                        .text_size(fs(12.))
                        .text_color(palette.accent)
                        .child("✓")
                        .into_any_element()
                } else {
                    div().into_any_element()
                }),
        );

        // ② 这一页的分类：色点 + 名字 + 当前那颗打勾。
        let mut list = div().flex().flex_col().w_full();
        if paging {
            list = list.h(px(rows as f32 * ROW_H)).overflow_hidden();
        }
        for category in categories {
            let id = category.id;
            let dot = rgb(crate::line::category::color_of(category.color));
            let selected = current == Some(id);
            let item_id = pick.item;
            list = list.child(
                div()
                    .id(ElementId::Name(format!("cat-pick-{id}").into()))
                    .h(px(ROW_H))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(with_alpha(palette.accent, 20)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_category(item_id, Some(id), cx);
                    }))
                    .child(
                        div()
                            .w(px(10.))
                            .h(px(10.))
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.))
                            .bg(dot),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(fs(12.))
                            .text_color(palette.ink)
                            .child(category.name.clone()),
                    )
                    .child(if selected {
                        div()
                            .text_size(fs(12.))
                            .text_color(palette.accent)
                            .child("✓")
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    }),
            );
        }
        panel = panel.child(list);

        // ②·5 翻页条：0 / 1 / 2 … 只在放不下的时候出现，平时不占高度。
        if paging {
            let mut prev = div()
                .id(ElementId::Name("cat-pick-prev".into()))
                .w(px(26.))
                .h(px(PAGE_H))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(fs(13.))
                        .text_color(palette.accent)
                        .child("‹"),
                );
            if page > 0 {
                prev = prev
                    .cursor_pointer()
                    .hover(move |s| s.bg(with_alpha(palette.accent, 26)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.turn_cat_pick_page(-1, cx);
                    }));
            } else {
                // 第一页：箭头变淡且不接受点击（不挂 hover，免得看着能点）。
                prev = prev.opacity(0.30);
            }
            let mut next = div()
                .id(ElementId::Name("cat-pick-next".into()))
                .w(px(26.))
                .h(px(PAGE_H))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(fs(13.))
                        .text_color(palette.accent)
                        .child("›"),
                );
            if page + 1 < pages {
                next = next
                    .cursor_pointer()
                    .hover(move |s| s.bg(with_alpha(palette.accent, 26)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.turn_cat_pick_page(1, cx);
                    }));
            } else {
                next = next.opacity(0.30);
            }
            panel = panel.child(
                div()
                    .h(px(PAGE_H))
                    .mt(px(4.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .child(prev)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .text_size(fs(11.))
                                    .text_color(palette.ink_soft)
                                    // 页码用文字锚定「还有多少」：11 个分类时一眼看出 2 页。
                                    .child(format!("{} / {}", page + 1, pages)),
                            ),
                    )
                    .child(next),
            );
        }

        // ③ 底部：「＋ 新建分类」直接进管理面板（它自己也有 Esc / 点外关闭）。
        panel = panel.child(
            div()
                .id(ElementId::Name("cat-pick-new".into()))
                .h(px(ROW_H))
                .px(px(10.))
                .mt(px(PAD))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_1()
                .border_color(with_alpha(palette.ink_soft, 40))
                .cursor_pointer()
                .hover(move |s| s.bg(with_alpha(palette.accent, 26)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cat_pick = None;
                    this.cat_pick_bounds = None;
                    this.open_cat_manager(window, cx);
                }))
                .child(
                    div()
                        .text_size(fs(13.))
                        .text_color(palette.accent)
                        .child("＋"),
                )
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(palette.accent)
                        .child(t(lang, "new_category")),
                ),
        );

        // 入场动效必须自己约帧：面板只在「打开」那一帧画一次的话，opacity 还停在 ≈0，
        // 看着就是一块脏灰 —— 实测抓到过这个（面板一直是 #191919、文字几乎看不见）。
        if t_open < 0.12 {
            let weak = cx.weak_entity();
            window.on_next_frame(move |_window, app| {
                let _ = weak.update(app, |_view, cx| cx.notify());
            });
        }
        // 点外面关：同上，挂在全窗容器上（面板自己 occlude，根层收不到点外事件）。
        let wrap = div()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.swallow_blank = true;
                    let inside = this
                        .cat_pick_bounds
                        .map(|bounds| bounds.contains(&event.position))
                        .unwrap_or(true);
                    if !inside {
                        this.close_cat_pick(cx);
                    }
                }),
            );
        Some(wrap.child(panel).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    // 只引这两个函数：`use super::*` 会把 gpui_kit 的预导入一起拉进来，`#[test]` 展开会撞递归上限。
    use super::{page_window, rows_that_fit};

    /// 150% 缩放下实测的窗口高度（435 物理 = 290 逻辑）。
    const SHORT: f32 = 290.0;
    /// 100% 缩放下的窗口高度。
    const TALL: f32 = 640.0;

    #[test]
    fn rows_that_fit_follows_the_window_height() {
        // 矮窗口（150%）：6 行不翻页 / 5 行带翻页条。写死 10 行时这里会算成 10 → 面板被裁。
        assert_eq!(rows_that_fit(SHORT), (6, 5));
        // 高窗口（100%）：一屏能放十几行，就不该再拦在 10。
        assert_eq!(rows_that_fit(TALL), (18, 17));
        // 极端小窗口也要给最少几行，别算出 0 行来。
        assert_eq!(rows_that_fit(80.0).1, 3);
    }

    #[test]
    fn page_window_keeps_one_page_when_it_fits() {
        assert_eq!(page_window(0, 0, 10), (0, 0, 1, 0));
        assert_eq!(page_window(10, 0, 10), (0, 10, 1, 0));
        // 越界的 first 夹回来，不会画出空面板。
        assert_eq!(page_window(10, 99, 10), (0, 10, 1, 0));
    }

    #[test]
    fn page_window_turns_to_the_last_partial_page() {
        assert_eq!(page_window(11, 0, 10), (0, 10, 2, 0));
        assert_eq!(page_window(11, 10, 10), (10, 11, 2, 1));
        assert_eq!(page_window(25, 20, 10), (20, 25, 3, 2));
    }

    #[test]
    fn page_window_follows_the_current_category() {
        // 第 13 个分类（下标 12）在第 2 页：打开弹窗要直接翻到那一页。
        assert_eq!(page_window(23, 12, 10), (10, 20, 3, 1));
        // 分类被删到只剩一页时，原先停在第 3 页也要收敛回来。
        assert_eq!(page_window(10, 20, 10), (0, 10, 1, 0));
        // 每页 5 行（矮窗口）：下标 7 落第 2 页。
        assert_eq!(page_window(13, 7, 5), (5, 10, 3, 1));
    }
}
