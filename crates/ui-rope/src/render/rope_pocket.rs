//! 绳尾布袋：按需读取已删卡片和失效引用。

use super::*;
use clip_core::model::Kind;
use clip_store::db::item::TrashCard;
use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::prelude::FluentBuilder;
use ui_kit::i18n::t;

const SIZE: f32 = 36.;
const RIGHT: f32 = 14.;
const BOTTOM: f32 = 10.;
const LIP: f32 = 54.;
const HEIGHT: f32 = 230.;

enum Purge {
    Row(u64, i64),
    All(Vec<(u64, i64)>),
}

#[derive(Default)]
pub(crate) struct RopePocket {
    entered: Option<Instant>,
    slide: Option<slide::Slide>,
    deleted: Vec<TrashCard>,
    invalid: Vec<(Kind, String)>,
    armed: Option<Purge>,
    failed: bool,
    scroll: Option<ScrollHandle>,
}

impl RopePocket {
    fn has_rows(&self) -> bool {
        !self.deleted.is_empty() || !self.invalid.is_empty()
    }

    pub(crate) fn showing(&self) -> bool {
        self.entered.is_some() && self.has_rows()
    }

    pub(in crate::render) fn scroll_by(&self, delta: f32) {
        if let Some(handle) = &self.scroll {
            let offset = handle.offset();
            handle.set_offset(point(offset.x, (offset.y + px(delta)).clamp(-handle.max_offset().y, px(0.))));
        }
    }

    pub(crate) fn close(&mut self) {
        self.entered = None;
        self.armed = None;
        self.failed = false;
    }
}

impl LineView {
    fn pocket_available(&self) -> bool {
        clip_win::win_frame::rope_intent_shown()
            && self.menu.is_none()
            && !self.cat_manager
            && self.cat_pick.is_none()
            && self.note_target.is_none()
            && !crate::hooks::preview::is_open()
    }

    fn invalid_pocket_media() -> Vec<(Kind, String)> {
        Self::invalid_status_cards().into_iter().rev().map(|(_, (kind, title))| {
            (kind, clip_store::privacy::display(&title).into_owned())
        }).collect()
    }

    fn load_pocket(&self, cx: &mut Context<Self>) {
        let Some(ticket) = self.pocket.entered else {
            return;
        };
        cx.spawn(async move |view, cx| {
            let (deleted, invalid) = cx
                .background_executor()
                .spawn(async {
                    let deleted = clip_store::db::with(|db| db.trash_cards())
                        .and_then(Result::ok)
                        .unwrap_or_default();
                    let invalid = Self::invalid_pocket_media();
                    (deleted, invalid)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.pocket.entered == Some(ticket) {
                    view.pocket.deleted = deleted;
                    view.pocket.invalid = invalid;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn finish_pocket(&mut self, id: u64, revision: i64, restore: bool, cx: &mut Context<Self>) {
        if !restore
            && !matches!(self.pocket.armed, Some(Purge::Row(a, b)) if (a, b) == (id, revision))
        {
            self.pocket.armed = Some(Purge::Row(id, revision));
            self.pocket.failed = false;
            cx.notify();
            return;
        }
        self.apply_pocket(&[(id, revision)], restore, cx);
    }

    fn finish_pocket_all(&mut self, restore: bool, cx: &mut Context<Self>) {
        let cards = self
            .pocket
            .deleted
            .iter()
            .map(|card| (card.id, card.revision))
            .collect::<Vec<_>>();
        if !restore {
            if let Some(Purge::All(confirmed)) = self.pocket.armed.take() {
                self.apply_pocket(&confirmed, false, cx);
            } else {
                self.pocket.armed = Some(Purge::All(cards));
                self.pocket.failed = false;
                cx.notify();
            }
            return;
        }
        self.apply_pocket(&cards, true, cx);
    }

    fn apply_pocket(&mut self, cards: &[(u64, i64)], restore: bool, cx: &mut Context<Self>) {
        self.pocket.armed = None;
        let changed = matches!(
            clip_store::db::with(|db| db.finish_trash_items(cards, restore)),
            Some(Ok(true))
        );
        self.pocket.failed = !changed;
        if changed {
            let ids = cards.iter().map(|&(id, _)| id).collect::<HashSet<_>>();
            self.pocket.deleted.retain(|item| !ids.contains(&item.id));
            if restore {
                clip_store::history::reload_from_disk();
                self.items = clip_store::history::store().lock().unwrap().clone();
                self.reset_search_results();
            }
        }
        self.invalidate_dav_panels(cx);
        self.load_pocket(cx);
        cx.notify();
    }

    pub(super) fn render_rope_pocket(
        &mut self,
        frame: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = frame.palette;
        let lang = frame.lang;
        let vertical = frame.prefs.line_layout == clip_core::vertical::Layout::Vertical;
        let margin = if vertical { clip_core::vertical::WINDOW_WIDTH - clip_core::vertical::CARD_RIGHT } else { RIGHT };
        let button_size = if vertical { 34. } else { SIZE };
        let bottom_margin = if vertical { 12. } else { BOTTOM };
        let width = (frame.width - px(2. * margin)).min(px(362.));
        let height = window.viewport_size().height;
        let right = frame.width - px(margin);
        let bottom = height - px(bottom_margin);
        let panel_bottom = height - px(LIP);
        let available = self.pocket_available();
        if !available || !window.is_window_hovered() {
            self.pocket.close();
        }
        let shown = self.pocket.showing();
        let now = Instant::now();
        let (progress, moving) = self
            .pocket
            .slide
            .get_or_insert_with(|| slide::Slide::new(0., now))
            .update(
                f32::from(shown),
                now,
                frame.prefs.reduced_motion || !available,
            );
        if moving {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }

        let movement = cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
            let pos = event.position;
            let trigger = pos.x >= right - px(button_size)
                && pos.x <= right
                && pos.y >= bottom - px(button_size)
                && pos.y <= bottom;
            let in_panel = pos.x >= right - width
                && pos.x <= right
                && pos.y >= panel_bottom - px(HEIGHT)
                && pos.y <= bottom - px(button_size);
            if view.pocket_available() && (trigger || (view.pocket.showing() && in_panel)) {
                if view.pocket.entered.is_none() && event.pressed_button.is_none() {
                    view.pocket.entered = Some(Instant::now());
                    view.pocket.deleted.clear();
                    view.pocket.invalid.clear();
                    view.pocket.scroll = Some(ScrollHandle::new());
                    let ticket = view.pocket.entered;
                    cx.spawn(async move |view, cx| {
                        cx.background_executor().timer(super::status_filter::HOVER_DELAY).await;
                        let _ = view.update(cx, |view, cx| {
                            if view.pocket.entered == ticket && view.pocket_available() {
                                view.load_pocket(cx);
                            }
                        });
                    }).detach();
                }
            } else if view.pocket.entered.is_some() {
                view.pocket.close();
                cx.notify();
            }
        });
        let mut layer = div().absolute().inset_0().child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            movement(event, window, cx);
                        }
                    })
                },
            )
            .absolute()
            .inset_0(),
        );
        if progress > 0. {
            let mut rows = div().flex().flex_col().gap(px(4.)).px(px(10.)).py(px(6.));
            if !self.pocket.deleted.is_empty() {
                rows = rows.child(pocket_heading(
                    t(lang, "rope.pocket.deleted"),
                    self.pocket.deleted.len(),
                    p.rope,
                    p,
                ));
                for card in &self.pocket.deleted {
                    let (id, revision) = (card.id, card.revision);
                    let armed = matches!(self.pocket.armed, Some(Purge::Row(a, b)) if (a, b) == (id, revision));
                    rows = rows.child(
                        pocket_row(Kind::from_code(card.kind), &card.title, lang, p)
                            .id(ElementId::Name(format!("pocket-row-{id}").into()))
                            .hover(move |s| s.bg(tint(p.card, p.rope, 0.24)).border_color(p.rope))
                            .child(
                                pocket_button(
                                    format!("restore-{id}"),
                                    t(lang, "rope.pocket.restore"),
                                    false,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.finish_pocket(id, revision, true, cx)
                                    },
                                )),
                            )
                            .child(
                                pocket_button(
                                    format!("purge-{id}"),
                                    t(
                                        lang,
                                        if armed {
                                            "rope.pocket.confirm"
                                        } else {
                                            "rope.pocket.purge"
                                        },
                                    ),
                                    true,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.finish_pocket(id, revision, false, cx)
                                    },
                                )),
                            ),
                    );
                }
            }
            if !self.pocket.invalid.is_empty() {
                rows = rows.child(pocket_heading(
                    t(lang, "rope.pocket.invalid"),
                    self.pocket.invalid.len(),
                    p.peg_top,
                    p,
                ));
                for (kind, title) in &self.pocket.invalid {
                    rows = rows.child(pocket_row(*kind, title, lang, p));
                }
            }
            let handle = self.pocket.scroll.clone().unwrap_or_default();
            let panel = div()
                .absolute()
                .right(px(margin))
                .bottom(px(LIP))
                .w(width)
                .h(px(HEIGHT * progress))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(rs(13.))
                .border_1()
                .border_color(p.rope)
                .bg(p.panel)
                .shadow_md()
                .opacity(progress)
                .text_size(fs(11.))
                .text_color(p.ink)
                .child(
                    div()
                        .h(px(34.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(px(10.))
                        .gap(px(5.))
                        .border_b_1()
                        .border_color(p.rope)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(t(lang, "rope.pocket.title")),
                        )
                        .children((!self.pocket.deleted.is_empty()).then(|| {
                            div()
                                .flex()
                                .gap(px(5.))
                                .child(
                                    pocket_button(
                                        "pocket-restore-all".into(),
                                        t(lang, "rope.pocket.restore_all"),
                                        false,
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, _, cx| view.finish_pocket_all(true, cx),
                                    )),
                                )
                                .child(
                                    pocket_button(
                                        "pocket-purge-all".into(),
                                        t(
                                            lang,
                                            if matches!(self.pocket.armed, Some(Purge::All(_))) {
                                                "rope.pocket.confirm_all"
                                            } else {
                                                "rope.pocket.purge_all"
                                            },
                                        ),
                                        true,
                                        p,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, _, cx| view.finish_pocket_all(false, cx),
                                    )),
                                )
                        })),
                )
                .children(self.pocket.failed.then(|| {
                    div()
                        .px(px(9.))
                        .text_color(p.accent)
                        .child(t(lang, "rope.pocket.failed"))
                }))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .id("rope-pocket-list")
                                .track_scroll(&handle)
                                .overflow_y_scroll()
                                .child(rows),
                        )
                        .child(
                            Scrollbar::new(&handle)
                                .mode(ScrollbarMode::Always)
                                .styles(|s| s.thumb(|s| s.width(px(5.)).bg(p.rope))),
                        ),
                );
            if shown {
                layer = layer.child(panel.block_mouse_except_scroll());
            } else {
                // 收拢时只保留外壳，已隐藏的按钮不接收点击。
                layer = layer.child(
                    div()
                        .absolute()
                        .right(px(margin))
                        .bottom(px(LIP))
                        .w(width)
                        .h(px(HEIGHT * progress))
                        .rounded(rs(13.))
                        .bg(p.panel)
                        .opacity(progress),
                );
            }
        }

        let label = t(lang, "rope.dock.settings_tab").to_string();
        let pocket = div()
            .relative()
            .w(px(17.))
            .h(px(13.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.peg_bottom)
            .child(
                div()
                    .absolute()
                    .left(px(2.))
                    .right(px(2.))
                    .top(px(3.))
                    .h(px(1.))
                    .bg(p.peg_bottom),
            )
            .child(
                div()
                    .absolute()
                    .right(px(3.))
                    .top(px(2.))
                    .size(px(4.))
                    .rounded_full()
                    .bg(p.accent),
            );
        layer.child(
            div()
                .absolute()
                .right(px(margin))
                .bottom(px(bottom_margin))
                .id("rope-settings-knot")
                .size(px(button_size))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if shown { p.accent } else { p.rope })
                .bg(frame.dock_bg)
                .shadow_sm()
                .block_mouse_except_scroll()
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent).shadow_md())
                .active(|s| s.opacity(0.82))
                .child(pocket)
                .children((!shown && self.dav_panels.pocket_count > 0)
                    .then(|| crate::multi::count_badge(self.dav_panels.pocket_count, p)))
                .children(cx.global::<crate::UpdateBadge>().0.then(|| {
                    div()
                        .absolute()
                        .top(px(2.))
                        .when(self.dav_panels.pocket_count == 0, |dot| dot.right(px(2.)))
                        .when(self.dav_panels.pocket_count > 0, |dot| dot.left(px(2.)))
                        .size(px(6.))
                        .rounded_full()
                        .bg(rgb(0xd7643e))
                }))
                .tooltip(move |_, cx| cx.new(|_| ui_card::cards::Hint(label.clone())).into())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.pocket.close();
                    cx.notify();
                    settings::open(cx);
                })),
        )
    }
}

fn pocket_row(kind: Kind, title: &str, lang: Lang, p: Palette) -> Div {
    let key = match kind {
        Kind::Text => "card.text",
        Kind::Link => "rope.menu.link",
        Kind::Color => "card.color",
        Kind::Image => "rope.menu.image",
        Kind::File => "rope.menu.file",
    };
    let kind = t(lang, key);
    let title = title
        .lines()
        .next()
        .filter(|line| !line.trim().is_empty())
        .unwrap_or(kind);
    div()
        .min_h(px(29.))
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(5.))
        .rounded(rs(5.))
        .bg(tint(p.card, p.rope, 0.10))
        .border_1()
        .border_color(tint(p.card, p.rope, 0.20))
        .child(div().flex_none().text_color(p.ink_soft).child(kind))
        .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
}

fn pocket_heading(label: &'static str, count: usize, peg: Rgba, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(4.))
        .child(
            div()
                .w(px(7.))
                .h(px(11.))
                .rounded(px(2.))
                .bg(peg)
                .border_b_2()
                .border_color(p.peg_bottom),
        )
        .child(
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(p.card)
                .text_color(p.ink)
                .child(format!("{label} · {count}")),
        )
        .child(div().flex_1().h(px(1.)).bg(tint(p.panel, p.rope, 0.65)))
}

fn tint(base: Rgba, color: Rgba, amount: f32) -> Rgba {
    let mix = |a, b| a + (b - a) * amount;
    Rgba {
        r: mix(base.r, color.r),
        g: mix(base.g, color.g),
        b: mix(base.b, color.b),
        a: base.a,
    }
}

fn pocket_button(id: String, label: &'static str, danger: bool, p: Palette) -> Stateful<Div> {
    let edge = if danger { p.accent } else { p.rope };
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .px(px(6.))
        .py(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(tint(p.card, edge, 0.55))
        .bg(tint(p.card, edge, 0.10))
        .text_color(p.ink)
        .cursor_pointer()
        .hover(move |s| s.bg(tint(p.card, edge, 0.25)).border_color(edge))
        .active(move |s| s.bg(tint(p.card, edge, 0.36)))
        .child(label)
}
