//! 竖版顶栏、情境签和浮动筛选纸片。
use super::*;
use crate::multi::{ACTIONS, Action};
use gpui_kit::{component::Sizable, prelude::FluentBuilder};

pub(super) fn tag(
    id: impl Into<ElementId>,
    label: impl IntoElement,
    active: bool,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(8.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(rs(8.))
        .border_1()
        .border_color(with_alpha(p.rope, 137))
        .shadow_sm()
        .bg(if active {
            p.accent
        } else {
            with_alpha(p.card, 245)
        })
        .text_color(if active { rgb(0xFFFFFF) } else { p.ink })
        .text_size(px(11.))
        .cursor_pointer()
        .hover(move |d| d.border_color(p.accent))
        .active(|d| d.opacity(0.82))
        .child(label)
}

fn row(top: f32) -> Div {
    div()
        .absolute()
        .left(px(CARD_LEFT))
        .top(px(top))
        .w(px(CARD_WIDTH))
        .flex()
        .items_center()
        .gap(px(4.))
}

impl LineView {
    fn scroll_home_tag(&self, lang: Lang, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        tag("rope-scroll-home", glyph::icon("up", p.ink), false, p)
            .w(px(28.))
            .px_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(move |_, cx| cx.new(|_| multi::Hint(t(lang, "rope.vertical.scroll_top").to_owned())).into())
            .on_click(cx.listener(|this, _, _, cx| this.scroll_vertical_to_top(cx)))
    }

    pub(super) fn vertical_signs(
        &mut self,
        mut layer: Div,
        frame: &Frame,
        window: &mut Window,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = frame.palette;
        let lang = frame.lang;
        let preserve = || cx.listener(|this, _, _, _| this.swallow_blank = true);
        let mut tools = row(FILTER_TOP).on_mouse_down(MouseButton::Left, preserve());
        let pinned = self
            .items
            .iter()
            .filter(|item| item.topped_at.is_some())
            .count();
        if pinned != 0 {
            tools = tools.child(
                tag(
                    "vertical-top",
                    t(lang, "rope.vertical.top").replace("{count}", &pinned.to_string()),
                    false,
                    p,
                )
                .bg(rgb(0xFFF9EE))
                .border_color(rgb(0xEBD4A8))
                .text_color(rgb(0x7C5A1E))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_top_collapse(cx))),
            );
        }
        let type_key = TYPES
            .iter()
            .find(|(value, code, _)| *value == self.filter && *code == self.code_only)
            .map_or("rope.dock.all", |(_, _, key)| *key);
        tools = tools
            .child(
                tag(
                    "vertical-type",
                    format!("{} ▾", t(lang, type_key)),
                    self.filter.is_some() || self.vertical.popup == Some(Popup::Type),
                    p,
                )
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .min_w(px(42.))
                .px(px(5.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.vertical.popup = if this.vertical.popup == Some(Popup::Type) {
                        None
                    } else {
                        Some(Popup::Type)
                    };
                    cx.notify();
                })),
            )
            .child(div().flex_1());
        for (id, active, title) in [
            (
                "category",
                self.category_filter.is_some() || self.vertical.popup == Some(Popup::Category),
                "rope.vertical.category",
            ),
            ("date", self.date_fold, "rope.dock.by_date"),
            ("favorite", self.favorites_only, "rope.vertical.favorite"),
            ("multi", self.multi, "multi.title"),
        ] {
            tools = tools.child(
                tag(
                    ElementId::Name(format!("vertical-tool-{id}").into()),
                    glyph::icon(id, if active { rgb(0xFFFFFF) } else { p.ink }),
                    active,
                    p,
                )
                .w(px(28.))
                .px_0()
                .text_size(px(14.))
                .when(id == "category", |button| {
                    // 顶签先于下方关闭层接住按下，保留完整的点击序列。
                    button.occlude().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                })
                .tooltip(move |_, cx| cx.new(|_| multi::Hint(t(lang, title).to_owned())).into())
                .on_click(cx.listener(move |this, _, window, cx| {
                    match id {
                        "category" => {
                            this.vertical.popup = if this.vertical.popup == Some(Popup::Category) {
                                None
                            } else {
                                Some(Popup::Category)
                            }
                        }
                        "date" => {
                            this.date_fold = !this.date_fold;
                            this.selected_date = Range::Today;
                        }
                        "favorite" => this.favorites_only = !this.favorites_only,
                        _ => {
                            if !this.multi && this.search_focused {
                                this.search_focused = false;
                                clip_win::esc_hook::set_search_focused(false);
                                window.blur(cx);
                            }
                            this.toggle_multi(cx);
                        }
                    }
                    cx.notify();
                })),
            );
        }
        let filtered = self.filter.is_some()
            || self.category_filter.is_some()
            || self.date_fold
            || self.favorites_only
            || !frame.needle.is_empty()
            || self.search_focused
            || self.vertical.search_open;
        tools = tools.child(
            tag(
                "vertical-clear-all",
                glyph::icon("close", p.ink_soft),
                false,
                p,
            )
            .w(px(26.))
            .px_0()
            .opacity(if filtered { 1. } else { 0.5 })
            .tooltip(move |_, cx| {
                cx.new(|_| multi::Hint(t(lang, "rope.vertical.clear_filters").to_owned()))
                    .into()
            })
            .on_click(cx.listener(|this, _, window, cx| this.clear_vertical_filters(window, cx))),
        );
        let mut context = row(CONTEXT_TOP).on_mouse_down(MouseButton::Left, preserve());
        if dragging {
            let mut targets = div()
                .id("vertical-drop-targets")
                .w_full()
                .overflow_x_scroll()
                .track_scroll(&self.vertical.drop_scroll)
                .flex()
                .gap(px(5.));
            for category in &self.categories {
                let id = category.id;
                targets = targets.child(
                    tag(
                        ("vertical-drop", id as u64),
                        div().max_w(px(51.)).truncate().child(category.name.clone()),
                        self.cat_drop_target == Some(id),
                        p,
                    )
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        let next = if *over {
                            Some(id)
                        } else {
                            this.cat_drop_target.filter(|other| *other != id)
                        };
                        if this.cat_drop_target != next {
                            this.cat_drop_target = next;
                            cx.notify();
                        }
                    })),
                );
            }
            context = context.child(targets);
        } else if self.multi {
            context = context
                .child(tag(
                    "vertical-selected",
                    t(lang, "rope.vertical.selected")
                        .replace("{count}", &self.selected.len().to_string()),
                    false,
                    p,
                ))
                .child(div().flex_1());
            for (action, glyph, key) in ACTIONS {
                let empty = self.selected.is_empty();
                context = context.child(
                    tag(
                        ElementId::Name(format!("vertical-multi-{key}").into()),
                        glyph,
                        false,
                        p,
                    )
                    .w(px(28.))
                    .px_0()
                    .opacity(if empty && action != Action::Clear {
                        0.48
                    } else {
                        1.
                    })
                    .when(action == Action::Delete, |d| d.text_color(p.accent))
                    .tooltip(move |_, cx| cx.new(|_| multi::Hint(t(lang, key).to_owned())).into())
                    .on_click(cx.listener(
                        move |this, event: &ClickEvent, _, cx| {
                            if action == Action::Clear {
                                this.toggle_multi(cx);
                            } else if !this.selected.is_empty() {
                                this.run_multi(action, event.position(), cx);
                            }
                        },
                    )),
                );
            }
        } else if self.date_fold {
            for (index, range) in [Range::Today, Range::Recent, Range::Week, Range::Older]
                .into_iter()
                .enumerate()
            {
                context = context.child(
                    tag(
                        ("vertical-date", index),
                        range.label(lang),
                        self.selected_date == range,
                        p,
                    )
                    .flex_1()
                    .min_w_0()
                    .px_0()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_date(range);
                        cx.notify();
                    })),
                );
            }
        }
        let mut bottom = div()
            .absolute()
            .left(px(CARD_LEFT))
            .bottom(px(12.))
            .w(px(CARD_WIDTH - 39.))
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(5.))
            .on_mouse_down(MouseButton::Left, preserve())
            .child(
                tag(
                    "vertical-count",
                    t(lang, "rope.dock.count_items")
                        .replace("{count}", &self.rows_total.to_string()),
                    false,
                    p,
                )
                .h(px(24.))
                .cursor_default(),
            )
            .child(div().flex_1())
            .children(self.sync_badges(window, frame.width, lang, p, cx));
        bottom = bottom.child(self.scroll_home_tag(lang, p, cx));
        layer = layer.child(context).child(bottom);
        if let Some(popup) = self.vertical.popup.filter(|_| !dragging) {
            // 纸片之外的点击先收筛选层；纸片锚在同一排工具的下方。
            let close = div()
                .id("vertical-popup-dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.vertical.popup = None;
                        cx.notify();
                    }),
                );
            layer = layer
                .child(close)
                .child(self.vertical_popup(popup, frame, cx));
        }
        layer
            .child(tools)
            .child(self.vertical_header(frame, dragging, cx))
    }

    fn vertical_header(&self, frame: &Frame, dragging: bool, cx: &Context<Self>) -> Div {
        static LOGO: std::sync::OnceLock<Option<std::sync::Arc<RenderImage>>> =
            std::sync::OnceLock::new();
        let p = frame.palette;
        let lang = frame.lang;
        let logo = LOGO.get_or_init(|| {
            ui_card::peekimg::embedded_png(include_bytes!("../../../../../app/assets/icon-32.png"))
        });
        let searching =
            self.vertical.search_open || self.search_focused || !frame.needle.is_empty();
        let show_field = searching && !dragging && !self.multi;
        let mut header = row(HEADER_TOP)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.swallow_blank = true),
            )
            .child(
                div()
                    .size(px(28.))
                    .rounded(rs(8.))
                    .bg(p.card)
                    .shadow_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(logo.clone().map(|image| img(image).size(px(20.)))),
            );
        if show_field {
            header = header.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .flex()
                    .items_center()
                    .rounded(rs(9.))
                    .bg(p.card)
                    .border_1()
                    .border_color(p.accent)
                    .shadow_sm()
                    .child(div().text_color(p.accent).child("⌕"))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .bordered(false)
                                .xsmall()
                                .w_full(),
                        ),
                    )
                    .children((!frame.needle.is_empty()).then(|| {
                        div()
                            .text_size(px(10.))
                            .px_1()
                            .rounded(rs(6.))
                            .bg(with_alpha(p.accent, 28))
                            .child(self.rows_total.to_string())
                    }))
                    .child(
                        tag("vertical-search-clear", "×", false, p)
                            .size(px(22.))
                            .px_0()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_search(window, cx);
                                cx.notify();
                            })),
                    ),
            );
        } else {
            header = header.child(div().flex_1());
        }
        header = header.child(
            tag(
                "vertical-tool-search",
                glyph::icon("search", if searching { rgb(0xFFFFFF) } else { p.ink }),
                searching,
                p,
            )
            .size(px(28.))
            .px_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(move |_, cx| {
                cx.new(|_| multi::Hint(t(lang, "search.placeholder").to_owned()))
                    .into()
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.vertical.popup = None;
                if this.vertical.search_open || this.search_focused || !this.query.is_empty() {
                    this.cancel_search(window, cx);
                } else {
                    if this.multi {
                        this.toggle_multi(cx);
                    }
                    this.toggle_search(window, cx);
                }
                cx.notify();
            })),
        );
        header.children(self.dav_transfer_buttons(true, lang, p, cx))
    }

    fn clear_vertical_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical.popup = None;
        self.filter = None;
        self.code_only = false;
        self.category_filter = None;
        self.favorites_only = false;
        self.date_fold = false;
        self.selected_date = Range::Today;
        self.cancel_search(window, cx);
        self.vertical.reset();
        cx.notify();
    }

    fn vertical_popup(&self, popup: Popup, frame: &Frame, cx: &Context<Self>) -> Stateful<Div> {
        let p = frame.palette;
        let lang = frame.lang;
        let mut panel = div()
            .id("vertical-filter-popup")
            .absolute()
            .top(px(CONTEXT_TOP - 1.))
            .left(px(if popup == Popup::Type {
                CARD_LEFT
            } else {
                122.
            }))
            .w(px(if popup == Popup::Type {
                CARD_WIDTH
            } else {
                208.
            }))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(rs(10.))
            .bg(p.card)
            .border_1()
            .border_color(p.rope)
            .shadow_md()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(11.)).text_color(p.ink_soft).child(t(
                lang,
                if popup == Popup::Type {
                    "rope.vertical.type"
                } else {
                    "rope.vertical.category"
                },
            )));
        if popup == Popup::Type {
            let mut options = div().flex().gap_1();
            for (kind, code, key) in TYPES {
                options = options.child(
                    tag(
                        ElementId::Name(format!("vertical-kind-{key}").into()),
                        div().truncate().child(t(lang, key)),
                        self.filter == kind && self.code_only == code,
                        p,
                    )
                    .flex_1()
                    .min_w_0()
                    .h(px(26.))
                    .px_0()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = kind;
                        this.code_only = code;
                        this.vertical.popup = None;
                        cx.notify();
                    })),
                );
            }
            panel = panel.child(options);
        } else {
            let mut choices = div()
                .id("vertical-category-list")
                .max_h(px(260.))
                .track_scroll(&self.vertical.menu_scroll)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    tag(
                        "vertical-category-all",
                        t(lang, "rope.dock.all"),
                        self.category_filter.is_none(),
                        p,
                    )
                    .justify_start()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.category_filter = None;
                        this.vertical.popup = None;
                        cx.notify();
                    })),
                );
            for category in &self.categories {
                let id = category.id;
                let count = self
                    .items
                    .iter()
                    .filter(|item| item.category_id == Some(id))
                    .count();
                let label = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(crate::category::color_of(category.color))),
                    )
                    .child(div().flex_1().truncate().child(category.name.clone()))
                    .child(div().text_size(px(10.)).child(count.to_string()));
                choices = choices.child(
                    tag(
                        ("vertical-category", id as u64),
                        label,
                        self.category_filter == Some(id),
                        p,
                    )
                    .w_full()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_category_filter(id, cx);
                        this.vertical.popup = None;
                        cx.notify();
                    })),
                );
            }
            panel = panel.child(choices).child(crate::category::add_pill(
                lang,
                p,
                cx.listener(|this, _, window, cx| {
                    this.vertical.popup = None;
                    this.open_cat_manager(window, cx);
                }),
            ));
        }
        panel
    }

    pub(super) fn vertical_empty(&self, frame: &Frame, cx: &Context<Self>) -> Div {
        let p = frame.palette;
        let lang = frame.lang;
        let today = self.date_fold && self.selected_date == Range::Today;
        div()
            .absolute()
            .left(px(CARD_LEFT))
            .top(px(46.))
            .w(px(CARD_WIDTH))
            .h(px(118.))
            .child(
                div()
                    .size_full()
                    .px_3()
                    .rounded(rs(10.))
                    .border_1()
                    .border_color(p.rope)
                    .bg(with_alpha(p.card, 246))
                    .shadow_sm()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .child(div().text_size(px(13.)).text_color(p.ink).child(t(
                        lang,
                        if today {
                            "rope.vertical.today_empty"
                        } else {
                            "rope.vertical.no_match"
                        },
                    )))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.ink_soft)
                            .child(t(lang, "rope.vertical.empty_hint")),
                    )
                    .child(
                        tag(
                            "vertical-empty-action",
                            t(
                                lang,
                                if today {
                                    "rope.vertical.recent"
                                } else {
                                    "rope.vertical.clear_filters"
                                },
                            ),
                            false,
                            p,
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| this.swallow_blank = true),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if today {
                                    this.select_date(Range::Recent);
                                } else {
                                    this.clear_vertical_filters(window, cx);
                                }
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(paper::peg(frame, CARD_LEFT, 118.))
    }
}
