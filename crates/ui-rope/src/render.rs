//! 渲染晾衣绳并保持各层的绘制顺序。

use super::*;
use super::scale::cs;
use ui_kit::i18n::Lang;

mod cards;
pub(super) mod carry;
mod text_card;
pub(crate) mod vertical;
pub(super) use vertical::VerticalState;
pub(super) mod card_transfer;
mod conflict_tag;
mod dock;
mod language_tag;
mod pager;
pub(super) mod rope_pocket;
pub(super) mod status_filter;
mod stage;

use stage::hanging_card_y;

/// 从链接文本里取站点名（去掉 scheme 与路径），取不到就保留原文。
pub(super) fn link_host(text: &str) -> String {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if host.is_empty() {
        trimmed.to_string()
    } else {
        host.to_string()
    }
}

struct Frame {
    prefs: clip_store::settings::Settings,
    pitch: f32,
    needle: String,
    amber: Rgba,
    dock_bg: Rgba,
    width: Pixels,
    palette: Palette,
    clip_style: clip::ClipStyle,
    lang: Lang,
    midnight: i64,
    selected_date: Range,
    visible_items: Vec<Option<usize>>,
    temp_slots: std::ops::Range<usize>,
    topped: Vec<usize>,
    has_filtered_items: bool,
    transition: Option<f32>,
    exit_time: f32,
    exiting: bool,
    stack: bool,
    quick: Option<([String; 9], [bool; 9])>,
    fold_ranges: Vec<(Range, usize)>,
    stage_w: f32,
    max_cards: usize,
    filter: Option<clip_core::model::Kind>,
    range_counts: [usize; 3],
    exit_count: usize,
    favorites_only: bool,
    switching: Option<f32>,
}

const EDGE_PAD: f32 = 10.0;

fn insert_media_slots(slots: &mut Vec<Option<usize>>, count: usize, ordinary: Vec<usize>) -> std::ops::Range<usize> {
    let temps = slots.len()..slots.len() + count;
    slots.resize(temps.end, None);
    slots.extend(ordinary.into_iter().map(Some));
    temps
}

#[cfg(test)]
mod slot_tests {
    #[test]
    fn receiving_slots_spill_to_next_page() {
        let mut slots = vec![Some(0), Some(1)];
        let temps = super::insert_media_slots(&mut slots, 4, vec![2, 3]);
        assert_eq!(temps, 2..6);
        assert_eq!(slots.chunks(4).collect::<Vec<_>>(), &[&[Some(0), Some(1), None, None], &[None, None, Some(2), Some(3)]]);
    }
}

impl Render for LineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        crate::heartbeat_probe::frame();
        let frame = self.prepare_frame(window, cx);
        let vertical = frame.prefs.line_layout == clip_core::vertical::Layout::Vertical;
        let layer = self.render_stage_root(vertical, cx);
        if self.status_filter.active() {
            return self.render_status_cards(layer, &frame, window, cx);
        }
        if vertical {
            return self.render_vertical(layer, &frame, window, cx);
        }
        let scroll = self.prepare_card_scroll(&frame, window, cx);
        let cards = self.render_cards(&frame, scroll, window, cx);
        let layer = layer.child(cards.surface);
        let layer = self.render_card_toolbar(layer, &frame, scroll.flash, cards.slide_now, cards.sliding_controls, window, cx);
        let layer = self.render_edge_shade(layer, window, cx);
        self.card_centers = cards.centers;
        let layer = self.render_date_stage(layer, &frame, window, cx);
        self.render_dock_and_overlays(layer, &frame, cards.page_hit_count, window, cx)
    }
}

#[derive(Clone, Copy)]
struct CardScroll {
    page: usize,
    flash: Option<(u64, f32, bool)>,
    offset: f32,
    first: usize,
}

struct CardElements {
    surface: Div,
    centers: HashMap<u64, Point<Pixels>>,
    slide_now: Instant,
    sliding_controls: bool,
    page_hit_count: usize,
}

impl LineView {
    fn prepare_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Frame {
        let prefs = app_state::read(cx).settings.clone();
        let layout_changed = self.vertical.layout != prefs.line_layout;
        let smooth = prefs.scroll_mode == "smooth";
        if smooth != self.horizontal_smooth {
            self.horizontal_smooth = smooth;
            self.page_editing = false;
            self.scroll_accum = 0.;
            self.scroll_animating = false;
            self.scroll_anim_start = None;
            self.smooth_motion = Default::default();
            self.scroll_target = self.scroll_offset;
            self.wind.stop();
        }
        clip_win::global_click::set_smooth_rope_wheel((smooth || self.status_filter.active()) && prefs.line_layout == clip_core::vertical::Layout::Horizontal
            && !self.pocket.showing() && self.menu.is_none() && !self.cat_manager && self.cat_pick.is_none()
            && self.note_target.is_none());
        if !window.is_window_hovered() {
            self.status_filter.close_menu();
        }
        let scale_changed = self.layout_scale != card_scale::percent();
        if layout_changed {
            self.vertical = VerticalState::new(prefs.line_layout);
            self.images.clear();
            self.page_editing = false;
        }
        if layout_changed || scale_changed {
            self.layout_scale = card_scale::percent();
            self.page = 0;
            self.scroll_offset = 0.;
            self.scroll_target = 0.;
            self.smooth_motion = Default::default();
            self.scroll_animating = false;
            self.scroll_anim_start = None;
            self.wind.stop();
            self.hovered = None;
        }
        if layout_changed || (scale_changed && prefs.line_layout == clip_core::vertical::Layout::Horizontal) {
            let handle = window.window_handle();
            if let Ok(hwnd) = clip_win::win_frame::hwnd_of(window) {
                let raw = hwnd.0 as isize;
                // SetWindowPos 同步派发 WM_SIZE，必须等渲染归还窗口后再进入尺寸回调。
                cx.spawn(async move |view, cx| {
                    let Ok(settings) = view.update(cx, |_, cx| app_state::read(cx).settings.clone()) else { return; };
                    let result = clip_win::win_frame::resize_rope_raw(raw, &settings, layout_changed);
                    if let Err(err) = result {
                        eprintln!("更新绳窗尺寸失败：{err}");
                    }
                    let _ = handle.update(cx, |_, window, cx| {
                        window.bounds_changed(cx);
                        clip_win::win_frame::request_paint(window);
                    });
                }).detach();
            }
        }
        if !self.page_editing && self.page_input.read(cx).focus_handle(cx).is_focused(window) {
            window.blur(cx);
        }
        let pitch = card_scale::pitch();
        if std::mem::take(&mut self.clear_search_pending) {
            self.cancel_search(window, cx);
        }
        let needle = self.query.trim().to_owned();
        let amber = rgb(0xC08A2E);
        clip_win::esc_hook::set_search_active(!needle.is_empty()
            && self.note_target.is_none() && !self.cat_manager && self.cat_pick.is_none());
        // 胶囊/设置按钮的透明度由设置页控制（60–100%）。
        let dock_alpha = ((app_state::read(cx).settings.dock_opacity.clamp(60, 100) as u32) * 255 / 100) as u32;
        let dock_bg = ui_kit::theme::with_alpha(self.palette.card, dock_alpha as u8);
        // 同一视图的动效合用一次帧请求；完成状态在本帧绘制前收尾。
        if self.scroll_animating {
            self.advance_scroll();
        }
        let animating = self.scroll_animating
            | (self.jolt.active() && self.settle_jolt())
            | self.settle_note_anim()
            | self.settle_menu_anim();
        if animating {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        // 启动后清一次焦点：搜索框默认不聚焦，空格才用来预览。
        if !self.blurred_once {
            window.blur(cx);
            self.blurred_once = true;
        }
        // 右键菜单的键盘操作：钩子只负责拦键，真正执行放这里（动作要用 window）。
        clip_win::esc_hook::set_menu_open(self.menu.is_some());
        if let Some(vk) = clip_win::esc_hook::take_menu_key() {
            self.handle_menu_key(vk, window, cx);
        }
        let width = window.viewport_size().width;
        let palette = self.palette;
        // 夹子款式：设置页切了即时生效（全局状态一变绳子窗口就重绘）。
        let clip_style = ui_card::clip::ClipStyle::from_key(&app_state::read(cx).settings.clip_style);
        // 界面语言（设置页可切换，切换后订阅会触发重绘）。
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
        // 先应用类型、分类、收藏与搜索，再按同一份结果分段。
        let filtered = self.items.iter().enumerate().filter(|(_, item)| self.card_passes_filters(item));
        let midnight = clip_win::clock::local_midnight_ms();
        let selected_date = self.selected_date;
        let mut range_counts = [0usize; 3];
        let mut visible_items = Vec::new();
        let mut topped = Vec::new();
        let mut has_filtered_items = false;
        for (index, item) in filtered {
            has_filtered_items = true;
            if item.topped_at.is_some() {
                topped.push(index);
                continue;
            }
            if !self.date_fold {
                visible_items.push(index);
                continue;
            }
            let range = range_of_at(item.ts, midnight);
            match range {
                Range::Today => {}
                Range::Recent => range_counts[0] += 1,
                Range::Week => range_counts[1] += 1,
                Range::Older => range_counts[2] += 1,
            }
            if range == selected_date {
                visible_items.push(index);
            }
        }
        if !self.carry.rank.is_empty() {
            let key = |i: &usize| self.carry.rank.get(&self.items[*i].id).copied().unwrap_or(0);
            visible_items.sort_by_key(key);
            topped.sort_by_key(key);
        }
        self.rows_total = visible_items.len() + topped.len();
        let transition = self.top_transition.map(|at| at.elapsed().as_secs_f32());
        let exit_count = topped.len().min(self.page_size.max(1));
        let exit_time = 0.14 + exit_count.saturating_sub(1) as f32 * 0.022;
        let exiting = prefs.line_layout == clip_core::vertical::Layout::Horizontal && self.top_collapsed && !prefs.reduced_motion && transition.is_some_and(|t| t < exit_time);
        let stack = self.top_collapsed && !exiting && !topped.is_empty();
        let mut slots: Vec<_> = if stack { vec![None] } else { topped.iter().copied().map(Some).collect() };
        self.media_index.refresh();
        let temp_count = if self.status_filter.active() { 0 } else { self.media_index.temps.len() };
        let temp_slots = insert_media_slots(&mut slots, temp_count, visible_items);
        has_filtered_items |= !temp_slots.is_empty();
        let visible_items = slots;
        self.visible_ids.clear();
        self.visible_ids.extend(visible_items.iter().flatten().map(|&index| self.items[index].id));
        clip_win::hotkey::set_slots(self.visible_ids.iter().copied());
        self.layout_slots = visible_items.len();
        let quick = prefs.quick_paste.then(|| (prefs.quick_bindings(), clip_win::hotkey::quick_status()));
        // 右侧常驻时间札：只保留有卡片的范围，按日期开关控制显隐。
        let fold_ranges: Vec<(Range, usize)> = if self.date_fold {
            Range::all()
                .into_iter()
                .enumerate()
                .filter_map(|(index, range)| {
                    let count = range_counts[index];
                    (count > 0).then_some((range, count))
                })
                .collect()
        } else {
            Vec::new()
        };
        // 卡片消失边界：绳的两端只留 EDGE_PAD，卡片一直滑到离屏幕边 10px 才消失
        // （用户 2026-11-29：以前按整页宽居中裁，两侧黑边太宽，像卡片在屏中间就没了）。
        // 舞台＝左边 10 到「绳结」（有札时），没札就到窗口右 - 10。
        // 用户 2026-11-29：「左边卡片向右滚动消失边界不是在绳结位置消失」—— 旧实现舞台右缘
        // 算在「窗口右 − 10 − n×200」，比结多出 36px，卡片会先越过结再消失。现在直接取结的左缘。
        let stage_right = fold::card_stage_right(width.as_f32(), fold_ranges.len(), EDGE_PAD);
        let stage_w = (stage_right - EDGE_PAD).max(cs(180.).as_f32());
        let max_cards = card_scale::capacity(stage_w, pitch);
        let filter = self.filter;
        let favorites_only = self.favorites_only;
        // Windows 的 WM_MOUSELEAVE 只刷新窗口，不一定派发元素离开事件。
        if !window.is_window_hovered() {
            self.hovered = None;
        }
        self.card_bounds.clear();

        // （切段时钟在卡片循环之前就算好，新那一排的落绳动效要用同一个值。）
        let switching = self.date_switch_at.and_then(|at| {
            let elapsed = at.elapsed().as_secs_f32();
            (elapsed < 0.6).then_some(elapsed)
        });
        if self.date_switch_at.is_some() && switching.is_none() {
            self.date_switch_at = None;
        }

        Frame {
            prefs,
            pitch,
            needle,
            amber,
            dock_bg,
            width,
            palette,
            clip_style,
            lang,
            midnight,
            selected_date,
            visible_items,
            temp_slots,
            topped,
            has_filtered_items,
            transition,
            exit_time,
            exiting,
            stack,
            quick,
            fold_ranges,
            stage_w,
            max_cards,
            filter,
            range_counts,
            exit_count,
            favorites_only,
            switching,
        }
    }


    fn prepare_card_scroll(&mut self, frame: &Frame, window: &mut Window, cx: &mut Context<Self>) -> CardScroll {
        let visible_items = &frame.visible_items;
        let max_cards = frame.max_cards;
        let needle = &frame.needle;
        let prefs = &frame.prefs;
        let pitch = frame.pitch;
        let exit_time = frame.exit_time;
        let transition = frame.transition;
        // 分页 + 平滑滚动：按当前位移算首张可见卡，只渲染窗口附近的卡。
        let pages = visible_items.len().div_ceil(max_cards).max(1);
        let page = self.page.min(pages - 1);
        if page != self.page {
            self.page = page;
        }
        self.page_size = max_cards;
        let smooth = self.horizontal_smooth;
        self.smooth_limit = visible_items.len().saturating_sub(max_cards) as f32 * pitch;
        if pages == 1 || smooth { self.page_editing = false; }
        if self.scroll_animating && (self.scroll_to - (page * max_cards) as f32 * pitch).abs() > 0.5 {
            self.scroll_animating = false;
            self.scroll_anim_start = None;
            self.wind.stop();
        }
        if !needle.is_empty() && self.hit_step != 0 {
            let hits: Vec<_> = visible_items.iter().enumerate().filter_map(|(index, item)| {
                item.map(|index_in_history| {
                    let item = &self.items[index_in_history];
                    let text = self.search_deep.get(&item.id).and_then(Option::as_deref).unwrap_or(&item.text);
                    let count = search::ranges(text, &needle).len()
                        + item.note.as_deref().map_or(0, |note| search::ranges(note, &needle).len())
                        + item.files.iter().map(|file| search::ranges(&file.to_string_lossy(), &needle).len()).sum::<usize>();
                    (index, item.id, count.max(1))
                })
            }).collect();
            let step = std::mem::take(&mut self.hit_step);
            if let Some((index, id, hit)) = search::navigate(&hits, self.hit_focus, step) {
                self.hit_focus = Some((id, hit));
                if smooth || index / max_cards != self.page { self.jump_pending = Some(id); }
            }
        }
        if let Some(id) = self.jump_pending.take() {
            if let Some(index) = visible_items.iter().position(|slot| slot.is_some_and(|index| self.items[index].id == id)) {
                let target = index / max_cards;
                if smooth {
                    let left = index as f32 * pitch;
                    let earliest = left - max_cards.saturating_sub(1) as f32 * pitch;
                    let destination = self.scroll_offset.clamp(earliest.max(0.), left).min(self.smooth_limit);
                    let moving = (destination - self.scroll_offset).abs() > 0.5 && !prefs.reduced_motion;
                    self.scroll_target = destination;
                    self.smooth_motion.jump(&mut self.scroll_offset, destination, moving, Instant::now());
                    let delay = if moving { 320 } else { 0 };
                    self.top_flash = Some((id, Instant::now() + std::time::Duration::from_millis(delay), moving));
                } else if target != self.page && !prefs.reduced_motion {
                    self.page = target;
                    self.scroll_target = (target * max_cards) as f32 * pitch;
                    self.scroll_from = self.scroll_offset;
                    self.scroll_to = self.scroll_target;
                    self.scroll_anim_start = Some(Instant::now());
                    self.scroll_animating = true;
                    self.scroll_duration = 0.24;
                    self.wind.stop();
                    cx.notify();
                    self.top_flash = Some((id, Instant::now() + std::time::Duration::from_millis(240), true));
                } else {
                    self.page = target;
                    self.scroll_animating = false;
                    self.wind.stop();
                    self.top_flash = Some((id, Instant::now(), false));
                }
            }
        }
        let page = self.page;
        let flash = self.top_flash.and_then(|(id, at, cross)| Instant::now().checked_duration_since(at).map(|d| (id, d.as_secs_f32(), cross)));
        let transition_limit = if prefs.reduced_motion { 0.2 } else if self.top_collapsed { exit_time + 0.10 } else { 0.18 + 0.026 * max_cards as f32 };
        if transition.is_some_and(|t| t >= transition_limit) { self.top_transition = None; }
        if flash.is_some_and(|(_, t, _)| t >= if prefs.reduced_motion { 0.42 } else { 0.52 }) { self.top_flash = None; }
        if self.top_flash.is_some() || self.top_transition.is_some() {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        // 动画结束后把位移对齐到当前页，避免筛选变化后残留越界。
        let mut sway = 0.;
        if smooth {
            self.scroll_offset = self.scroll_offset.min(self.smooth_limit);
            let target = self.scroll_target.min(self.smooth_limit);
            if target != self.scroll_target {
                self.smooth_motion.jump(&mut self.scroll_offset, target, false, Instant::now());
                self.scroll_target = target;
            }
            if let Some(amount) = self.smooth_motion.advance(&mut self.scroll_offset, target, prefs.reduced_motion, Instant::now()) {
                sway = amount * if prefs.wind_gusts { 1.5 } else { 1. };
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            // 转回翻页模式时就近对齐，滚动中不量化当前位移。
            self.page = (self.scroll_offset / (max_cards as f32 * pitch)).round() as usize;
        } else if !self.scroll_animating {
            self.scroll_target = (page * max_cards) as f32 * pitch;
            self.scroll_offset = self.scroll_target;
        }
        let first = ((self.scroll_offset / pitch).floor().max(0.0) as usize).saturating_sub(1);
        CardScroll { page, flash, offset: self.scroll_offset - sway, first }
    }

    fn request_visible_search_text(&mut self, frame: &Frame, first: usize, count: usize, cx: &mut Context<Self>) {
        let Frame { needle, visible_items, .. } = frame;
        if !needle.is_empty() && self.search_hits.is_some() {
            let near = || visible_items.iter().skip(first).take(count).flatten().map(|&index| &self.items[index]);
            self.search_deep.retain(|id, _| near().any(|item| item.id == *id));
            let deep_ids: Vec<_> = near()
                .filter(|item| matches!(item.kind, clip_core::model::Kind::Text | clip_core::model::Kind::Link)
                    && !self.search_deep.contains_key(&item.id))
                .map(|item| item.id).collect();
            if !deep_ids.is_empty() {
                for &id in &deep_ids { self.search_deep.insert(id, None); }
                let epoch = self.search_epoch;
                let needle = needle.clone();
                cx.spawn(async move |this, cx| {
                    let results = cx.background_executor().spawn(async move {
                        deep_ids.into_iter().map(|id| {
                            let text = clip_store::history::full_text(id).filter(|text| !search::ranges(text, &needle).is_empty());
                            (id, text)
                        }).collect::<Vec<_>>()
                    }).await;
                    let _ = this.update(cx, |view, cx| {
                        if view.search_epoch == epoch {
                            for (id, text) in results {
                                if let Some(slot) = view.search_deep.get_mut(&id) { *slot = text; }
                            }
                            cx.notify();
                        }
                    });
                }).detach();
            }
        }
    }
}
