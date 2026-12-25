//! 透明右缘绳窗，复用横版的卡片动作与浮层。
use super::*;
use clip_core::{
    model::{ClipItem, Kind},
    vertical::*,
};
use ui_kit::{i18n::t, theme::with_alpha};

pub(crate) mod glyph;
mod paper;
mod signs;

/// 三次贝塞尔 (.33,.30,.67,1)，横轴线性，移动在尾段减速。
fn scroll_ease(t: f32) -> f32 {
    let u = 1. - t;
    3. * u * u * t * 0.30 + 3. * u * t * t + t.powi(3)
}

/// 连续刻度缩短过渡时间，单格仍移动同样距离。
fn wheel_duration(interval: f32) -> f32 {
    0.13 + 0.07 * ((interval - 0.02) / 0.06).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::{scroll_ease, wheel_duration};

    #[test]
    fn rapid_detents_shorten_the_transition() {
        assert!(wheel_duration(0.035) < wheel_duration(0.08));
        assert_eq!(wheel_duration(0.), wheel_duration(0.02));
        assert_eq!(wheel_duration(1.), wheel_duration(0.08));
    }

    #[test]
    fn wheel_bezier_settles_without_overshoot() {
        assert_eq!(scroll_ease(0.), 0.);
        assert_eq!(scroll_ease(1.), 1.);
        assert!((1..=100).all(|t| scroll_ease(t as f32 / 100.) > scroll_ease((t - 1) as f32 / 100.)));
        assert!(1. - scroll_ease(0.9) < scroll_ease(0.1));
    }
}

pub(in crate::render) const TYPES: [(Option<Kind>, bool, &str); 7] = [
    (None, false, "rope.dock.all"),
    (Some(Kind::Text), false, "card.text"),
    (Some(Kind::Link), false, "rope.menu.link"),
    (Some(Kind::Color), false, "card.color"),
    (Some(Kind::Text), true, "card.code"),
    (Some(Kind::Image), false, "rope.menu.image"),
    (Some(Kind::File), false, "rope.menu.file"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Popup {
    Type,
    Category,
}

#[derive(PartialEq, Eq)]
struct Filters {
    kind: Option<Kind>,
    code: bool,
    favorites: bool,
    category: Option<i64>,
    date: Option<Range>,
    query: String,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct HeightKey(u64, u64, bool, bool);

pub(crate) struct VerticalState {
    pub(crate) layout: Layout,
    offset: f32,
    maximum: f32,
    target: f32,
    scroll_start: Option<(Instant, f32, f32)>,
    last_wheel: Option<Instant>,
    bead_until: Option<Instant>,
    bead_task: Option<Task<()>>,
    bead_grabbed: bool,
    bead_press: Option<slide::Slide>,
    popup: Option<Popup>,
    pub(crate) search_open: bool,
    menu_scroll: ScrollHandle,
    context_slide: Option<slide::Slide>,
    filters: Option<Filters>,
    heights: HashMap<HeightKey, f32>,
    text: HashMap<(u64, u64), Option<String>>,
    text_loading: bool,
    drop_scroll: ScrollHandle,
    typography: (u8, u8, String, bool),
    hovered_at: Option<Instant>,
    pub(crate) selected_at: HashMap<u64, Instant>,
    visible_since: Option<Instant>,
}

impl VerticalState {
    pub(crate) fn new(layout: Layout) -> Self {
        Self {
            layout,
            offset: 0.,
            maximum: 0.,
            target: 0.,
            scroll_start: None,
            last_wheel: None,
            bead_until: None,
            bead_task: None,
            bead_grabbed: false,
            bead_press: None,
            popup: None,
            search_open: false,
            menu_scroll: ScrollHandle::new(),
            context_slide: None,
            filters: None,
            heights: HashMap::new(),
            text: HashMap::new(),
            text_loading: false,
            drop_scroll: ScrollHandle::new(),
            typography: (0, 0, String::new(), false),
            hovered_at: None,
            selected_at: HashMap::new(),
            visible_since: None,
        }
    }

    pub(crate) fn close_popup(&mut self) -> bool {
        self.popup.take().is_some()
    }

    fn reset(&mut self) {
        self.offset = 0.;
        self.target = 0.;
        self.scroll_start = None;
        self.last_wheel = None;
        self.bead_until = None;
        self.bead_task = None;
        self.bead_grabbed = false;
        self.bead_press = None;
    }
}

impl LineView {
    fn scroll_vertical_to_top(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.vertical;
        if state.bead_grabbed || (state.offset <= 0. && state.target <= 0.) {
            return;
        }
        if app_state::read(cx).settings.reduced_motion || state.offset <= 0. {
            state.reset();
        } else {
            state.target = 0.;
            state.scroll_start = Some((Instant::now(), state.offset, 0.32));
        }
        cx.notify();
    }

    pub(crate) fn drag_vertical_bead(&mut self, fraction: f32, held: bool, cx: &mut Context<Self>) {
        let state = &mut self.vertical;
        if state.layout != Layout::Vertical || !clip_win::win_frame::rope_intent_shown() {
            state.bead_grabbed = false;
            return;
        }
        if held && !state.bead_grabbed {
            self.hovered = None;
            self.drag_origin = None;
            state.hovered_at = None;
        }
        let next = fraction * state.maximum;
        if state.offset != next || state.bead_grabbed != held {
            state.offset = next;
            state.target = next;
            state.scroll_start = None;
            state.bead_grabbed = held;
            state.last_wheel = None;
            cx.notify();
        }
    }

    pub(crate) fn vertical_wheel(&mut self, delta: i32, cx: &mut Context<Self>) {
        let delta_px = delta as f32 * WHEEL_STEP / 120.;
        if self.dav_panels.scroll_by(delta_px) {
            cx.notify();
            return;
        }
        self.scroll_vertical(delta_px, delta % 120 == 0, cx);
    }

    pub(super) fn scroll_vertical(&mut self, delta_px: f32, stepped: bool, cx: &mut Context<Self>) {
        if self.vertical.layout != Layout::Vertical || self.vertical.bead_grabbed {
            return;
        }
        if self.cat_drag_card.is_some_and(|(_, _, _, _, moved)| moved) {
            let handle = &self.vertical.drop_scroll;
            handle.set_offset(point(
                (handle.offset().x + px(delta_px)).clamp(-handle.max_offset().x, px(0.)),
                px(0.),
            ));
            cx.notify();
            return;
        }
        if self.pocket.showing() {
            self.pocket.scroll_by(delta_px);
            cx.notify();
            return;
        }
        if self.vertical.popup == Some(Popup::Category) {
            let handle = &self.vertical.menu_scroll;
            handle.set_offset(point(
                px(0.),
                (handle.offset().y + px(delta_px)).clamp(-handle.max_offset().y, px(0.)),
            ));
            cx.notify();
            return;
        }
        if self.menu.is_some()
            || self.cat_manager
            || self.cat_pick.is_some()
            || self.note_target.is_some()
            || self.vertical.popup.is_some()
            || self.search_focused
            || crate::hooks::preview::is_open()
        {
            return;
        }
        let state = &mut self.vertical;
        // 反向输入立即从当前纸面位置起步，同向的连续刻度累加行程。
        let reversing = (state.target - state.offset) * delta_px > 0.;
        let base = if reversing {
            state.offset
        } else {
            state.target
        };
        let next = (base - delta_px).clamp(0., state.maximum);
        if next == state.target {
            return;
        }
        let now = Instant::now();
        state.target = next;
        if app_state::read(cx).settings.scroll_mode == "smooth"
            && !app_state::read(cx).settings.reduced_motion
            && stepped
        {
            let interval = state.last_wheel.replace(now).filter(|_| !reversing)
                .map_or(0.08, |last| now.saturating_duration_since(last).as_secs_f32());
            let duration = wheel_duration(interval);
            state.scroll_start = Some((now, state.offset, duration));
        } else {
            state.offset = next;
            state.scroll_start = None;
            state.last_wheel = None;
        }
        let delay = std::time::Duration::from_millis(850);
        state.bead_until = Some(now + delay);
        state.bead_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        cx.notify();
    }

    fn prepare_vertical_text(
        &mut self,
        frame: &Frame,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let keys: HashSet<_> = frame.visible_items[range]
            .iter()
            .flatten()
            .filter_map(|&i| {
                let item = &self.items[i];
                (item.kind == Kind::Text && !clip_store::privacy::hides(item.sensitive))
                    .then_some((item.id, item.content_hash))
            })
            .collect();
        self.vertical.text.retain(|key, _| keys.contains(key));
        if self.vertical.text_loading {
            return;
        }
        let pending: Vec<_> = keys
            .into_iter()
            .filter(|key| {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.vertical.text.entry(*key)
                {
                    entry.insert(None);
                    true
                } else {
                    false
                }
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        self.vertical.text_loading = true;
        cx.spawn(async move |view, cx| {
            let excerpts = cx
                .background_executor()
                .spawn(async move {
                    pending
                        .into_iter()
                        .filter_map(|key| {
                            let text = clip_store::history::full_text(key.0)?;
                            if clip_core::model::content_hash(Kind::Text, &text) != key.1 {
                                return None;
                            }
                            let prefix: String =
                                text.chars().take(768).take_while(|c| *c != '\0').collect();
                            let mut lines = prefix.lines();
                            let mut excerpt = lines.by_ref().take(6).collect::<Vec<_>>().join("\n");
                            if lines.next().is_some() || prefix.len() < text.len() {
                                excerpt.push('…');
                            }
                            Some((key, excerpt))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.vertical.text_loading = false;
                for (key, text) in excerpts {
                    if let Some(slot) = this.vertical.text.get_mut(&key) {
                        *slot = Some(text);
                        this.vertical.heights.retain(|height, _| height.0 != key.0);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_vertical(
        &mut self,
        mut layer: Div,
        frame: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = f32::from(frame.prefs.card_scale.clamp(80, 100)) / 100.;
        let font = f32::from(frame.prefs.font_scale) / 100.;
        let width = CARD_WIDTH;
        let stub =
            ui_card::NoteStyle::from_key(&frame.prefs.note_card_style) == ui_card::NoteStyle::Stub;
        let stub_extent = |item: &ClipItem| {
            if stub {
                item.note
                    .as_deref()
                    .filter(|note| !note.trim().is_empty())
                    .map_or(0., |note| {
                        ui_card::note::stub_extra_height(
                            &clip_store::privacy::display(note),
                            px(width),
                            !frame.needle.is_empty(),
                        )
                        .as_f32()
                    })
            } else {
                0.
            }
        };
        let left = CARD_LEFT;
        let p = frame.palette;
        self.vertical.selected_at.retain(|id, at| {
            self.multi && self.selected.contains(id) && at.elapsed().as_millis() < 180
        });
        let height = window.viewport_size().height.as_f32();
        let drag_targets = self.cat_drag_card.is_some_and(|(_, _, _, _, moved)| moved)
            && !self.categories.is_empty();
        let context = drag_targets || self.multi || self.date_fold;
        let now = Instant::now();
        let target_shift = if context { CONTEXT_SHIFT } else { 0. };
        let (shift, moving) = self
            .vertical
            .context_slide
            .get_or_insert_with(|| slide::Slide::with_duration(target_shift, now, CONTEXT_SECONDS))
            .update(target_shift, now, frame.prefs.reduced_motion);
        if moving {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        let list_top = LIST_TOP + shift;
        let viewport = (height - list_top - LIST_BOTTOM).max(0.);
        let key = Filters {
            kind: self.filter,
            code: self.code_only,
            favorites: self.favorites_only,
            category: self.category_filter,
            date: self.date_fold.then_some(self.selected_date),
            query: frame.needle.clone(),
        };
        if self.vertical.filters.as_ref() != Some(&key) {
            self.vertical.filters = Some(key);
            self.vertical.reset();
        }
        let typography = (
            frame.prefs.card_scale.clamp(80, 100),
            frame.prefs.font_scale,
            frame.prefs.font_family.clone(),
            frame.prefs.sync.webdav_available,
        );
        if self.vertical.typography != typography {
            self.vertical.typography = typography;
            self.vertical.heights.clear();
        }
        if !self.vertical.bead_grabbed && self.vertical.heights.len() > 2048 {
            self.vertical.heights.clear();
        }
        if self.images_epoch != clip_store::history::asset_epoch() {
            self.images_epoch = clip_store::history::asset_epoch();
            self.images.clear();
        }

        let shown = clip_win::win_frame::rope_intent_shown();
        if shown {
            self.vertical.visible_since.get_or_insert(now);
        } else {
            self.vertical.visible_since = None;
        }
        let mut peg_sway = 0.;
        if let Some((start, from, duration)) = self.vertical.scroll_start {
            let state = &mut self.vertical;
            let progress = (now.saturating_duration_since(start).as_secs_f32() / duration).min(1.);
            let previous = state.offset;
            state.offset = from + (state.target - from) * scroll_ease(progress);
            if progress >= 1. || frame.prefs.reduced_motion {
                state.offset = state.target;
                state.scroll_start = None;
            } else {
                // 木夹沿绳轻摆，停下后回到纸卡中点。
                peg_sway = ((state.offset - previous) * 0.15).clamp(-2.5, 2.5) * (1. - progress);
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
        }
        // 先按已缓存高度定位视口，尚未看过的卡以摘要估算；仅视口附近做实际文字排版。
        let mut sizes = Vec::with_capacity(frame.visible_items.len());
        let mut positions = Vec::with_capacity(frame.visible_items.len() + 1);
        let mut y = 8.;
        for slot in &frame.visible_items {
            positions.push(y);
            let fallback = if frame.temp_slots.contains(&sizes.len()) {
                96.
            } else {
                MIN_HEIGHT
            };
            let size = slot.map_or(fallback, |index| {
                let item = &self.items[index];
                self.vertical
                    .heights
                    .get(&paper::height_key(item))
                    .copied()
                    .unwrap_or_else(|| {
                        let text_width = width - paper::body_extra_indent(item, frame, scale);
                        paper::card_height(item, &item.text, text_width, scale, font, None)
                    })
            });
            sizes.push(size);
            y += size + GAP + slot.map_or(0., |index| stub_extent(&self.items[index]));
        }
        self.vertical.maximum = (y + 14. - GAP - viewport).max(0.);
        self.vertical.target = self.vertical.target.min(self.vertical.maximum);
        self.vertical.offset = self.vertical.offset.min(self.vertical.maximum);
        if !frame.needle.is_empty() && self.hit_step != 0 {
            let hits = frame
                .visible_items
                .iter()
                .enumerate()
                .filter_map(|(position, index)| {
                    let item = &self.items[(*index)?];
                    let text = self
                        .search_deep
                        .get(&item.id)
                        .and_then(Option::as_deref)
                        .unwrap_or(&item.text);
                    let count = search::ranges(text, &frame.needle).len()
                        + item
                            .note
                            .as_deref()
                            .map_or(0, |note| search::ranges(note, &frame.needle).len())
                        + item
                            .files
                            .iter()
                            .map(|path| {
                                search::ranges(&path.to_string_lossy(), &frame.needle).len()
                            })
                            .sum::<usize>();
                    Some((position, item.id, count.max(1)))
                })
                .collect::<Vec<_>>();
            if let Some((_, id, hit)) =
                search::navigate(&hits, self.hit_focus, std::mem::take(&mut self.hit_step))
            {
                self.hit_focus = Some((id, hit));
                self.jump_pending = Some(id);
            }
        }
        if let Some(id) = self.jump_pending.take() {
            if let Some(idx) = frame
                .visible_items
                .iter()
                .position(|slot| slot.is_some_and(|i| self.items[i].id == id))
            {
                self.vertical.offset = (positions[idx] - 8.).clamp(0., self.vertical.maximum);
                self.vertical.target = self.vertical.offset;
                self.vertical.scroll_start = None;
            }
        }
        let first = positions
            .partition_point(|pos| *pos <= self.vertical.offset)
            .saturating_sub(2);
        let end = (positions.partition_point(|pos| *pos < self.vertical.offset + viewport) + 1)
            .min(sizes.len());
        self.prepare_vertical_text(frame, first..end, cx);
        let mut list = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(list_top))
            .bottom(px(LIST_BOTTOM))
            .overflow_hidden();
        self.card_centers.clear();
        let mut images = HashSet::new();
        let mut measured_delta = 0.;
        for position in first..end {
            let mut item = frame.visible_items[position].map(|i| self.items[i].clone());
            let local_y = positions[position] + measured_delta - self.vertical.offset;
            let mut card_height = sizes[position];
            // 拖动期间冻结高度估算，避免跨过未测量卡片时整列改变比例。
            if let Some(item) = &item
                && !self.vertical.bead_grabbed
            {
                let key = paper::height_key(item);
                let text = self
                    .vertical
                    .text
                    .get(&(item.id, item.content_hash))
                    .and_then(Option::as_ref)
                    .map(String::as_str)
                    .unwrap_or(&item.text);
                let mut style = window.text_style();
                if let Some(family) = ui_kit::theme::ui_font_family(&frame.prefs) {
                    style.font_family = family.into();
                }
                let real = *self.vertical.heights.entry(key).or_insert_with(|| {
                    let text_width = width - paper::body_extra_indent(item, frame, scale);
                    paper::card_height(item, text, text_width, scale, font, Some((window, style)))
                });
                measured_delta += real - card_height;
                card_height = real;
            }
            let entry = self.vertical.visible_since.map_or(1., |at| {
                if frame.prefs.reduced_motion {
                    return 1.;
                }
                let t = ((at.elapsed().as_secs_f32() - 0.060 - position.min(10) as f32 * 0.024)
                    / 0.42)
                    .clamp(0., 1.);
                if t < 1. && shown {
                    self.frames.request(window, cx, crate::hooks::window_hz);
                }
                1. - (1. - t).powi(3)
            });
            let placement = div()
                .absolute()
                .left(px(left + 26. * (1. - entry)))
                .top(px(local_y))
                .w(px(width))
                .h(px(card_height))
                .opacity(entry);
            if let Some(item) = item.take() {
                if local_y + card_height > 0. && local_y < viewport {
                    let card_top = (list_top + local_y).max(list_top);
                    let card_bottom = (list_top + local_y + card_height).min(list_top + viewport);
                    self.card_bounds.insert(
                        item.id,
                        Bounds {
                            origin: point(px(left), px(card_top)),
                            size: size(px(width), px(card_bottom - card_top)),
                        },
                    );
                    self.card_centers.insert(
                        item.id,
                        point(px(left + width / 2.), px((card_top + card_bottom) / 2.)),
                    );
                }
                let badge = self
                    .visible_ids
                    .iter()
                    .take(9)
                    .position(|&id| id == item.id);
                list = list.child(
                    placement
                        .child(self.vertical_card(
                            item,
                            badge,
                            width,
                            card_height,
                            scale,
                            font,
                            frame,
                            &mut images,
                            window,
                            cx,
                        ))
                        .child(paper::peg(frame, left, card_height).top(px((card_height - CLIP_H) / 2. + peg_sway))),
                );
            } else {
                let slip = if frame.temp_slots.contains(&position) {
                    let task = &self.media_index.temps[position - frame.temp_slots.start];
                    card_transfer::vertical_temp_card(frame, task, cx).into_any_element()
                } else {
                    let label = t(frame.lang, "rope.vertical.expand_top")
                        .replace("{count}", &frame.topped.len().to_string());
                    signs::tag(("vertical-slip", position), label, false, p)
                        .w_full()
                        .h_full()
                        .justify_start()
                        .px_3()
                        .border_color(rgb(0xEBD4A8))
                        .bg(rgb(0xFFF9EE))
                        .text_color(rgb(0x7C5A1E))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| this.swallow_blank = true),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_top_collapse(cx)))
                        .into_any_element()
                };
                list = list.child(placement.child(slip).child(paper::peg(
                    frame,
                    left,
                    card_height,
                )));
            }
        }
        if measured_delta.abs() > 0.5 {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        if self
            .hovered
            .is_some_and(|id| !self.card_bounds.contains_key(&id))
        {
            self.hovered = None;
        }
        if let Some((id, _)) = self.conflict_hover
            && (!self.card_bounds.contains_key(&id)
                || !self.items.iter().any(|item| item.id == id && item.sync_conflict))
        {
            self.conflict_hover = None;
        }
        self.images.retain_visible(&images);
        self.images.flush_dropped(window);
        if frame.visible_items.is_empty() {
            list = list.child(self.vertical_empty(frame, cx));
        }
        if let Some(start) = self
            .vertical
            .visible_since
            .filter(|_| !frame.prefs.reduced_motion)
        {
            let phase = (start.elapsed().as_secs_f32() * 1000. / ENTER_MS as f32).min(1.);
            if phase < 1. {
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            layer = layer.opacity(0.5 + 0.5 * crate::actions::ease_out(phase));
        }
        layer = layer.child(paper::rope(p)).child(list);
        let blocked = self.menu.is_some()
            || self.cat_manager
            || self.cat_pick.is_some()
            || self.note_target.is_some()
            || self.vertical.popup.is_some()
            || drag_targets
            || self.pocket.showing()
            || crate::hooks::preview::is_open();
        let mut target = None;
        if let Some(bead) = bead_y(self.vertical.offset, self.vertical.maximum, viewport)
            .filter(|_| shown && !blocked)
        {
            let top = list_top + bead;
            let left = ROPE_X - 11.;
            if let Ok((x, y, w, h)) = clip_win::win_frame::client_screen_rect(window) {
                let sx = w as f32 / window.viewport_size().width.as_f32().max(1.);
                let sy = h as f32 / height.max(1.);
                target = Some(clip_win::global_click::BeadTarget {
                    rect: (
                        x + (left * sx).floor() as i32,
                        y + (top * sy).floor() as i32,
                        x + ((left + 22.) * sx).ceil() as i32,
                        y + ((top + BEAD_HEIGHT) * sy).ceil() as i32,
                    ),
                    fraction: self.vertical.offset / self.vertical.maximum,
                    travel_px: (bead_travel(viewport) * sy).max(1.),
                });
            }
            let goal = if self.vertical.bead_grabbed { 1. } else { 0. };
            let (press, moving) = self
                .vertical
                .bead_press
                .get_or_insert_with(|| slide::Slide::with_duration(0., now, 0.14))
                .update(goal, now, frame.prefs.reduced_motion);
            let active = self.vertical.bead_until.is_some_and(|until| now < until);
            if moving {
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            let fill = clip::mix(
                if active {
                    p.peg_bottom
                } else {
                    clip::mix(p.peg_bottom, p.ink, 0.28)
                },
                p.accent,
                press,
            );
            layer = layer.child(
                div()
                    .absolute()
                    .id("vertical-bead")
                    .left(px(left))
                    .top(px(top))
                    .w(px(22.))
                    .h(px(BEAD_HEIGHT))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        paper::zipper_pull(p, fill, press),
                    ),
            );
        }
        clip_win::global_click::set_bead_target(target);
        self.page_size = (end - first).max(1);
        self.request_visible_search_text(frame, first, self.page_size, cx);
        *SEARCH_BOUNDS.lock().unwrap() = if !self.multi
            && !drag_targets
            && (self.vertical.search_open || self.search_focused || !frame.needle.is_empty())
        {
            Some((CARD_LEFT + 32., HEADER_TOP, CARD_WIDTH - 32. - 96., 28.))
        } else {
            None
        };
        layer = self.vertical_signs(layer, frame, window, drag_targets, cx);
        self.render_shared_overlays(layer, frame, window, cx)
    }
}
