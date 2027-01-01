//! 状态筛选的挂卡和单卡操作，不注册普通卡片的动作或快捷槽。
use super::*;
use clip_core::model::Kind;
use clip_store::db::item::TrashCard;
use gpui_kit::prelude::FluentBuilder;
use std::{collections::BTreeMap, time::Duration};
use ui_kit::i18n::t;

pub(super) const HOVER_DELAY: Duration = Duration::from_millis(280);
const CONFIRM_WINDOW: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusAction {
    Clean(u64),
    Restore(u64, i64),
    Purge(u64, i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardStatus {
    Invalid,
    Deleted,
}

impl CardStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Invalid => "rope.filter.invalid",
            Self::Deleted => "rope.filter.deleted",
        }
    }
}

#[derive(Default)]
pub(crate) struct StatusFilter {
    selected: Option<CardStatus>,
    invalid: BTreeMap<u64, (Kind, String)>,
    deleted: Vec<TrashCard>,
    deleted_loaded: bool,
    deleted_count: usize,
    offset: f32,
    limit: f32,
    menu: bool,
    over_trigger: bool,
    over_menu: bool,
    hover_task: Option<Task<()>>,
    armed: Option<(StatusAction, Instant)>,
    busy: bool,
    failed: Option<StatusAction>,
    pub(crate) sample_generation: u64,
}

impl StatusFilter {
    pub(crate) fn active(&self) -> bool {
        self.selected.is_some()
    }
    pub(crate) fn unavailable(&self, id: u64) -> bool {
        self.invalid.contains_key(&id)
    }
    pub(crate) fn has_invalid(&self) -> bool {
        !self.invalid.is_empty()
    }
    pub(crate) fn show_deleted(&self) -> bool {
        self.selected == Some(CardStatus::Deleted)
    }
    pub(crate) fn close_menu(&mut self) -> bool {
        self.hover_task = None;
        self.over_trigger = false;
        self.over_menu = false;
        std::mem::take(&mut self.menu)
    }
    pub(crate) fn clear(&mut self) {
        self.selected = None;
        self.close_menu();
        self.deleted.clear();
        self.deleted_loaded = false;
        self.armed = None;
        self.failed = None;
    }
    pub(crate) fn update_sample(
        &mut self,
        invalid: BTreeMap<u64, (Kind, String)>,
        deleted_count: usize,
        deleted: Option<Vec<TrashCard>>,
    ) -> bool {
        let changed = self.invalid != invalid || self.deleted_count != deleted_count;
        self.invalid = invalid;
        self.deleted_count = deleted_count;
        if self.show_deleted()
            && let Some(deleted) = deleted
        {
            let rows_changed = !self.deleted_loaded || self.deleted != deleted;
            self.deleted = deleted;
            self.deleted_loaded = true;
            return rows_changed || changed;
        }
        changed
    }
}

impl LineView {
    fn run_status_action(&mut self, action: StatusAction, cx: &mut Context<Self>) {
        let state = &mut self.status_filter;
        if state.busy {
            return;
        }
        state.failed = None;
        if !matches!(action, StatusAction::Restore(..)) {
            let now = Instant::now();
            if !state.armed.is_some_and(|(armed, at)| armed == action && now.duration_since(at) < CONFIRM_WINDOW) {
                state.armed = Some((action, now));
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(CONFIRM_WINDOW).await;
                    let _ = view.update(cx, |view, cx| {
                        if view.status_filter.armed == Some((action, now)) {
                            view.status_filter.armed = None;
                            cx.notify();
                        }
                    });
                }).detach();
                cx.notify();
                return;
            }
        }
        state.armed = None;
        state.busy = true;
        cx.spawn(async move |view, cx| {
            let changed = cx.background_executor().spawn(async move {
                let changed = matches!(clip_store::db::with(|db| match action {
                    StatusAction::Clean(id) => db.delete_invalid_card(id),
                    StatusAction::Restore(id, rev) => db.finish_trash_items(&[(id, rev)], true),
                    StatusAction::Purge(id, rev) => db.finish_trash_items(&[(id, rev)], false),
                }), Some(Ok(true)));
                if changed && !matches!(action, StatusAction::Purge(..)) {
                    clip_store::history::reload_from_disk();
                }
                changed
            }).await;
            let _ = view.update(cx, |view, cx| {
                let state = &mut view.status_filter;
                state.busy = false;
                state.sample_generation = state.sample_generation.wrapping_add(1);
                if changed {
                    match action {
                        StatusAction::Clean(id) => { state.invalid.remove(&id); }
                        StatusAction::Restore(id, _) | StatusAction::Purge(id, _) => {
                            state.deleted.retain(|card| card.id != id);
                            state.deleted_count = state.deleted_count.saturating_sub(1);
                        }
                    }
                    view.items = clip_store::history::store().lock().unwrap().clone();
                    view.reset_search_results();
                } else {
                    state.failed = Some(action);
                }
                view.invalidate_dav_panels(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(crate) fn invalid_status_cards() -> BTreeMap<u64, (Kind, String)> {
        let media = clip_store::history::store()
            .lock()
            .unwrap()
            .iter()
            .filter(|item| item.pending_files == 0 && matches!(item.kind, Kind::Image | Kind::File))
            .cloned()
            .collect::<Vec<_>>();
        media
            .into_iter()
            .filter(clip_store::item_file_invalid)
            .map(|item| (item.id, (item.kind, item.text)))
            .collect()
    }

    fn status_menu_hover(&mut self, panel: bool, over: bool, cx: &mut Context<Self>) {
        let state = &mut self.status_filter;
        if panel {
            state.over_menu = over;
        } else {
            state.over_trigger = over;
        }
        let show = state.over_menu || state.over_trigger;
        state.hover_task = None;
        if show == state.menu {
            return;
        }
        state.hover_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(if show {
                    HOVER_DELAY
                } else {
                    Duration::from_millis(160)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if clip_win::win_frame::rope_intent_shown() {
                    view.status_filter.menu = show;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn choose_normal_type(&mut self, kind: Option<Kind>, code: bool) {
        self.status_filter.clear();
        self.filter = kind;
        self.code_only = code;
        self.page = 0;
        self.scroll_offset = 0.;
        self.scroll_target = 0.;
        self.vertical.reset();
    }

    fn choose_card_status(
        &mut self,
        status: CardStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_paper(cx);
        self.cancel_search(window, cx);
        self.choose_normal_type(None, false);
        self.favorites_only = false;
        self.category_filter = None;
        self.date_fold = false;
        self.multi = false;
        self.selected.clear();
        self.hovered = None;
        self.status_filter.selected = Some(status);
        self.status_filter.offset = 0.;
        self.invalidate_dav_panels(cx);
        cx.notify();
    }

    pub(super) fn status_filter_buttons(&self, lang: Lang, p: Palette, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        [
            (CardStatus::Invalid, self.status_filter.invalid.len()),
            (CardStatus::Deleted, self.status_filter.deleted_count),
        ]
        .into_iter()
        .filter(|&(_, count)| count > 0)
        .map(|(status, count)| {
            dock::dock_icon_button(status.label(), p, self.status_filter.selected == Some(status))
                .flex_none()
                .child(format!("{} · {count}", t(lang, status.label())))
                .on_click(cx.listener(move |view, _, window, cx| view.choose_card_status(status, window, cx)))
        })
        .collect()
    }

    pub(super) fn vertical_type_filter(&self, lang: Lang, p: Palette, cx: &Context<Self>) -> Div {
        let active = self.status_filter.active() || self.filter.is_some() || self.status_filter.menu;
        let button = vertical::signs::tag(
            "rope-type-filter",
            vertical::glyph::icon("filter", if active { rgb(0xffffff) } else { p.ink }),
            active,
            p,
        )
        .w(px(28.))
        .px_0()
        .occlude()
        .on_hover(cx.listener(|this, over, _, cx| this.status_menu_hover(false, *over, cx)))
        .tooltip(move |_, cx| cx.new(|_| multi::Hint(t(lang, "rope.filter.title").to_owned())).into())
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.swallow_blank = true))
        .on_click(cx.listener(|this, _, _, cx| {
            this.vertical.close_popup();
            this.status_filter.hover_task = None;
            this.status_filter.menu = !this.status_filter.menu;
            cx.notify();
        }));
        let mut wrapper = div().relative().flex_none().child(button);
        if self.status_filter.menu {
            let menu = div()
                .id("rope-type-options")
                .absolute()
                .left_0()
                .top_full()
                .w(px(220.))
                .p_1()
                .flex()
                .flex_wrap()
                .gap_1()
                .items_center()
                .border_1()
                .border_color(p.rope)
                .rounded(rs(8.))
                .bg(p.card)
                .shadow_md()
                .block_mouse_except_scroll()
                .on_hover(cx.listener(|this, over, _, cx| this.status_menu_hover(true, *over, cx)))
                .children(vertical::TYPES.into_iter().map(|(kind, code, key)| {
                    dock::dock_icon_button(
                        key, p, !self.status_filter.active() && self.filter == kind && self.code_only == code,
                    )
                    .child(t(lang, key))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_normal_type(kind, code);
                        cx.notify();
                    }))
                }))
                .children(self.status_filter_buttons(lang, p, cx));
            wrapper = wrapper.child(menu);
        }
        wrapper
    }

    pub(super) fn scroll_status_cards(&mut self, delta: f32, cx: &mut Context<Self>) {
        let state = &mut self.status_filter;
        state.offset = (state.offset - delta).clamp(0., state.limit);
        cx.notify();
    }

    pub(crate) fn scroll_status_home(&mut self, cx: &mut Context<Self>) {
        self.status_filter.offset = 0.;
        cx.notify();
    }

    pub(super) fn render_status_cards(
        &mut self,
        mut layer: Div,
        frame: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(status) = self.status_filter.selected else {
            return layer;
        };
        let vertical = frame.prefs.line_layout == clip_core::vertical::Layout::Vertical;
        self.card_centers.clear();
        self.card_bounds.clear();
        self.hovered = None;
        clip_win::global_click::set_bead_target(None);
        let size = window.viewport_size();
        let count = if status == CardStatus::Invalid {
            self.status_filter.invalid.len()
        } else {
            self.status_filter.deleted.len()
        };
        self.rows_total = count;
        use clip_core::vertical::{CARD_LEFT, CARD_WIDTH, GAP, LIST_BOTTOM, LIST_TOP};
        let vertical_height = 76.;
        let (extent, stride, card_length) = if vertical {
            ((size.height.as_f32() - LIST_TOP - LIST_BOTTOM).max(1.), vertical_height + GAP, vertical_height)
        } else {
            (frame.stage_w, frame.pitch, cs(180.).as_f32())
        };
        let used = count.saturating_sub(1) as f32 * stride + card_length;
        let inset = if vertical { 8. } else { ((extent - used) / 2.).max(0.) };
        let state = &mut self.status_filter;
        state.limit = (used + if vertical { 2. * inset } else { 0. } - extent).max(0.);
        state.offset = state.offset.min(state.limit);
        let first = ((state.offset - inset) / stride).floor().max(0.) as usize;
        let last = ((state.offset + extent) / stride).ceil() as usize;
        let mut list = div()
            .absolute()
            .left(px(if vertical { 0. } else { EDGE_PAD }))
            .right(px(if vertical { 0. } else { EDGE_PAD }))
            .top(px(if vertical { LIST_TOP } else { 0. }))
            .bottom(px(if vertical { LIST_BOTTOM } else { 0. }))
            .overflow_hidden();
        let mut invalid = state.invalid.iter().rev().skip(first);
        if count == 0 {
            let key = if status == CardStatus::Deleted && !state.deleted_loaded {
                "rope.filter.loading"
            } else {
                "rope.filter.empty"
            };
            list = list.child(
                div().absolute().left(px(16.)).top(px(if vertical { 0. } else { 98. }))
                    .p_2()
                    .text_size(px(11.))
                    .text_color(frame.palette.ink_soft)
                    .child(t(frame.lang, key)),
            );
        }
        for index in first..last.min(count) {
            let (kind, title, action, restore) = match status {
                CardStatus::Invalid => {
                    let Some((&id, (kind, title))) = invalid.next() else {
                        break;
                    };
                    (*kind, clip_store::privacy::display(title).into_owned(), StatusAction::Clean(id), None)
                }
                CardStatus::Deleted => {
                    let card = &state.deleted[index];
                    (
                        Kind::from_code(card.kind),
                        clip_store::privacy::display(&card.title).into_owned(),
                        StatusAction::Purge(card.id, card.revision),
                        Some(StatusAction::Restore(card.id, card.revision)),
                    )
                }
            };
            let pos = px(inset + index as f32 * stride - state.offset);
            let failed = state.failed == Some(action) || restore.is_some_and(|restore| state.failed == Some(restore));
            let card = status_card(status, kind, title, vertical, frame.lang, frame.palette)
                .child(div().absolute().top(px(8.)).right(px(if vertical { 14. } else { 8. }))
                    .flex().gap(px(4.))
                    .children(restore.map(|action| status_action_button(action, state, frame, cx)))
                    .child(status_action_button(action, state, frame, cx)))
                .children(failed.then(|| div().text_size(px(10.)).text_color(frame.palette.accent)
                    .truncate().child(t(frame.lang, "rope.pocket.failed"))))
                .absolute();
            list = list.child(if vertical {
                card.top(pos).left(px(CARD_LEFT)).w(px(CARD_WIDTH)).h(px(vertical_height))
                    .child(vertical::paper::peg(frame, CARD_LEFT, vertical_height))
            } else {
                let y = hanging_card_y(EDGE_PAD + pos.as_f32() + card_length / 2., frame.width);
                card.left(pos).top(y).w(cs(180.)).h(cs(204.))
                    .child(clip::peg(frame.palette, frame.clip_style))
            });
        }
        if vertical {
            layer = layer
                .child(vertical::paper::rope(frame.palette))
                .child(list);
            layer = self.vertical_signs(layer, frame, window, false, cx);
            self.render_shared_overlays(layer, frame, window, cx)
        } else {
            layer = layer.child(list);
            let layer =
                self.render_card_toolbar(layer, frame, None, Instant::now(), false, window, cx);
            self.render_dock_and_overlays(layer, frame, 0, window, cx)
        }
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn deleted_rows_are_only_kept_while_the_deleted_filter_is_active() {
    let mut state = StatusFilter::default();
    let deleted = vec![TrashCard {
        id: 7,
        revision: 2,
        kind: 0,
        title: "clip".into(),
    }];
    state.selected = Some(CardStatus::Deleted);
    assert!(state.update_sample(BTreeMap::new(), 1, Some(deleted.clone())));
    assert!(state.deleted_loaded);
    assert_eq!(state.deleted.len(), 1);
    state.clear();
    assert!(!state.update_sample(BTreeMap::new(), 1, Some(deleted)));
    assert!(state.deleted.is_empty());
    assert!(!state.deleted_loaded);
}

fn status_card(status: CardStatus, kind: Kind, title: String, vertical: bool, lang: Lang, p: Palette) -> Div {
    let (icon, edge) = match status {
        CardStatus::Invalid => ("⚠", p.peg_top),
        CardStatus::Deleted => ("×", p.accent),
    };
    let kind = t(
        lang,
        match kind {
            Kind::Text => "card.text",
            Kind::Image => "rope.menu.image",
            Kind::File => "rope.menu.file",
            Kind::Color => "card.color",
            Kind::Link => "rope.menu.link",
        },
    );
    let title = if vertical { title.lines().next().unwrap_or(kind) } else { title.as_str() };
    let title = if title.trim().is_empty() { kind } else { title };
    div()
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .px(px(12.))
        .rounded(rs(10.))
        .border_1()
        .border_l(px(3.))
        .border_color(edge)
        .bg(clip::mix(p.card, edge, 0.10))
        .text_color(p.ink)
        .shadow_sm()
        .child(
            div()
                .pr(px(if vertical { 58. } else { 0. }))
                .text_size(px(10.))
                .truncate()
                .child(format!("{icon} {} · {kind}", t(lang, status.label()))),
        )
        .child(
            div().text_size(px(12.))
                .when(vertical, |text| text.truncate())
                .when(!vertical, |text| text.line_clamp(4).overflow_hidden())
                .child(title.to_owned()),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn status_action_button(action: StatusAction, state: &StatusFilter, frame: &Frame, cx: &Context<LineView>) -> Stateful<Div> {
    let p = frame.palette;
    let lang = frame.lang;
    let armed = state.armed.is_some_and(|(armed, _)| armed == action);
    let (id, verb, icon, label, ink) = match action {
        StatusAction::Restore(id, _) => (id, "restore", "restore", "rope.pocket.restore", p.ink),
        StatusAction::Clean(id) => (id, "clean", "trash", "rope.filter.clean_card", p.accent),
        StatusAction::Purge(id, _) => (id, "purge", "trash", "rope.pocket.purge", p.accent),
    };
    let label = t(lang, if armed { "rope.pocket.confirm" } else { label });
    div()
        .id(ElementId::Name(format!("status-{verb}-{id}").into()))
        .size(px(22.))
        .flex().items_center().justify_center()
        .rounded(rs(6.)).border_1()
        .border_color(if armed { p.accent } else { p.rope })
        .bg(if armed { p.accent } else { p.card })
        .child(ui_card::glyph::draw(ui_card::glyph::IconSize::Compact,if armed { "check" } else { icon }, if armed { rgb(0xffffff) } else { ink }))
        .tooltip(move |_, cx| cx.new(|_| multi::Hint(label.to_owned())).into())
        .when(state.busy, |button| button.opacity(0.5))
        .when(!state.busy, |button| button.cursor_pointer()
            .hover(move |s| s.border_color(ink).shadow_sm())
            .active(|s| s.opacity(0.75))
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                if event.click_count() == 1 {
                    view.run_status_action(action, cx);
                }
            })))
}
