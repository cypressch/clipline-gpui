use super::*;
mod dav_panels;
mod dav_progress;
pub(super) use dav_progress::DavTransferProgress;
pub(super) use dav_panels::DavPanels;
pub(crate) use dav_panels::count_badge;
use gpui_kit::prelude::FluentBuilder;
use crate::hooks::settings::{self, SyncTab};
use ui_kit::i18n::{Lang, t};
use clip_store::settings::SyncSettings;
use ::sync::sync_activity;
use ::sync::sync_activity::Transport;
use ::sync::sync_lan_service::Peer;
use ::sync::sync_lan_service::Presence;
use clip_win::timefmt;
use std::{sync::Arc, time::{Duration, Instant}};

#[derive(Default)]
pub(super) struct CloudLog {
    entered: Option<Instant>,
    slide: Option<slide::Slide>,
    rows: Vec<(i64, String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeTone {
    Idle,
    Online,
    Busy,
}

#[derive(Default)]
pub(super) struct SyncBadges {
    lan: Option<(Arc<[Peer]>, BadgeTone)>,
    dav: Option<(
        BadgeTone,
        Option<(u64, u64)>,
        Option<sync_activity::Failure>,
    )>,
}

impl PartialEq for SyncBadges {
    fn eq(&self, other: &Self) -> bool {
        let lan_same = match (&self.lan, &other.lan) {
            (None, None) => true,
            (Some((a, a_tone)), Some((b, b_tone))) => {
                a_tone == b_tone
                    && (Arc::ptr_eq(a, b)
                        || (a.len() == b.len()
                            && a.iter().take(5).zip(b.iter()).all(|(a, b)| {
                                a.name == b.name
                                    && a.last_sync == b.last_sync
                                    && (a.presence() == Presence::Online)
                                        == (b.presence() == Presence::Online)
                            })))
            }
            _ => false,
        };
        lan_same && self.dav == other.dav
    }
}

impl SyncBadges {
    pub(super) fn current(cx: &App) -> Self {
        Self::from_state(
            &app_state::read(cx).settings.sync,
            &sync_activity::snapshot(),
        )
    }

    pub(super) fn from_state(prefs: &SyncSettings, state: &sync_activity::Snapshot) -> Self {
        let lan = state
            .lan_peers
            .as_ref()
            .filter(|peers| prefs.lan_enabled && !peers.is_empty())
            .map(|peers| {
                let tone = if state.active_for(Transport::Lan).is_some() {
                    BadgeTone::Busy
                } else if peers.iter().any(|peer| peer.presence() == Presence::Online) {
                    BadgeTone::Online
                } else if peers
                    .iter()
                    .any(|peer| peer.presence() == Presence::Reconnecting)
                {
                    BadgeTone::Busy
                } else {
                    BadgeTone::Idle
                };
                (peers.clone(), tone)
            });
        let dav = state
            .dav_badge
            .filter(|_| prefs.webdav_available)
            .map(|record| {
                let active = state.active_for(Transport::Dav);
                let tone = if active.is_some() || (record.retry && !state.is_paused(Transport::Dav))
                {
                    BadgeTone::Busy
                } else if state.is_paused(Transport::Dav) {
                    BadgeTone::Idle
                } else {
                    BadgeTone::Online
                };
                let failure = (active.is_none() && record.retry)
                    .then(|| {
                        state
                            .recent
                            .iter()
                            .find(|entry| {
                                entry.progress.transport == Transport::Dav
                                    && entry.finished_at >= record.last_sync
                            })
                            .and_then(|entry| entry.failure)
                    })
                    .flatten();
                (tone, active.and_then(|progress| progress.chunks), failure)
            });
        Self { lan, dav }
    }
}

/// 左上角专用工作集纸签；按设置间隔读取，关闭时彻底隐藏且不占位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MemoryBadge {
    shown: bool,
    bytes: u64,
    sampled_at: Option<Instant>,
    interval_secs: u8,
}

impl MemoryBadge {
    pub(super) fn current(cx: &App) -> Self {
        let settings = &app_state::read(cx).settings;
        let show = settings.show_memory_badge;
        let interval = settings.memory_badge_refresh_seconds() as u8;
        let mut badge = Self {
            interval_secs: interval,
            ..Default::default()
        };
        badge.refresh(show, interval, Instant::now());
        badge
    }

    /// 开关、首次显示或到刷新点时重新读取；返回显示内容是否变化。
    pub(super) fn refresh(&mut self, show: bool, interval_secs: u8, now: Instant) -> bool {
        if !show {
            let changed = self.shown;
            self.shown = false;
            self.bytes = 0;
            self.sampled_at = None;
            return changed;
        }
        let due = self.sampled_at.is_none_or(|at| {
            now.saturating_duration_since(at) >= Duration::from_secs(u64::from(interval_secs))
        });
        if self.shown && !due {
            return false;
        }
        let bytes = clip_win::memory::process_memory().0;
        let changed = !self.shown || bytes != self.bytes || self.interval_secs != interval_secs;
        self.shown = true;
        self.bytes = bytes;
        self.sampled_at = Some(now);
        self.interval_secs = interval_secs;
        changed
    }
}

fn overflow_count(total: usize, visible: usize) -> Option<usize> {
    (total > visible).then(|| total - visible)
}

fn count_text(count: usize) -> String {
    if count > 999 {
        "999+".into()
    } else {
        count.to_string()
    }
}

fn failure_reason_for_language(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

struct LanHint(Arc<[Peer]>, Lang, Palette);
impl Render for LanHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Self(peers, lang, p) = self;
        let mut tip = div()
            .w(px(224.))
            .rounded(rs(8.))
            .bg(p.card)
            .border_1()
            .border_color(ui_kit::theme::with_alpha(p.ink, 40))
            .shadow_sm()
            .px(px(10.))
            .py(px(6.))
            .text_color(p.ink)
            .text_size(px(11.))
            .child(ui_kit::i18n::t(*lang, "rope.dock.lan_0_paired").replace("{0}", &peers.len().to_string()));
        for peer in peers.iter().take(5) {
            let online = peer.presence() == Presence::Online;
            let status = if online {
                ui_kit::i18n::t(*lang, "rope.dock.online")
            } else {
                ui_kit::i18n::t(*lang, "rope.dock.offline")
            };
            let time = peer
                .last_sync
                .map(timefmt::day_and_time)
                .unwrap_or_else(|| ui_kit::i18n::t(*lang, "rope.dock.never_synced").into());
            tip = tip.child(
                div()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .font_family("Segoe MDL2 Assets")
                            .child(settings::device_glyph(&peer.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(peer.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.ink_soft)
                            .child(t(*lang, "rope.dock.peer_status_time")
                                .replace("{status}", status)
                                .replace("{time}", &time)),
                    ),
            );
        }
        if let Some(extra) = overflow_count(peers.len(), 5) {
            tip = tip.child(ui_kit::i18n::t(*lang, "rope.dock.extra_more").replace("{extra}", &extra.to_string()));
        }
        tip.child(div().pt(px(5.)).text_color(p.ink_soft).child(ui_kit::i18n::t(*lang, "rope.dock.click_to_open_lan_sync")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Copy,
    Paste,
    Category,
    Delete,
    Clear,
}

impl Action {
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::Category => "category",
            Self::Delete => "trash",
            Self::Clear => "close",
        }
    }
}

pub(super) const ACTIONS: [(Action, &str, &str); 5] = [
    (Action::Copy, "⧉", "merge.copy"),
    (Action::Paste, "⇩", "merge.paste"),
    (Action::Category, "◈", "multi.category"),
    (Action::Delete, "✕", "multi.delete"),
    (Action::Clear, "⊘", "multi.clear"),
];

pub(super) use ui_card::cards::Hint;

impl LineView {
    /// 多选按钮与快捷键共用切换和清理逻辑。
    pub fn toggle_multi(&mut self, cx: &mut Context<Self>) {
        if self.status_filter.active() { return; }
        self.multi = !self.multi;
        if !self.multi {
            self.selected.clear();
            self.selection_anchor = None;
        }
        self.pending_copy.clear();
        cx.notify();
    }

    pub(super) fn select_card(&mut self, id: u64, shift: bool) {
        if shift {
            let position = |id| self.visible_ids.iter().position(|&visible| visible == id);
            if let Some((a, b)) = self.selection_anchor.and_then(position).zip(position(id)) {
                self.selected
                    .extend(self.visible_ids[a.min(b)..=a.max(b)].iter().copied());
                return;
            }
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
            if self.vertical.layout == clip_core::vertical::Layout::Vertical {
                self.vertical.selected_at.insert(id, std::time::Instant::now());
            }
        }
        self.selection_anchor = Some(id);
    }

    pub(super) fn run_multi(&mut self, action: Action, at: Point<Pixels>, cx: &mut Context<Self>) {
        let mut ids: Vec<_> = self
            .visible_ids
            .iter()
            .filter(|id| self.selected.contains(id))
            .copied()
            .collect();
        let visible: HashSet<_> = ids.iter().copied().collect();
        ids.extend(
            self.items
                .iter()
                .filter(|item| self.selected.contains(&item.id) && !visible.contains(&item.id))
                .map(|item| item.id),
        );
        ids.retain(|id| self.items.iter().find(|item| item.id == *id)
            .is_some_and(|item| !clip_store::item_file_invalid(item)));
        if ids.is_empty() {
            crate::hooks::notify::notice(crate::hooks::notify::Class::Result, "multi.need_select", "");
            return;
        }
        match action {
            Action::Copy | Action::Paste => {
                let target = clip_win::summon_target();
                clip_win::submit_selection(ids, action == Action::Paste, target);
            }
            Action::Category => {
                self.open_cat_pick(ids[0], at, cx);
                self.batch_category = Some(ids);
            }
            Action::Delete => {
                let moved = clip_win::move_items_to_trash(&ids);
                if !moved.is_empty() {
                    crate::hooks::notify::count(crate::hooks::notify::Class::Result, "app.notify.deleted", moved.len());
                    self.items.retain(|item| !moved.contains(&item.id));
                    self.selected.retain(|id| !moved.contains(id));
                    self.selection_anchor = None;
                }
            }
            Action::Clear => {
                self.selected.clear();
                self.selection_anchor = None;
            }
        }
        cx.notify();
    }

    pub(super) fn refresh_sync_badges(&mut self, cx: &mut Context<Self>) {
        let next = SyncBadges::current(cx);
        if update_if_changed(&mut self.sync_badges, next) {
            crate::heartbeat_notify(cx);
        }
    }

    pub(super) fn refresh_memory_badge(&mut self, cx: &mut Context<Self>) {
        let (show, interval) = {
            let settings = &app_state::read(cx).settings;
            (settings.show_memory_badge, settings.memory_badge_refresh_seconds() as u8)
        };
        if self.memory_badge.refresh(show, interval, Instant::now()) {
            crate::heartbeat_notify(cx);
        }
    }

    pub(super) fn multi_toolbar(
        &mut self,
        window: &Window,
        width: Pixels,
        push: Pixels,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let capsule = |label: String, active: bool| {
            div()
                .h(px(24.))
                .px(px(8.))
                .rounded(rs(12.))
                .shadow_sm()
                .flex()
                .items_center()
                .justify_center()
                .bg(if active { palette.accent } else { palette.card })
                .text_color(if active { rgb(0xffffff) } else { palette.ink })
                .text_size(px(11.))
                .child(label)
        };
        let swallow = || cx.listener(|view, _, _, _| view.swallow_blank = true);
        // 第二排保持左对齐；首排整组随置顶胶囊让位。
        let layer = div()
            .absolute()
            .left(px(12.))
            .top(px(14.))
            .right_0()
            .h(px(0.));
        let mut controls = div()
            .absolute()
            .left(push)
            .top_0()
            .flex()
            .gap(px(4.))
            .child(
                capsule(
                    format!(
                        "{} {}",
                        if self.multi { "✓" } else { "□" },
                        t(lang, "multi.title")
                    ),
                    self.multi,
                )
                .id("multi-mode")
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, swallow())
                .on_click(cx.listener(|view, _, _, cx| view.toggle_multi(cx))),
            );
        if self.multi {
            controls = controls.child(
                capsule(
                    t(
                        lang,
                        if self.multi_expanded {
                            "multi.collapse"
                        } else {
                            "multi.expand"
                        },
                    )
                    .to_string(),
                    false,
                )
                .id("multi-expand")
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, swallow())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.multi_expanded = !view.multi_expanded;
                    cx.notify();
                })),
            );
        }
        controls = controls.children(self.sync_badges(window, width, lang, palette, cx))
            .children(self.memory_tag(lang, palette, cx));
        if !self.multi {
            return layer.child(controls);
        }
        let hidden = self.selected.len().saturating_sub(
            self.visible_ids
                .iter()
                .filter(|id| self.selected.contains(id))
                .count(),
        );
        let count = format!(
            "✓ {}{}",
            self.selected.len(),
            if hidden > 0 { " ·" } else { "" }
        );
        let hidden_label = t(lang, "multi.hidden").replace("{n}", &hidden.to_string());
        let ticket = capsule(count, false)
            .id("multi-count")
            .tooltip(move |_, cx| cx.new(|_| Hint(hidden_label.clone())).into());
        let mut row = div()
            .absolute()
            .top(px(32.))
            .left_0()
            .flex()
            .gap(px(6.))
            .child(ticket);
        if self.multi_expanded {
            row = row.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgba(0xAC9E9D99)),
            );
            for (action, _, key) in ACTIONS {
                let label = t(lang, key);
                row = row.child(
                    capsule(String::new(), false)
                    .child(ui_card::glyph::draw(ui_card::glyph::IconSize::Compact,action.icon(), if action==Action::Delete {rgb(0xB74C44)} else {palette.ink}))
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(relative(0.5))
                            .w(px(3.))
                            .h(px(6.))
                            .rounded(rs(1.))
                            .bg(rgb(0xC9A981)),
                    )
                    .text_color(if action == Action::Delete {
                        rgb(0xB74C44)
                    } else {
                        palette.ink
                    })
                    .opacity(if self.selected.is_empty() { 0.5 } else { 1. })
                    .id(key)
                    .cursor_pointer()
                    .tooltip(move |_, cx| cx.new(|_| Hint(label.into())).into())
                    .on_mouse_down(MouseButton::Left, swallow())
                    .on_click(cx.listener(
                        move |view, event: &ClickEvent, _, cx| {
                            view.run_multi(action, event.position(), cx)
                        },
                    )),
                );
            }
        }
        layer.child(controls).child(row)
    }

    pub(crate) fn dav_transfer_buttons(
        &self,
        vertical: bool,
        lang: Lang,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl Iterator<Item = AnyElement> {
        use ::sync::sync_worker::Transfer;
        let enabled = app_state::read(cx).settings.sync.webdav_available;
        let available = enabled && self.dav_transfer_progress.is_none();
        let reduced_motion = app_state::read(cx).settings.reduced_motion;
        [
            ("upload", Transfer::Push, "settings.sync.upload_one_batch"),
            ("download", Transfer::Pull, "settings.sync.pull_from_cloud"),
        ].map(|(icon, direction, label)| {
            let open = available && self.dav_panels.open == Some(direction);
            let progress = self.dav_transfer_progress.as_ref().filter(|p| p.direction == direction);
            let count = if enabled { self.dav_panels.rows(direction).count } else { 0 };
            let button = div()
                .relative()
                .id(ElementId::Name(format!("rope-dav-{icon}").into()))
                .w(px(if vertical { 28. } else { 34. }))
                .h(px(if vertical { 28. } else { 24. }))
                .rounded(rs(if vertical { 8. } else { 12. }))
                .flex_none().flex().items_center().justify_center()
                .bg(p.card).shadow_sm()
                .when(vertical, |button| button.border_1().border_color(ui_kit::theme::with_alpha(p.rope, 137)))
                .child(if progress.is_some_and(|state| state.result.is_none()) && !reduced_motion {
                    dav_progress::spinner(p).into_any_element()
                } else {
                    ui_card::glyph::draw(if vertical {ui_card::glyph::IconSize::Toolbar}else{ui_card::glyph::IconSize::Compact},icon, if available || progress.is_some() { p.ink } else { p.ink_soft }).into_any_element()
                })
                .when(count == 0 && progress.is_none(), |button| button.tooltip(move |_, cx| cx.new(|_| Hint(t(lang, label).to_owned())).into()))
                .children((available && count > 0 && !open).then(|| count_badge(count, p)))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    this.dav_panel_hover(direction, *over, false, cx);
                }))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.swallow_blank = true))
                .when(!available && progress.is_none(), |button| button.opacity(0.45).cursor_default())
                .when(available, |button| button.cursor_pointer()
                    .hover(move |style| style.bg(ui_card::clip::mix(p.card, p.accent, 0.10)))
                    .active(|style| style.opacity(0.82))
                    .on_click(cx.listener(move |this, _, _, cx| this.dav_transfer(direction, cx))));
            div().relative().child(button)
                .children(progress.map(|state| state.paper(vertical, lang, p, reduced_motion)))
                .children((open && count > 0).then(|| self.dav_panel(direction, vertical, label, lang, p, cx)))
                .into_any_element()
        }).into_iter()
    }

    pub(crate) fn tidy_button(&self, vertical: bool, lang: Lang, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        self.status_filter.has_invalid().then(|| {
            let label = t(lang, "rope.dock.tidy");
            div().id("rope-tidy").size(px(if vertical { 28. } else { 24. })).rounded(rs(8.))
                .flex_none().flex().items_center().justify_center()
                .bg(p.card).border_1().border_color(p.rope).shadow_sm()
                .cursor_pointer().hover(move |button| button.border_color(p.accent))
                .active(|button| button.opacity(0.82))
                .child(ui_card::glyph::draw(if vertical {ui_card::glyph::IconSize::Toolbar}else{ui_card::glyph::IconSize::Compact},"tidy", p.ink))
                .tooltip(move |_, cx| cx.new(|_| Hint(label.to_owned())).into())
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.swallow_blank = true))
                .on_click(|_, _, cx| settings::open_data(cx))
                .into_any_element()
        })
    }

    fn dav_transfer(
        &mut self,
        direction: ::sync::sync_worker::Transfer,
        cx: &mut Context<Self>,
    ) {
        use crate::hooks::notify::{self, Class};
        use ::sync::sync_worker::{self, Transfer};
        let settings = &app_state::read(cx).settings.sync;
        if self.dav_transfer_progress.is_some() || !settings.webdav_available {
            return;
        }
        let size = clip_store::settings::SyncChunkSize::custom(settings.chunk_kib);
        self.close_dav_panel();
        self.dav_transfer_progress = Some(DavTransferProgress::new(direction));
        self.sample_dav_transfer_progress(cx);
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { sync_worker::transfer(direction, size) })
                .await;
            match result {
                Ok(true) if matches!(direction, Transfer::Push) => notify::notice(
                    Class::Result,
                    "settings.sync.one_batch_uploaded_and_verified",
                    "",
                ),
                Ok(false) if matches!(direction, Transfer::Push) => {
                    notify::notice(Class::Result, "settings.sync.no_changes_to_upload", "")
                }
                Ok(_) => notify::notice(Class::Result, "settings.sync.sync_round_complete", ""),
                Err(sync_worker::CODE_MARKS_WAITING) => {
                    notify::notice(Class::Error, "settings.sync.code_marks_upload_waiting", "")
                }
                Err(sync_worker::CODE_MARKS_CHECK_FAILED) => {
                    notify::notice(Class::Error, "settings.sync.code_marks_check_failed", "")
                }
                Err(detail) => notify::notice(Class::Error, "rope.vertical.webdav_failed", detail),
            }
            let _ = view.update(cx, |this, cx| {
                if let Some(state) = this.dav_transfer_progress.as_mut() {
                    state.result = Some(result.is_ok());
                }
                this.invalidate_dav_panels(cx);
                cx.notify();
            });
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = view.update(cx, |this, cx| {
                this.dav_transfer_progress = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_badges(
        &mut self,
        window: &Window,
        width: Pixels,
        lang: Lang,
        p: Palette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let vertical = width <= px(360.) && app_state::read(cx).settings.line_layout == clip_core::vertical::Layout::Vertical;
        let wide = width >= px(1460.);
        let enabled = app_state::read(cx).settings.sync.webdav_available;
        if !enabled || !window.is_window_hovered() || !clip_win::win_frame::rope_intent_shown() {
            self.cloud_log.entered = None;
        }
        let now = Instant::now();
        let target = f32::from(self.cloud_log.entered.is_some());
        let (log_progress, log_moving) = self.cloud_log.slide.get_or_insert_with(|| slide::Slide::new(0., now))
            .update(target, now, !enabled || app_state::read(cx).settings.reduced_motion);
        if log_moving {
            self.frames.request(window, cx, crate::hooks::window_hz);
        }
        let breathe = !app_state::read(cx).settings.reduced_motion && window.is_visible();
        let badge = |tab, glyph, tone| {
            let color = match tone {
                BadgeTone::Online => rgb(0x649374),
                BadgeTone::Idle => rgb(0x989391),
                BadgeTone::Busy => {
                    let alpha = if breathe {
                        self.frames.request(window, cx, crate::hooks::window_hz);
                        let seconds = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default();
                        let phase = (seconds.as_millis() % 1600) as f32 / 1600.;
                        180. - 75. * (phase * std::f32::consts::TAU).cos()
                    } else {
                        255.
                    };
                    ui_kit::theme::with_alpha(rgb(0xC08A2E), alpha as u8)
                }
            };
            let button = div()
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(rs(12.))
                .bg(p.card)
                .shadow_sm()
                .text_size(px(11.))
                .text_color(if tone == BadgeTone::Idle {
                    p.ink_soft
                } else {
                    p.ink
                })
                .child(ui_card::glyph::draw(if vertical {ui_card::glyph::IconSize::Toolbar}else{ui_card::glyph::IconSize::Compact},glyph,p.ink));
            let dot = div().size(px(6.)).flex_none().rounded_full().bg(color);
            (
                button
                    .when(vertical, |d| d.size(px(28.)).px_0().rounded(rs(8.)))
                    .id(match tab {
                        SyncTab::Lan => "sync-lan",
                        SyncTab::Dav => "sync-dav",
                    })
                    .cursor_pointer()
                    .when(vertical, |d| d.border_1().border_color(ui_kit::theme::with_alpha(p.rope, 137))
                        .hover(move |d| d.border_color(p.accent))
                        .active(move |d| d.bg(ui_kit::theme::with_alpha(p.accent, 60))))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.swallow_blank = true),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        clip_win::global_click::keep_open_for(800);
                        cx.defer(move |cx| settings::open_sync(cx, tab));
                    }))
                    .tooltip_show_delay(Duration::from_millis(150)),
                dot,
            )
        };
        let mut badges = Vec::with_capacity(2);
        let idle = (Arc::<[Peer]>::from([]), BadgeTone::Idle);
        let lan = if vertical {
            app_state::read(cx).settings.sync.lan_enabled.then(|| self.sync_badges.lan.as_ref().unwrap_or(&idle))
        } else {
            self.sync_badges.lan.as_ref()
        };
        if let Some((peers, tone)) = lan {
            let (mut button, dot) = badge(SyncTab::Lan, "lan", *tone);
            if wide {
                let mut avatars = div().flex().items_center();
                for (index, peer) in peers.iter().take(3).enumerate() {
                    avatars = avatars.child(
                        div()
                            .size(px(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .ml(px(if index == 0 { 0. } else { -5. }))
                            .rounded(rs(5.))
                            .border_1()
                            .border_color(rgb(0xFFFFFF))
                            .bg(ui_kit::theme::with_alpha(p.accent, 55))
                            .text_color(p.ink)
                            .font_family("Segoe MDL2 Assets")
                            .text_size(px(10.))
                            .child(settings::device_glyph(&peer.name)),
                    );
                }
                button = button.child(ui_kit::i18n::t(lang, "rope.dock.lan")).child(avatars);
                if let Some(extra) = overflow_count(peers.len(), 3) {
                    button = button.child(format!("+{}", count_text(extra)));
                }
            } else if !vertical {
                button = button.min_w(px(52.)).child(count_text(peers.len()));
            }
            let peers = peers.clone();
            badges.push(
                button
                    .when(!vertical, |d| d.child(dot))
                    .tooltip(move |_, cx| cx.new(|_| LanHint(peers.clone(), lang, p)).into())
                    .into_any_element(),
            );
        }
        if !vertical || enabled {
            let (tone, chunks, failure) = self.sync_badges.dav.unwrap_or((BadgeTone::Idle, None, None));
            let (button, dot) = badge(SyncTab::Dav, "cloud", tone);
            let mut button = button.children((!vertical).then(|| ui_kit::i18n::t(lang, "rope.dock.cloud")));
            let hint = if let Some((done, total)) = chunks {
                ui_kit::i18n::t(lang, "rope.dock.chunk_done_total").replace("{done}", &done.to_string()).replace("{total}", &total.to_string())
            } else if let Some(failure) = failure {
                failure_reason_for_language(lang, failure.reason.0, failure.reason.1).into()
            } else {
                match tone {
                    BadgeTone::Busy => ui_kit::i18n::t(lang, "rope.dock.syncing_or_retry_pending"),
                    BadgeTone::Online => ui_kit::i18n::t(lang, "rope.dock.cloud_connected"),
                    BadgeTone::Idle => ui_kit::i18n::t(lang, "rope.dock.cloud_paused"),
                }
                .into()
            };
            button = button.when(!vertical, |d| d.min_w(px(40.)).child(dot));
            if enabled {
                button = button.on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                    if *hovered && view.cloud_log.entered.is_none() {
                        view.open_cloud_log(cx);
                    } else if !hovered && view.cloud_log.entered.take().is_some() {
                        cx.notify();
                    }
                }));
                let mut anchor = div().relative().child(button);
                if log_progress > 0. {
                    let panel = div().absolute()
                        .when(vertical, |d| d.top(px(31.)).left(px(-110.)).w(px(260.)))
                        .when(!vertical, |d| d.top(px(27.)).left_0().w(px(402.).min(width * 0.60)))
                        .rounded(rs(10.)).border_1().border_color(p.rope).bg(p.card).shadow_md()
                        .overflow_hidden().opacity(log_progress).text_size(fs(11.)).text_color(p.ink)
                        .max_h(px((58. + 23. * self.cloud_log.rows.len() as f32) * log_progress))
                        .child(div().px(px(10.)).py(px(5.)).border_b_1().border_color(p.rope)
                            .child(t(lang, "rope.cloud.recent")).child(div().text_color(p.ink_soft).child(hint)))
                        .children(self.cloud_log.rows.is_empty().then(|| {
                            div().px(px(10.)).py(px(5.)).text_color(p.ink_soft).child(t(lang, "rope.cloud.empty"))
                        }))
                        .children(self.cloud_log.rows.iter().map(|(at, level, label)| {
                            div().h(px(23.)).px(px(10.)).flex().items_center().gap(px(7.))
                                .child(div().flex_none().text_color(p.ink_soft).child(timefmt::month_day_time(*at)))
                                .child(div().flex_1().min_w_0().truncate()
                                    .text_color(if level == "error" { p.accent } else { p.ink }).child(label.clone()))
                        }));
                    anchor = anchor.child(panel);
                }
                badges.push(anchor.into_any_element());
            } else {
                badges.push(button.tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into()).into_any_element());
            }
        }
        if !vertical {
            badges.extend(self.dav_transfer_buttons(false, lang, p, cx));
            badges.extend(self.tidy_button(false, lang, p, cx));
        }
        badges
    }

    pub(crate) fn memory_tag(&self, lang: Lang, p: Palette, cx: &App) -> Option<AnyElement> {
        self.memory_badge.shown.then(|| {
            let value = clip_store::maintenance::human_bytes(self.memory_badge.bytes);
            let seconds = app_state::read(cx).settings.memory_badge_refresh_seconds();
            let hint = t(lang, "rope.dock.private_working_set_hint")
                .replace("{value}", &value)
                .replace("{seconds}", &seconds.to_string());
            // 木夹纸签：和同步纸签同一水平线，顶部露出一小截木夹呼应晾衣绳。
            div()
                    .id("rope-memory-badge")
                    .relative()
                    .h(px(24.))
                    .px(px(9.))
                    .gap(px(5.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded(rs(12.))
                    .border_1()
                    .border_color(ui_kit::theme::with_alpha(p.rope, 140))
                    .bg(p.card)
                    .shadow_sm()
                    .text_size(px(11.))
                    .text_color(p.ink_soft)
                    .child(
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(px(8.))
                            .w(px(9.))
                            .h(px(7.))
                            .rounded(rs(2.))
                            .bg(p.peg_top)
                            .child(
                                div()
                                    .absolute()
                                    .left(px(1.))
                                    .right(px(1.))
                                    .bottom(px(1.))
                                    .h(px(2.5))
                                    .rounded(rs(1.))
                                    .bg(p.peg_bottom),
                            ),
                    )
                    .child(div().w(px(12.)).flex().justify_center().text_color(p.rope).child("▤"))
                    .child(t(lang, "rope.dock.private_working_set"))
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child(value),
                    )
                    .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                    .into_any_element()
        })
    }

    fn open_cloud_log(&mut self, cx: &mut Context<Self>) {
        let ticket = Instant::now();
        self.cloud_log.entered = Some(ticket);
        self.cloud_log.rows.clear();
        cx.notify();
        cx.spawn(async move |view, cx| {
            loop {
                let latest = cx.background_executor().spawn(async { ::sync::db::sync::recent_dav_log() }).await;
                let current = view.update(cx, |view, cx| {
                    if view.cloud_log.entered != Some(ticket) { return false; }
                    if view.cloud_log.rows != latest {
                        view.cloud_log.rows = latest;
                        cx.notify();
                    }
                    true
                }).unwrap_or(false);
                if !current { break; }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }).detach();
    }
}

#[cfg(test)]
mod badge_tests {
    use super::{
        BadgeTone, MemoryBadge, Peer, SyncBadges, SyncSettings, count_text, overflow_count,
        sync_activity,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn badges_require_enabled_channels_and_registered_devices_or_success() {
        let mut prefs = SyncSettings::default();
        let mut state = sync_activity::Snapshot::default();
        prefs.lan_enabled = true;
        // 手动同步成功也可以点亮云端，不要求开启自动同步。
        assert!(!prefs.webdav_enabled);
        assert!(SyncBadges::from_state(&prefs, &state).lan.is_none());
        assert!(SyncBadges::from_state(&prefs, &state).dav.is_none());
        let mut peer = Peer::default();
        peer.name = "Laptop".into();
        state.lan_peers = Some(vec![peer].into());
        state.dav_badge = Some(sync_activity::DavBadge {
            last_sync: 12,
            retry: true,
        });
        let badges = SyncBadges::from_state(&prefs, &state);
        assert_eq!(badges.lan.unwrap().1, BadgeTone::Idle);
        assert_eq!(badges.dav.unwrap().0, BadgeTone::Busy);
        prefs.lan_enabled = false;
        prefs.webdav_available = false;
        let badges = SyncBadges::from_state(&prefs, &state);
        assert!(badges.lan.is_none() && badges.dav.is_none());
    }

    #[test]
    fn device_count_keeps_three_avatars_and_five_tooltip_rows() {
        assert_eq!(overflow_count(3, 3), None);
        assert_eq!(overflow_count(4, 3), Some(1));
        assert_eq!(overflow_count(8, 5), Some(3));
        assert_eq!(count_text(usize::MAX), "999+");
    }

    #[test]
    fn memory_badge_respects_visibility_and_refresh_interval() {
        let mut badge = MemoryBadge::default();
        let now = Instant::now();
        assert!(badge.refresh(true, 5, now));
        assert!(badge.shown && badge.bytes > 0);
        assert_eq!(badge.sampled_at, Some(now));
        // 未到 5 秒不重读、不请求重绘。
        assert!(!badge.refresh(true, 5, now + Duration::from_secs(4)));
        assert_eq!(badge.sampled_at, Some(now));
        // 到点后重新取样。
        let due = now + Duration::from_secs(5);
        let _ = badge.refresh(true, 5, due);
        assert_eq!(badge.sampled_at, Some(due));
        // 关闭即隐藏并清空读数，重新开启会立刻取样。
        assert!(badge.refresh(false, 5, due + Duration::from_secs(1)));
        assert!(!badge.shown);
        assert_eq!(badge.bytes, 0);
        assert!(!badge.refresh(false, 5, due + Duration::from_secs(2)));
        assert!(badge.refresh(true, 10, due + Duration::from_secs(3)));
        assert_eq!(badge.interval_secs, 10);
    }
}
