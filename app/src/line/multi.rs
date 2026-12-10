use super::*;
use crate::shell::{
    i18n::{Lang, t},
    settings::{self, SyncTab},
};
use clip_store::settings::SyncSettings;
use crate::storage::sync_activity;
use crate::storage::sync_activity::Transport;
use crate::storage::sync_lan_service::Peer;
use crate::storage::sync_lan_service::Presence;
use crate::storage::timefmt;
use std::{sync::Arc, time::Duration};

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

    fn from_state(prefs: &SyncSettings, state: &sync_activity::Snapshot) -> Self {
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

fn words(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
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
            .border_color(crate::shell::theme::with_alpha(p.ink, 40))
            .shadow_sm()
            .px(px(10.))
            .py(px(6.))
            .text_color(p.ink)
            .text_size(px(11.))
            .child(match lang {
                Lang::Zh => format!("局域网 · {} 台已配对", peers.len()),
                Lang::En => format!("LAN · {} paired", peers.len()),
            });
        for peer in peers.iter().take(5) {
            let online = peer.presence() == Presence::Online;
            let status = if online {
                words(*lang, "在线", "Online")
            } else {
                words(*lang, "离线", "Offline")
            };
            let time = peer
                .last_sync
                .map(timefmt::day_and_time)
                .unwrap_or_else(|| words(*lang, "未同步", "Never synced").into());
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
                            .child(format!("{status} · {time}")),
                    ),
            );
        }
        if let Some(extra) = overflow_count(peers.len(), 5) {
            tip = tip.child(match lang {
                Lang::Zh => format!("还有 {extra} 台"),
                Lang::En => format!("{extra} more"),
            });
        }
        tip.child(div().pt(px(5.)).text_color(p.ink_soft).child(words(
            *lang,
            "点一下打开局域网同步",
            "Click to open LAN sync",
        )))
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

pub(super) const ACTIONS: [(Action, &str, &str); 5] = [
    (Action::Copy, "⧉", "merge_copy"),
    (Action::Paste, "⇩", "merge_paste"),
    (Action::Category, "◈", "merge_category"),
    (Action::Delete, "✕", "merge_delete"),
    (Action::Clear, "⊘", "merge_clear"),
];

pub(super) struct Hint(pub String);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(rs(6.))
            .bg(rgb(0x32302E))
            .text_color(rgb(0xFFFFFF))
            .text_size(px(11.))
            .child(self.0.clone())
    }
}

impl LineView {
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
        if ids.is_empty() {
            crate::notify::notice(crate::notify::Class::Result, "merge_need_select", "");
            return;
        }
        match action {
            Action::Copy | Action::Paste => {
                let target = clipboard::summon_target();
                clipboard::submit_selection(ids, action == Action::Paste, target);
            }
            Action::Category => {
                self.open_cat_pick(ids[0], at, cx);
                self.batch_category = Some(ids);
            }
            Action::Delete => {
                clipboard::remove_items(&ids);
                crate::notify::count(crate::notify::Class::Result, "nt_deleted", ids.len());
                self.items.retain(|item| !self.selected.contains(&item.id));
                self.selected.clear();
                self.selection_anchor = None;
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
        if next != self.sync_badges {
            self.sync_badges = next;
            cx.notify();
        }
    }

    pub(super) fn multi_toolbar(
        &self,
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
                        t(lang, "multi")
                    ),
                    self.multi,
                )
                .id("multi-mode")
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, swallow())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.multi = !view.multi;
                    if !view.multi {
                        view.selected.clear();
                        view.selection_anchor = None;
                    }
                    view.pending_copy.clear();
                    cx.notify();
                })),
            );
        if self.multi {
            controls = controls.child(
                capsule(
                    t(
                        lang,
                        if self.multi_expanded {
                            "multi_collapse"
                        } else {
                            "multi_expand"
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
        controls = controls.children(self.sync_badges(window, width, lang, palette, cx));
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
        let hidden_label = t(lang, "multi_hidden").replace("{n}", &hidden.to_string());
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
            for (action, glyph, key) in ACTIONS {
                let label = t(lang, key);
                row = row.child(
                    capsule(
                        if width >= px(1460.) {
                            label.into()
                        } else {
                            glyph.into()
                        },
                        false,
                    )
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

    fn sync_badges(
        &self,
        window: &Window,
        width: Pixels,
        lang: Lang,
        p: Palette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let wide = width >= px(1460.);
        let breathe = !app_state::read(cx).settings.reduced_motion && window.is_visible();
        let badge = |tab, glyph, tone| {
            let color = match tone {
                BadgeTone::Online => rgb(0x649374),
                BadgeTone::Idle => rgb(0x989391),
                BadgeTone::Busy => {
                    let alpha = if breathe {
                        self.frames.request(window, cx);
                        let seconds = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default();
                        let phase = (seconds.as_millis() % 1600) as f32 / 1600.;
                        180. - 75. * (phase * std::f32::consts::TAU).cos()
                    } else {
                        255.
                    };
                    crate::shell::theme::with_alpha(rgb(0xC08A2E), alpha as u8)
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
                .child(div().child(glyph));
            let dot = div().size(px(6.)).flex_none().rounded_full().bg(color);
            (
                button
                    .id(match tab {
                        SyncTab::Lan => "sync-lan",
                        SyncTab::Dav => "sync-dav",
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| view.swallow_blank = true),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        crate::platform::global_click::keep_open_for(800);
                        cx.defer(move |cx| settings::open_sync(cx, tab));
                    }))
                    .tooltip_show_delay(Duration::from_millis(150)),
                dot,
            )
        };
        let mut badges = Vec::with_capacity(2);
        if let Some((peers, tone)) = &self.sync_badges.lan {
            let (mut button, dot) = badge(SyncTab::Lan, "⇄", *tone);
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
                            .bg(crate::shell::theme::with_alpha(p.accent, 55))
                            .text_color(p.ink)
                            .font_family("Segoe MDL2 Assets")
                            .text_size(px(10.))
                            .child(settings::device_glyph(&peer.name)),
                    );
                }
                button = button.child(words(lang, "局域网", "LAN")).child(avatars);
                if let Some(extra) = overflow_count(peers.len(), 3) {
                    button = button.child(format!("+{}", count_text(extra)));
                }
            } else {
                button = button.min_w(px(52.)).child(count_text(peers.len()));
            }
            let peers = peers.clone();
            badges.push(
                button
                    .child(dot)
                    .tooltip(move |_, cx| cx.new(|_| LanHint(peers.clone(), lang, p)).into())
                    .into_any_element(),
            );
        }
        if let Some((tone, chunks, failure)) = self.sync_badges.dav {
            let (mut button, dot) = badge(SyncTab::Dav, "☁", tone);
            if wide {
                button = button.child(words(lang, "云端", "Cloud"));
            }
            let hint = if let Some((done, total)) = chunks {
                match lang {
                    Lang::Zh => format!("第 {done}/{total} 块"),
                    Lang::En => format!("Chunk {done}/{total}"),
                }
            } else if let Some(failure) = failure {
                words(lang, failure.reason.0, failure.reason.1).into()
            } else {
                match tone {
                    BadgeTone::Busy => words(lang, "同步中或待重试", "Syncing or retry pending"),
                    BadgeTone::Online => words(lang, "云端已连接", "Cloud connected"),
                    BadgeTone::Idle => words(lang, "云端已暂停", "Cloud paused"),
                }
                .into()
            };
            badges.push(
                button
                    .min_w(px(40.))
                    .child(dot)
                    .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
                    .into_any_element(),
            );
        }
        badges
    }
}

#[cfg(test)]
mod badge_tests {
    use super::{
        BadgeTone, Peer, SyncBadges, SyncSettings, count_text, overflow_count, sync_activity,
    };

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
}
