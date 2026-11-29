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
/// 最多列几行分类（再多就去管理面板里看，这里不做滚动）。
const MAX_ROWS: usize = 10;

/// 弹窗状态：目标卡片、出现位置、打开时刻（动效用）。
#[derive(Clone, Copy)]
pub(super) struct CatPick {
    /// 要归类的那张卡。
    pub item: u64,
    /// 出现位置（右键菜单原来那个光标点）。
    pub at: Point<Pixels>,
    /// 打开时刻。
    pub opened: Instant,
}

impl LineView {
    /// 打开「添加到分类」弹窗。右键菜单那一下先收菜单，浮层永远只有一层。
    pub(crate) fn open_cat_pick(&mut self, item: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.cat_pick = Some(CatPick {
            item,
            at,
            opened: Instant::now(),
        });
        self.cat_pick_bounds = None;
        self.menu = None;
        self.menu_bounds = None;
        cx.notify();
    }

    /// 关掉弹窗（Esc / 点外面 / 选完）。
    pub(crate) fn close_cat_pick(&mut self, cx: &mut Context<Self>) {
        if self.cat_pick.is_none() && self.cat_pick_bounds.is_none() {
            return;
        }
        self.cat_pick = None;
        self.cat_pick_bounds = None;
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
        let already = self
            .items
            .iter()
            .find(|item| item.id == item_id)
            .map(|item| item.category_id == category_id)
            .unwrap_or(false);
        if !already {
            clipboard::assign_category(&[item_id], category_id);
            if let Some(item) = self.items.iter_mut().find(|item| item.id == item_id) {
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
        let categories: Vec<_> = self.categories.iter().take(MAX_ROWS).cloned().collect();
        // 行数：「无分类」+ 分类 + 底部「＋ 新建分类」。
        let body_rows = 1 + categories.len();
        let rows_h = body_rows as f32 * ROW_H + ROW_H;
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

        // ② 全部分类：色点 + 名字 + 当前那颗打勾。
        for category in categories {
            let id = category.id;
            let dot = rgb(crate::line::category::color_of(category.color));
            let selected = current == Some(id);
            let item_id = pick.item;
            panel = panel.child(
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
