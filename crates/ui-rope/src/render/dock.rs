//! 底栏、操作条与盖在舞台上的浮层。

use super::*;
use clip_store::item_file_invalid as item_invalid;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use ui_kit::theme::{self, with_alpha};

/// 一颗分类胶囊的宽度估算（逻辑 px）：左 padding 8 + 色点 6 + 间距 4 + 名字 +
/// 计数 + 右 padding 8。名字按 CJK ≈ 字号（11px）、ASCII ≈ 6px 估。
///
/// 为什么要估：胶囊条溢出时被裁掉的胶囊不参与绘制，prepaint 拿不到它们的 bounds，
/// 运行时量不出真实内容宽（三种口径试下来都得到「装得下」）。估计值只用来决定箭头
/// 出不出现、翻页边界在哪，误差最多是末尾多一点空白。
fn pill_width_est(name: &str) -> f32 {
    // 稿子（home.html）：26 + 11 × 中文字数，名字最多 8 字 → 最宽 114。
    // ASCII 按半宽算，避免英文分类名被估得过宽。
    let text: f32 = name
        .chars()
        .map(|c| if c.is_ascii() { 6. } else { 11. })
        .sum();
    26. + text
}

// 投放提示和目标高亮共用半高圆角，确保两端是完整半圆。
const DROP_PILL_H: Pixels = px(24.);

/// 整条胶囊行的估算宽度（含胶囊之间的 4px 间距）。
fn pill_row_width(categories: &[clip_core::model::Category]) -> f32 {
    if categories.is_empty() {
        return 0.;
    }
    let sum: f32 = categories
        .iter()
        .map(|category| pill_width_est(&category.name))
        .sum();
    sum + (categories.len() - 1) as f32 * 8.
}

impl LineView {
    pub(super) fn render_card_toolbar(
        &mut self, mut layer: Div, frame: &Frame, flash: Option<(u64, f32, bool)>,
        slide_now: Instant, sliding_controls: bool, window: &mut Window, cx: &mut Context<Self>,
    ) -> Div {
        let width = frame.width;
        let topped = &frame.topped;
        let prefs = &frame.prefs;
        let lang = frame.lang;
        let palette = frame.palette;
        let compact = fold::board_left(width.as_f32()) < 132.;
        let target_push = if topped.is_empty() { 0. } else { slide::TOOLBAR_PUSH };
        let (push, moving) = self.toolbar_slide.get_or_insert_with(|| slide::Slide::new(target_push, slide_now))
            .update(target_push, slide_now, prefs.reduced_motion);
        if !topped.is_empty() {
            self.toolbar_top_count = topped.len();
        }
        if push > 4. {
            layer = layer.child(super::top::capsule(
                self.toolbar_top_count, compact, self.top_collapsed, px(push), !topped.is_empty(),
                if self.top_collapsed { flash.map_or(0., |(_, t, _)| (1. - t / 0.32).max(0.)) } else { 0. },
                lang, palette, cx,
            ));
        }
        layer = layer.child(self.multi_toolbar(window, width, px(push), lang, palette, cx));
        if moving || sliding_controls {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        layer
    }

    pub(super) fn render_dock_and_overlays(&mut self, mut layer: Div, frame: &Frame, page_hit_count: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let filter = frame.filter;
        let favorites_only = frame.favorites_only;
        let width = frame.width;
        let lang = frame.lang;
        let palette = frame.palette;
        let needle = &frame.needle;
        let dock_bg = frame.dock_bg;
        let prefs = &frame.prefs;
        // 底部胶囊栏：类型筛选 + 只看收藏。
        let mut bar_buttons = div().flex().items_center().gap_1().min_w(px(0.));
        for (value, label) in [
            (None, ui_kit::i18n::t(lang, "all")),
            (Some(clip_core::model::Kind::Text), ui_kit::i18n::t(lang, "text")),
            (Some(clip_core::model::Kind::Link), ui_kit::i18n::t(lang, "link")),
            (Some(clip_core::model::Kind::Color), ui_kit::i18n::t(lang, "color")),
            (Some(clip_core::model::Kind::Image), ui_kit::i18n::t(lang, "image")),
            (Some(clip_core::model::Kind::File), ui_kit::i18n::t(lang, "file")),
        ] {
            let selected = filter == value;
            bar_buttons = bar_buttons.child(
                div()
                    .id(ElementId::Name(format!("filter-{label}").into()))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(rs(12.))
                    .bg(if selected { palette.accent } else { rgba(0xFFFFFF00) })
                    .text_size(fs(11.))
                    .text_color(if selected { rgb(0xFFFFFF) } else { palette.ink_soft })
                    .cursor_pointer()
                    .hover(move |s| {
                        if selected {
                            s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                        } else {
                            s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                        }
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = value;
                        this.page = 0;
                        this.scroll_offset = 0.0;
                        this.scroll_target = 0.0;
                        // 换一批了：整排「拨一下绳」（点同一个胶囊也照给，那也是一次状态变化）。
                        this.start_row_jolt(cx);
                        cx.notify();
                    })),
            );
        }
        // 分类栏：挂在「文件」右边，顺序 = sort_order，最后是「＋ 分类」。
        // 胶囊条不再按「上限」折叠：宽度上限 = 窗口宽（≈ 屏宽）的 80%，装不下就横向滚动。
        let pill_strip_max = width * 0.8;
        if !self.categories.is_empty() {
            bar_buttons = bar_buttons
                .child(
                    div()
                        .w(px(1.))
                        .h(px(16.))
                        .ml(px(2.))
                        .bg(with_alpha(palette.ink_soft, 60)),
                );
            // 胶囊拖拽排序：被拖的那颗变淡，落点位置插一条 3px 竖线。
            let dragged_pill = self.pill_drag.as_ref().filter(|drag| drag.moved).map(|drag| drag.id);
            let pill_drop = if dragged_pill.is_some() {
                self.pill_drop_index()
            } else {
                None
            };
            // flex_shrink_0：不然这一行会被外层压成可视宽，滚动容器就没东西可滚了。
            // 胶囊间距 8（稿子口径），整行不参与压缩：一压就变成「挤在一起」。
            let mut pills = div().flex().items_center().gap_2().flex_shrink_0();
            for (index, category) in self.categories.iter().cloned().enumerate() {
                let count = *self.category_counts.get(&category.id).unwrap_or(&0);
                let selected = self.category_filter == Some(category.id);
                let drop_target = self.cat_drop_target == Some(category.id);
                let id = category.id;
                // 落点标记：插在目标胶囊之前（宽 3 的 accent 竖条，占位但不挤到别处）。
                if pill_drop == Some(index) {
                    pills = pills.child(
                        div()
                            .w(px(3.))
                            .h(px(18.))
                            .bg(with_alpha(palette.accent, 220))
                            .rounded_tl(rs(2.))
                            .rounded_tr(rs(2.))
                            .rounded_bl(rs(2.))
                            .rounded_br(rs(2.)),
                    );
                }
                // 拖拽时鼠标扫到哪颗就记哪颗：比按坐标算 bounds 稳（胶囊宽度随名字变）。
                // 离开要清：不然在空白处松手也会被归到上一颗扫过的胶囊。
                let on_hover_pill = cx.listener(move |this, hovered: &bool, _window, cx| {
                    // 悬停了哪颗：胶囊拖拽的按下判定靠它（不靠算坐标）。
                    if *hovered {
                        this.hovered_pill = Some(id);
                    } else if this.hovered_pill == Some(id) {
                        this.hovered_pill = None;
                    }
                    // 拖拽中（撸卡归类 / 撸胶囊排序）才记投放目标。
                    let dragging = this
                        .cat_drag_card
                        .map(|(_, _, _, _, moved)| moved)
                        .unwrap_or(false)
                        || this.pill_drag.as_ref().map(|drag| drag.moved).unwrap_or(false);
                    if !dragging {
                        return;
                    }
                    if *hovered {
                        if this.cat_drop_target != Some(id) {
                            this.cat_drop_target = Some(id);
                            cx.notify();
                        }
                    } else if this.cat_drop_target == Some(id) {
                        this.cat_drop_target = None;
                        cx.notify();
                    }
                });
                let mut pill_box = div()
                    .id(ElementId::Name(format!("cat-wrap-{id}").into()))
                    .relative()
                    .on_hover(on_hover_pill)
                    // 左键按住就能拖排序（两条入口都开着：这里一份，根层再按 hovered_pill 判一份）。
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.pill_drag_start(id, event.position.x.as_f32(), cx);
                        }),
                    );
                if dragged_pill == Some(id) {
                    pill_box = pill_box.opacity(0.45);
                }
                pills = pills.child(
                    pill_box
                        .child(crate::category::pill(
                            format!("cat-pill-{id}"),
                            &category,
                            count,
                            selected,
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                // 拖完松手那一下不能又被当成「点胶囊切换筛选」。
                                if this.skip_pill_click {
                                    this.skip_pill_click = false;
                                    return;
                                }
                                this.toggle_category_filter(id, cx);
                            }),
                        ))
                        .when(drop_target, |pill| {
                            // 直接画圆边，不用扩散阴影模拟描边，也不改变命中范围。
                            pill.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(rs(12.))
                                    .border_2()
                                    .border_color(palette.accent),
                            )
                        }),
                );
            }
            // 胶囊一颗都不藏：整条塞进「窗口宽 80%」的框，超了用两端箭头翻页。
            // 不用滚轮：绳子窗口是 WS_EX_NOACTIVATE，WM_MOUSEWHEEL 发给焦点窗口而不是鼠标下的
            // 窗口，实机验过 gpui 自带滚动与本层 on_scroll 都收不到。
            // 也不用运行时量测：被 overflow 裁掉的胶囊拿不到 prepaint bounds，量出来永远是
            // 「装得下」。所以宽度按胶囊的构成直接估（padding/色点/名字/计数），宁可多留
            // 一点空白，也不出现「明明有胶囊却翻不到」。
            // 稿子口径：Σ(胶囊+间距) ≤ W → 全部显示、不占满不拉伸；放不下 → 该区固定宽 W 横向滚。
            let content = pill_row_width(&self.categories);
            let cap = pill_strip_max.as_f32();
            let overflow = content > cap + 1.;
            let strip_w = if overflow { cap } else { content };
            self.pill_max_dx = (content - strip_w).max(0.);
            let pill_dx = pill_dx_clamped(self.pill_dx, self.pill_max_dx);
            self.pill_dx = pill_dx;
            // 一次翻一屏少留 120px 做重叠参考，不至于看丢位置。
            let page = (strip_w - 120.).max(160.);
            let nav = |glyph: &str, dir: f32| -> AnyElement {
                div()
                    .id(ElementId::Name(format!("pill-nav-{glyph}").into()))
                    .w(px(18.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rs(12.))
                    .text_size(fs(13.))
                    .text_color(palette.ink_soft)
                    .cursor_pointer()
                    .hover(move |style| style.bg(with_alpha(palette.ink_soft, 24)))
                    .child(glyph.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = pill_dx_clamped(this.pill_dx + dir * page, this.pill_max_dx);
                        if (next - this.pill_dx).abs() > 0.01 {
                            this.pill_dx = next;
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            };
            let mut strip_row = div()
                .flex()
                .items_center()
                .gap_1()
                .min_w(px(0.))
                .flex_shrink_1();
            if overflow {
                strip_row = strip_row.child(nav("‹", -1.));
            }
            let mut strip_box = div()
                .max_w(pill_strip_max)
                .min_w(px(0.))
                .flex_shrink_1()
                .overflow_hidden();
            // 只有放不下时才固定成 W：装得下就按内容宽排，右边不留空、不拉伸。
            if overflow {
                strip_box = strip_box.w(px(cap));
            }
            strip_row = strip_row.child(strip_box.child(pills.ml(px(-pill_dx))));
            if overflow {
                strip_row = strip_row.child(nav("›", 1.));
            }
            bar_buttons = bar_buttons.child(strip_row);
        }
        // 稿子：胶囊与「＋分类」之间一条 1×16 分隔线；＋分类 钉在胶囊右边、不参与滚动。
        if !self.categories.is_empty() {
            bar_buttons = bar_buttons.child(div().w(px(1.)).h(px(16.)).bg(with_alpha(palette.ink_soft, 60)));
        }
        bar_buttons = bar_buttons.child(crate::category::add_pill(
            palette,
            cx.listener(|this, _, window, cx| this.open_cat_manager(window, cx)),
        ));
        bar_buttons = bar_buttons
            .child(div().w(px(1.)).h(px(18.)).bg(palette.panel))
            .child({
                let mut search_box = div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(if self.search_focused {
                        rgb(0xFFFFFF)
                    } else {
                        rgb(0xF3F0EE)
                    })
                    .rounded(rs(12.))
                    .cursor_text()
                    .on_children_prepainted(|bounds, _window, _cx| {
                        if let Some(b) = bounds.last() {
                            *SEARCH_BOUNDS.lock().unwrap() = Some((
                                b.origin.x.as_f32(),
                                b.origin.y.as_f32(),
                                b.size.width.as_f32(),
                                b.size.height.as_f32(),
                            ));
                        }
                    });
                search_box = if self.search_focused {
                    search_box.shadow_lg()
                } else {
                    search_box.shadow_sm()
                };
                search_box
                    .child(
                        div()
                            .text_size(fs(11.))
                            .text_color(palette.ink_soft)
                            .child("⌕"),
                    )
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .bordered(false)
                            .xsmall()
                            .w(px(96.)),
                    )
            });
        let date_fold_active = self.date_fold;
        bar_buttons = bar_buttons.child(
            div()
                .id(ElementId::Name("by-date".into()))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded(rs(12.))
                .bg(if self.date_fold { palette.accent } else { rgba(0xFFFFFF00) })
                .text_size(fs(11.))
                .text_color(if self.date_fold { rgb(0xFFFFFF) } else { palette.ink_soft })
                .cursor_pointer()
                .hover(move |s| {
                    if date_fold_active {
                        s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                    } else {
                        s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                    }
                })
                .child(ui_kit::i18n::t(lang, "by_date"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.date_fold = !this.date_fold;
                    if this.date_fold {
                        // 开启按日期：从今日开始（稿子的默认值，四段互斥只存一个值）。
                        this.selected_date = Range::Today;
                        this.date_switch_at = Some(std::time::Instant::now());
                    } else {
                        // 关掉就回到全量；选中项留着不影响（关着时不看它）。
                        this.selected_date = Range::Today;
                    }
                    this.page = 0;
                    this.scroll_offset = 0.0;
                    this.scroll_target = 0.0;
                    cx.notify();
                })),
        );
        // 按日期：放在收藏 ★ 后面，控制右侧三张折叠卡的显示/隐藏。
        bar_buttons = bar_buttons.child(
            div()
                .id(ElementId::Name("filter-fav".into()))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded(rs(12.))
                .bg(if favorites_only { palette.accent } else { rgba(0xFFFFFF00) })
                .text_size(fs(11.))
                .text_color(if favorites_only { rgb(0xFFFFFF) } else { palette.ink_soft })
                .cursor_pointer()
                .hover(move |s| {
                    if favorites_only {
                        s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                    } else {
                        s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                    }
                })
                .child("★")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.favorites_only = !this.favorites_only;
                    this.page = 0;
                    this.scroll_offset = 0.0;
                    this.scroll_target = 0.0;
                    cx.notify();
                })),
        );
        // 整理：只在有失效卡片时出现；点一下把它们删掉，按钮随即消失，弹出几秒的撤销提示。
        let has_invalid = self.items.iter().any(item_invalid);
        if has_invalid {
            bar_buttons = bar_buttons.child(
                div()
                    .id(ElementId::Name("tidy".into()))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(rs(12.))
                    .bg(palette.panel)
                    .text_size(fs(11.))
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0xF3F0EE)))
                    .child(ui_kit::i18n::t(lang, "tidy"))
                    .on_click(cx.listener(|this, _, _, cx| {
                    let invalid_ids: Vec<u64> = this
                        .items
                        .iter()
                        .filter(|item| item_invalid(item))
                        .map(|item| item.id)
                        .collect();
                    if !invalid_ids.is_empty() {
                        let before = this.items.clone();
                        let removed = invalid_ids.len();
                        crate::hooks::notify::count(crate::hooks::notify::Class::Warning, "nt_invalid", removed);
                        clip_win::remove_items(&invalid_ids);
                        crate::hooks::notify::count(crate::hooks::notify::Class::Result, "nt_organized", removed);
                        this.items.retain(|item| !invalid_ids.contains(&item.id));
                        // 选中的失效卡片一并从选择集里清掉。
                        this.selected.retain(|id| !invalid_ids.contains(id));
                        let started = Instant::now();
                        this.undo_toast = Some((before, started, removed));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                            let _ = this.update(cx, |view, cx| {
                                if view.undo_toast.as_ref().is_some_and(|(_, at, _)| *at == started) {
                                    view.undo_toast = None;
                                    cx.notify();
                                }
                            });
                        }).detach();
                        this.page = 0;
                        this.scroll_offset = 0.0;
                        this.scroll_target = 0.0;
                    }
                    cx.notify();
                })),
            );
        }
        // 显示当前筛选与日期段的总数，不受分页影响。
        let count = self.rows_total;
        let count_text = match lang {
            ui_kit::i18n::Lang::Zh => format!("共 {count} 条"),
            ui_kit::i18n::Lang::En => format!("{count} items"),
        };
        bar_buttons = bar_buttons
            .child(div().flex_1())
            .children((!needle.is_empty()).then(|| div().px(px(6.)).rounded(rs(5.)).bg(palette.card)
                .text_xs().text_color(palette.ink).child(match lang {
                    ui_kit::i18n::Lang::Zh => format!("⌕ 本页 {page_hit_count} 处"),
                    ui_kit::i18n::Lang::En => format!("⌕ {page_hit_count} on page"),
                })))
            .child(div().text_xs().text_color(palette.ink_soft).child(count_text));
        layer = layer.child(
            div()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(px(10.))
                .flex()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .child(
                    div()
                        .h(px(35.))
                        .max_w(width - px(2. * 55.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .bg(dock_bg)
                        .rounded(rs(17.5))
                        .shadow_md()
                        .child(bar_buttons),
                ),
        );
        // 独立设置按钮：右下角圆形，与胶囊隔离。
        layer = layer.child(
            div()
                .absolute()
                .right(px(19.))
                .bottom(px(10.))
                .id(ElementId::Name("open-settings-fab".into()))
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .bg(dock_bg)
                .rounded_tl(rs(14.))
                .rounded_tr(rs(14.))
                .rounded_bl(rs(14.))
                .rounded_br(rs(14.))
                .shadow_lg()
                .text_color(palette.ink_soft)
                .hover(|s| {
                    s.bg(ui_kit::theme::with_alpha(palette.accent, 30))
                        .text_color(palette.accent)
                        .shadow_lg()
                })
                .cursor_pointer()
                .text_size(fs(12.))
                // 按钮保持绝对定位，红点以按钮自身为坐标原点。
                .child("⚙")
                .children(cx.global::<crate::UpdateBadge>().0.then(|| {
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .size(px(6.))
                        .rounded(rs(3.))
                        .bg(rgb(0xd7643e))
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .on_click(|_, _, cx| {
                    settings::open(cx);
                }),
        );
        // 整理后的撤销提示：5 秒内可撤回，超时自动消失。
        if let Some((snapshot, started, removed)) = self.undo_toast.clone() {
            if started.elapsed().as_secs_f32() >= 5.0 {
                self.undo_toast = None;
            } else {
                let text = match lang {
                    ui_kit::i18n::Lang::Zh => format!("已清理 {removed} 张失效卡片"),
                    ui_kit::i18n::Lang::En => format!("Removed {removed} invalid cards"),
                };
                let restore = snapshot.clone();
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(53.))
                        .flex()
                        .justify_center()
                        // 提示条自己也吞掉按下事件，别把绳子收起来。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _event, _window, _cx| {
                                this.swallow_blank = true;
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .bg(palette.panel)
                                .rounded(rs(10.))
                                .shadow_md()
                                .child(div().text_sm().text_color(palette.ink).child(text))
                                .child(Button::new("toast-undo").label(ui_kit::i18n::t(lang, "undo")).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        clip_win::replace_items(restore.clone());
                                        crate::hooks::notify::notice(crate::hooks::notify::Class::Result, "nt_undo", "");
                                        this.items = restore.clone();
                                        this.undo_toast = None;
                                        this.selected.clear();
                                        this.page = 0;
                                        this.scroll_offset = 0.0;
                                        this.scroll_target = 0.0;
                                        cx.notify();
                                    }),
                                )),
                        ),
                );
                // 提示到期由创建它的定时器唤醒，不持续重绘。
            }
        }
        // 字体族：设置项只做几档预设，跟随系统时不动。
        if let Some(family) = theme::ui_font_family(&prefs) {
            layer = layer.font_family(family);
        }
        for overlay in self.render_overlays(lang, palette, width, window.viewport_size().height, window, cx) {
            layer = layer.child(overlay);
        }
        // 右键菜单最后画：压在卡片与底栏之上（预览开着时不会出现，不会互相遮挡）。
        for element in self.render_menu(lang, palette, width, window.viewport_size().height, window, cx) {
            layer = layer.child(element);
        }
        // 「添加到分类」弹窗：压在右键菜单之上（菜单那一下会先收起来，只剩这一层）。
        if let Some(pick) = self.render_cat_pick(lang, palette, width, window.viewport_size().height, window, cx) {
            layer = layer.child(pick);
        }
        // 备注弹窗：压在菜单之上（打开备注时会先收掉菜单）。
        if let Some(note) = self.render_note(lang, palette, width, window.viewport_size().height, cx) {
            layer = layer.child(note);
        }
        // 分类管理面板：浮在左侧，盖住卡片。
        if let Some(panel) =
            self.render_cat_manager(lang, palette, width, window.viewport_size().height, window, cx)
        {
            layer = layer.child(panel);
        }
        // 归类提示（1.2s）：挂在底栏正上方，淡入淡出由时间决定。
        if let Some((text, start)) = self.cat_toast.clone() {
            let t = start.elapsed().as_secs_f32();
            if t < 0.12 || (0.9..1.2).contains(&t) {
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            let alpha = (t / 0.12).clamp(0.0, 1.0) * (1.0 - ((t - 0.9) / 0.3).clamp(0.0, 1.0));
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(56.))
                    .flex()
                    .justify_center()
                    .opacity(alpha)
                    .child(
                        div()
                            .h(px(26.))
                            .px_3()
                            .flex()
                            .items_center()
                            .bg(with_alpha(palette.ink, 220))
                            .rounded(rs(13.))
                            .text_size(fs(11.))
                            .text_color(rgb(0xFFFFFF))
                            .child(text),
                    ),
            );
        }
        // 拖拽归类：拎起来的光环 + 跟着光标走的一张小标签（卡片本体不动，避免每帧搬整棵树）。
        if let Some((drag_card, _, _, pos, moved)) = self.cat_drag_card {
            if moved {
                // ① 光环：从卡片外沿向外扩 12px 同时散掉，240ms 走完。
                //    「已经进入拖拽」这件事主要靠这一下 + 卡片抬起 5px 说出来。
                if let (Some(start), Some(bounds)) =
                    (self.drag_anim, self.card_bounds.get(&drag_card))
                {
                    let t = (start.elapsed().as_secs_f32() / crate::category::DRAG_ANIM_S)
                        .clamp(0.0, 1.0);
                    let grow = 2.0 + 12.0 * t;
                    let alpha = ((1.0 - t) * 150.0) as u8;
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(bounds.origin.x - px(grow))
                            .top(bounds.origin.y - px(grow))
                            .w(bounds.size.width + px(grow * 2.0))
                            .h(bounds.size.height + px(grow * 2.0))
                            .border_2()
                            .border_color(with_alpha(palette.accent, alpha))
                            .rounded_tl(rs(12.))
                            .rounded_tr(rs(12.))
                            .rounded_bl(rs(12.))
                            .rounded_br(rs(12.)),
                    );
                }
                // ② 跟随提示：90ms 淡入；扫到胶囊就变成实底强调色 + 分类名。
                let fade = self
                    .drag_anim
                    .map(|start| (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                let target_name = self.cat_drop_target.and_then(|id| {
                    self.categories
                        .iter()
                        .find(|category| category.id == id)
                        .map(|category| category.name.clone())
                });
                if self.drag_anim.is_some_and(|t| t.elapsed().as_secs_f32() < super::category::DRAG_ANIM_S) {
                    self.frames.request(window, cx, crate::hooks::window_hz);
                } else {
                    self.drag_anim = None;
                }
                let (hint, fg, bg) = match (&target_name, lang) {
                    (Some(name), ui_kit::i18n::Lang::Zh) => (
                        format!("松手归入「{name}」"),
                        rgb(0xFFFFFF),
                        with_alpha(palette.accent, 240),
                    ),
                    (Some(name), ui_kit::i18n::Lang::En) => (
                        format!("Drop to \"{name}\""),
                        rgb(0xFFFFFF),
                        with_alpha(palette.accent, 240),
                    ),
                    (None, ui_kit::i18n::Lang::Zh) => (
                        "拖到分类胶囊上".to_string(),
                        palette.ink,
                        with_alpha(palette.card, 240),
                    ),
                    (None, ui_kit::i18n::Lang::En) => (
                        "Drag onto a category".to_string(),
                        palette.ink,
                        with_alpha(palette.card, 240),
                    ),
                };
                // 提示里的色点：没扫到胶囊时是强调色（“拖吧”），扫到了变白点（“就它了”）。
                let dot = if target_name.is_some() {
                    rgb(0xFFFFFF)
                } else {
                    palette.accent
                };
                layer = layer.child(
                    gpui::anchored()
                        .attach(Bounds { origin: pos, size: size(px(0.), px(0.)) }, gpui::Anchor::TopRight)
                        // 与光标纵向居中；右边放不下时由 GPUI 翻到左边。
                        .offset(point(px(14.), px(-12.)))
                        .child(
                            div()
                                .opacity(fade)
                                .h(DROP_PILL_H)
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_1()
                                .bg(bg)
                                .rounded(rs(12.))
                                .shadow_md()
                                .text_size(fs(11.))
                                .text_color(fg)
                                .child(
                                    div()
                                        .w(px(6.))
                                        .h(px(6.))
                                        .rounded(rs(3.))
                                        .bg(dot),
                                )
                                .child(hint),
                        ),
                );
            }
        }
        layer
    }
}

#[cfg(test)]
mod pill_width_tests {
    // 只测纯函数：胶囊宽度模型（决定箭头出不出现、翻页边界）。
    use super::{pill_row_width, pill_width_est};
    use clip_core::model::Category;

    /// 名字越长越宽；ASCII 比中文窄；空表为 0。
    #[test]
    fn pill_width_model_is_sane() {
        assert_eq!(pill_row_width(&[]), 0.);
        assert!(pill_width_est("ENV") < pill_width_est("提示词"));
        assert!(pill_width_est("两个字") < pill_width_est("四个字的分类"));
        // 稿子口径：26 + 11×字数（「提示词」3 字 = 59）。实机量到的平均宽 ≈ 77（含计数数字），
        // 模型故意不加计数位的宽度 —— 宁可估窄一点，让「装不下」晚一点触发，也不会白留空白。
        let typical = pill_width_est("提示词");
        assert!((40. ..= 130.).contains(&typical), "估算跑偏：{typical}");
        assert_eq!(typical, 59.);
    }

    /// 整行宽度单调递增：加一个分类一定更宽，不会出现「加了胶囊反而变窄」。
    #[test]
    fn row_width_grows_with_categories() {
        let make = |name: &str| Category {
            id: 1,
            uid: String::new(),
            name: name.to_string(),
            color: 0,
            sort_order: 0,
        };
        let one = pill_row_width(&[make("提示词")]);
        let two = pill_row_width(&[make("提示词"), make("代码快")]);
        assert!(two > one);
    }
}
