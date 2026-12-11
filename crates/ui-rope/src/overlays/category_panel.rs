//! 分类管理面板及其取色入口。

use crate::*;
use crate::category::{CATEGORY_COLORS, MANAGER_ROW_GAP, MANAGER_ROW_H, color_of, manager_buttons, manager_row};
use gpui_kit::component::input::Input;
use ui_kit::theme::with_alpha;

impl LineView {
    /// 渲染分类管理面板（遮罩 + 卡片；下半截是新建/编辑区）。
    pub(crate) fn render_cat_manager(
        &mut self,
        lang: ui_kit::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.cat_manager {
            return None;
        }
        // 360×365：面板高度钉死（绳窗只有 427，再长会贴到绳子上）。
        // 布局从「列表写死 100 高」改成「列表 flex_1 吃满剩余」，用户 2026-11-27：
        // 新建分类区离底部按钮远、而且想看更多已建分类。
        const PANEL_W: f32 = 360.0;
        const PANEL_H: f32 = 365.0;
        // 用户要求：在晾衣绳正中间弹。
        let left = ((width.as_f32() - PANEL_W) / 2.0).max(8.0);
        let top = ((height.as_f32() - PANEL_H) / 2.0).max(8.0);
        self.cat_manager_bounds = Some(Bounds {
            origin: point(px(left), px(top)),
            size: size(px(PANEL_W), px(PANEL_H)),
        });

        // 正在拖的行：源行变淡、目标行上方一条 2px accent 线、光标跟一个 32 高浮影。
        let row_drag = self
            .cat_row_drag
            .as_ref()
            .filter(|drag| drag.moved)
            .map(|drag| (drag.id, drag.target, drag.cur_y));
        let mut rows = div().flex().flex_col().flex_shrink_0().gap(px(MANAGER_ROW_GAP));
        for (index, category) in self.categories.clone().into_iter().enumerate() {
            let count = *self.category_counts.get(&category.id).unwrap_or(&0);
            let selected = self.cat_editing == Some(category.id);
            let drag_src = matches!(row_drag, Some((id, _, _)) if id == category.id);
            let drop_line = matches!(row_drag, Some((_, target, _)) if target == index);
            let id = category.id;
            rows = rows.child(manager_row(
                &category,
                count,
                selected,
                palette,
                format!("cat-row-{id}"),
                cx.listener(move |this, _, window, cx| {
                    // 拖过之后那一下松手不算「选中」。
                    if this.skip_row_click || this.cat_row_drag.as_ref().is_some_and(|drag| drag.moved) {
                        this.skip_row_click = false;
                        return;
                    }
                    let picked = this.categories.iter().find(|cat| cat.id == id).cloned();
                    this.cat_begin_edit(picked.as_ref(), window, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    if !this.skip_row_click && !this.cat_row_drag.as_ref().is_some_and(|drag| drag.moved) {
                        this.cat_delete(id, cx);
                    }
                }),
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if !this.cat_picker && this.cat_scroll.bounds().contains(&event.position) {
                        this.cat_row_drag_start(id, event.position.y.as_f32(), window, cx);
                    }
                }),
                drag_src,
                drop_line,
            ));
        }
        if self.categories.is_empty() {
            rows = rows.child(
                div()
                    .py_4()
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .child(ui_kit::i18n::t(lang, "rope.category.empty")),
            );
        }

        let editing_label = if self.cat_editing.is_some() {
            ui_kit::i18n::t(lang, "rope.category.edit")
        } else {
            ui_kit::i18n::t(lang, "rope.category.new")
        };
        let status = self.cat_status.clone().unwrap_or_default();
        let can_save = !self.cat_name.read(cx).value().trim().is_empty();

        // 拉手浮影：拖行时跟着光标走（面板内坐标），让“抓住了”看得见。
        let ghost = row_drag.and_then(|(id, _, cur_y)| {
            self.categories
                .iter()
                .find(|category| category.id == id)
                .map(|category| (cur_y - top, category.clone()))
        });
        let picker = self.cat_picker.then(|| self.render_dye(lang, palette, window, cx));
        let mut panel = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(PANEL_W))
            .h(px(PANEL_H))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .bg(palette.card)
            .rounded_tl(rs(12.))
            .rounded_tr(rs(12.))
            .rounded_bl(rs(12.))
            .rounded_br(rs(12.))
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.swallow_blank = true),
            )
            // 拖动中的位移与松手也由面板接（根层在 occlude 后收不到，旧实现就卡在这里）。
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.cat_row_drag.is_some() {
                    this.update_cat_row_drag(event.position.y.as_f32(), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.cat_row_drag.is_some() {
                        this.finish_cat_row_drag(cx);
                    }
                }),
            )
            .child(
                div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(fs(13.))
                            .text_color(palette.ink)
                            .child(ui_kit::i18n::t(lang, "rope.category.manage")),
                    )
                    .child(
                        div()
                            .id(ElementId::Name("cat-close".into()))
                            .w(px(20.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(rs(10.))
                            .text_size(fs(11.))
                            .text_color(palette.ink_soft)
                            .cursor_pointer()
                            .hover(move |style| style.bg(with_alpha(palette.ink_soft, 24)))
                            .child("✕")
                            .on_click(cx.listener(|this, _, _, cx| this.close_cat_manager(cx))),
                    ),
            )
            // 列表：吃满中间剩余高度（原来写死 100，用户要看更多已建分类）；行高 32 + 间距 2。
            .child(
                div()
                    .id(ElementId::Name("cat-list".into()))
                    .flex_1()
                    .min_h(px(68.))
                    .overflow_y_scroll()
                    .track_scroll(&self.cat_scroll)
                    .child(rows),
            )
            .child(div().h(px(1.)).bg(with_alpha(palette.ink_soft, 40)))
            .child(
                div()
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .child(editing_label),
            )
            // 回显条：左边 20 的色块，右边一颗胶囊（比底栏真尺寸小一档：用户要求预览调小），
            // 里面就是正在打的名字——提交前先看一眼它跟底栏会是同一个颜色。
            .child({
                let name = self.cat_name.read(cx).value().trim().to_string();
                let color = color_of(self.cat_color);
                let shown = if name.is_empty() {
                    ui_kit::i18n::t(lang, "rope.category.name").to_string()
                } else {
                    name.clone()
                };
                let mut pill = div()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgb(color))
                    .rounded(rs(10.))
                    .child(
                        div()
                            .w(px(5.))
                            .h(px(5.))
                            .bg(rgb(0xFFFFFF))
                            .rounded(rs(2.5)),
                    )
                    .child(
                        div()
                            .text_size(fs(10.))
                            .text_color(rgb(0xFFFFFF))
                            .child(shown),
                    );
                if name.is_empty() {
                    pill = pill.opacity(0.6);
                }
                div()
                    .h(px(26.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(with_alpha(palette.ink_soft, 10))
                    .rounded_tl(rs(6.))
                    .rounded_tr(rs(6.))
                    .rounded_bl(rs(6.))
                    .rounded_br(rs(6.))
                    .child(
                        div()
                            .w(px(20.))
                            .h(px(20.))
                            .bg(rgb(color))
                            .rounded_tl(rs(5.))
                            .rounded_tr(rs(5.))
                            .rounded_bl(rs(5.))
                            .rounded_br(rs(5.))
                            .shadow_sm(),
                    )
                    .child(pill)
            })
            // 分类名输入框：不用组件默认外观（那就是你说的「原样式」），改成一条稿纸：
            // 纸白底 + 一条 accent 竖边（跟卡上的便签条、绳上的搜索框同一个语感），
            // 底边一条虚线感的细线，聚焦/悬停时底色抬一档。
            .child(
                div()
                    .h(px(26.))
                    .pl(px(7.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .bg(palette.card)
                    .border_l_2()
                    .border_b_1()
                    .border_color(with_alpha(palette.ink_soft, 46))
                    .rounded_tr(rs(5.))
                    .rounded_br(rs(5.))
                    .cursor_text()
                    .hover(move |style| style.bg(with_alpha(palette.accent, 8)))
                    .child(
                        Input::new(&self.cat_name)
                            .appearance(false)
                            .bordered(false)
                            .text_size(fs(12.)),
                    ),
            )
            .child({
                // 色板：8 个预设 + 1 个「自定义取色」。
                // 尺寸从 22/26 缩到 18/22（用户：色板调小，把高度留给列表）。
                let current_color = color_of(self.cat_color);
                let mut row = div().flex().items_center().gap(px(4.));
                for value in CATEGORY_COLORS {
                    let selected = value == current_color;
                    // 选中：22 大一圈 + 2px 白环 + 右下 12 圆白底 ✓。
                    let mut swatch = div()
                        .id(ElementId::Name(format!("swatch-{value:06X}").into()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(rs(9.))
                        .bg(rgb(value))
                        .cursor_pointer()
                        .hover(|style| style.border_2().border_color(rgb(0xFFFFFF)));
                    swatch = if selected {
                        swatch
                            .w(px(22.))
                            .h(px(22.))
                            .border_2()
                            .border_color(rgb(0xFFFFFF))
                            .shadow_lg()
                            .child(
                                div()
                                    .w(px(12.))
                                    .h(px(12.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(0xFFFFFF))
                                    .rounded(rs(6.))
                                    .child(
                                        div()
                                            .text_size(fs(8.))
                                            .text_color(rgb(value))
                                            .child("✓"),
                                    ),
                            )
                    } else {
                        swatch.w(px(18.)).h(px(18.))
                    };
                    row = row.child(swatch.on_click(cx.listener(move |this, _, _, cx| {
                        this.cat_color = value as i64;
                        this.cat_picker = false;
                        cx.notify();
                    })));
                }
                // 第九格：自定义。当前色不是八色之一时，它就是当前色本身（点一下重挑）。
                let custom = if CATEGORY_COLORS.contains(&current_color) {
                    None
                } else {
                    Some(current_color)
                };
                let picker_open = self.cat_picker;
                let mut cell = div()
                    .id(ElementId::Name("swatch-custom".into()))
                    // 尺寸固定 18（跟其余 8 格一样）：选过自定义色之后自己变成 22，
                    // 第 9 格就比旁边一格大一圈，看着像排版没对齐。
                    .w(px(18.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rs(9.))
                    .cursor_pointer();
                if picker_open {
                    cell = cell.border_2().border_color(with_alpha(palette.accent, 200));
                } else {
                    cell = cell.hover(move |style| {
                        style.border_2().border_color(with_alpha(palette.ink, 90))
                    });
                }
                cell = match custom {
                    // 已经选过自定义色：这一格直接显示它。
                    Some(color) => cell.bg(rgb(color)),
                    // 还没选过：四个象限色块，读得出“这儿能自己调色”。
                    None => cell.bg(with_alpha(palette.ink_soft, 16)).child(
                        div()
                            .flex()
                            .flex_wrap()
                            .w(px(10.))
                            .h(px(10.))
                            .children(CATEGORY_COLORS.iter().step_by(2).map(|value| {
                                div()
                                    .w(px(5.))
                                    .h(px(5.))
                                    .bg(rgb(*value))
                            })),
                    ),
                };
                row = row.child(cell.on_click(cx.listener(|this, _, window, cx| this.open_dye(window, cx))));
                row
            })
            .child(
                div()
                    .h(px(14.))
                    .text_size(fs(10.))
                    .text_color(rgb(0xC0352B))
                    .child(status),
            )
            .child(manager_buttons(
                lang,
                can_save,
                palette,
                cx.listener(|this, _, window, cx| this.cat_save(window, cx)),
                cx.listener(|this, _, window, cx| this.cat_begin_edit(None, window, cx)),
            ));

        // 自定义取色面板：浮在色板上方（不占布局，弹出来盖住预览条）。
        if let Some(picker) = picker {
            panel = panel
                .child(div().id("dye-dismiss").absolute().inset_0().occlude()
                    .on_click(cx.listener(|this, _, _, cx| this.close_dye(cx))))
                .child(picker);
        }
        // 拖行跟手浮影：放在最后，永远在最上层。
        if let Some((cur_y, category)) = ghost {
            panel = panel.child(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(cur_y - MANAGER_ROW_H / 2.0))
                    .w(px(PANEL_W - 24.))
                    .h(px(MANAGER_ROW_H))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(palette.card)
                    .border_1()
                    .border_color(with_alpha(palette.accent, 120))
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(fs(11.))
                            .text_color(palette.ink_soft)
                            .child("⋮⋮"),
                    )
                    .child(
                        div()
                            .w(px(10.))
                            .h(px(10.))
                            .bg(rgb(color_of(category.color)))
                            .rounded(rs(5.)),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(palette.ink)
                            .child(category.name.clone()),
                    ),
            );
        }

        // 点外面关：**挂在这层全窗容器上**，不能只靠根层的 mouse_down —— 面板带 occlude、
        // 外面又套了一层 inset_0 的容器，实测根层那条收不到点外事件（点盖板没反应）。
        // 处理完把 swallow_blank 置真：这一下不能再传下去把整根绳子收掉。
        let wrap = div()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.swallow_blank = true;
                    let inside = this
                        .cat_manager_bounds
                        .map(|bounds| bounds.contains(&event.position))
                        .unwrap_or(true);
                    if !inside {
                        if this.cat_picker {
                            this.close_dye(cx);
                            cx.stop_propagation();
                        } else {
                            this.close_cat_manager(cx);
                        }
                    }
                }),
            );
        Some(wrap.child(panel).into_any_element())
    }
}
