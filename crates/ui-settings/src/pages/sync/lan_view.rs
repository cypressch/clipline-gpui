//! 局域网设备卡片、配对和本地网络设置。

use ::sync::{sync_activity::Transport, sync_lan_service::{self as lan, PairState}};
use clip_store::settings::SyncSettings;
use gpui_kit::{component::input::{InputEvent, InputState}, prelude::FluentBuilder, *};
use ui_kit::{app_state, i18n::Lang, theme::{self, Palette}, widgets::{ActionTone, paper_action, switch_track}};

use super::{PeerAction, device_icon, view::{controls, note, pairing_digits, paper_input, section}};
use crate::settings::SettingsView;


fn offline_peer_controls(peer: &lan::Peer, lan_enabled: bool) -> (&'static str, PeerAction) {
    if !peer.enabled {
        return ("settings.sync.disconnected", PeerAction::Remove);
    }
    let key = if lan_enabled { "settings.sync.peer_offline" } else { "settings.sync.peer_lan_off" };
    (key, PeerAction::Disconnect)
}

impl SettingsView {
    fn paired_card(&self, peer: &lan::Peer, settings: &SyncSettings, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Div {
        let presence = if settings.lan_enabled { peer.presence() } else { lan::Presence::Offline };
        let gray = presence == lan::Presence::Offline;
        let (offline_key, destructive) = offline_peer_controls(peer, settings.lan_enabled);
        let failure = match (settings.lan_enabled && peer.enabled, peer.status.as_str()) {
            (true, "offline_identity") => Some("settings.sync.peer_identity_changed"),
            (true, "offline_protocol") => Some("settings.sync.peer_heartbeat_invalid"),
            _ => None,
        };
        let (state, color) = match presence {
            lan::Presence::Online => (ui_kit::i18n::t(lang, "settings.sync.online"), rgb(0x38805e)),
            lan::Presence::Reconnecting => (ui_kit::i18n::t(lang, "settings.sync.reconnecting"), rgb(0xad721f)),
            lan::Presence::Offline => (ui_kit::i18n::t(lang, offline_key), p.ink_soft),
            lan::Presence::Checking => (ui_kit::i18n::t(lang, "settings.sync.checking"), p.ink_soft),
        };
        let mut meta = peer.addr.clone();
        for (caption, time) in [(ui_kit::i18n::t(lang, "settings.sync.last_sync"), peer.last_sync), (ui_kit::i18n::t(lang, "settings.sync.last_online"), peer.last_seen)] {
            if let Some(time) = time {
                if !meta.is_empty() { meta.push_str(" · "); }
                meta.push_str(&format!("{caption} {}", clip_win::timefmt::day_and_time(time)));
            }
        }
        let available = settings.lan_enabled && !self.sync.lan_transferring;
        let transfer = available && !self.sync.activity.as_ref().is_some_and(|s| s.is_paused(Transport::Lan));
        let uid = &peer.uid;
        let mut actions = controls().gap_1().justify_end().max_w(relative(0.64));
        if gray {
            let uid = uid.clone();
            actions = actions.child(paper_action(SharedString::from(format!("lan-resume-{uid}")), p, ActionTone::Paper, available)
                .child(ui_kit::i18n::t(lang, "settings.sync.connect"))
                .on_click(cx.listener(move |view, _, _, cx| view.peer_action(&uid, PeerAction::Connect, lang, cx))));
        } else {
            for (pull, caption) in [(false, ui_kit::i18n::t(lang, "settings.sync.sync_now")), (true, ui_kit::i18n::t(lang, "settings.sync.pull_only"))] {
                let uid = uid.clone();
                actions = actions.child(paper_action(SharedString::from(format!("lan-sync-{uid}-{pull}")), p, ActionTone::Paper, transfer)
                    .child(caption)
                    .on_click(cx.listener(move |view, _, _, cx| view.run_lan(&uid, pull, lang, cx))));
            }
        }
        let can_change = !self.sync.lan_transferring && (available || destructive == PeerAction::Disconnect);
        let armed = self.sync.lan_confirmation.as_ref().is_some_and(|(id, action, until)| {
            id == uid && *action == destructive && std::time::Instant::now() < *until
        });
        let title = match (destructive == PeerAction::Remove, armed) {
            (true, true) => ui_kit::i18n::t(lang, "settings.sync.confirm_removal"),
            (true, false) => ui_kit::i18n::t(lang, "settings.sync.remove_device"),
            (false, true) => ui_kit::i18n::t(lang, "settings.sync.confirm_disconnect"),
            (false, false) => ui_kit::i18n::t(lang, "settings.sync.disconnect"),
        };
        let uid = uid.clone();

        let draft = super::device_scope::Draft::new(peer);
        actions = actions
            .map(|actions| actions.child(paper_action(SharedString::from(format!("lan-scope-{uid}")), p, ActionTone::Paper, true)
                .child(ui_kit::i18n::t(lang, "settings.sync.scope"))
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.open_scope(window, cx);
                    if view.sync.scope_focus.is_some() { view.sync.device_scope = Some(draft.clone()); }
                }))))
            .child(paper_action(SharedString::from(format!("lan-peer-action-{uid}")), p, ActionTone::Warning, can_change)
                .child(title)
                .on_click(cx.listener(move |view, _, _, cx| view.peer_action(&uid, destructive, lang, cx))));
        let scope = if peer.scope_invalid { "settings.sync.device_scope.invalid" }
            else if peer.scope.is_some() { "settings.sync.device_scope.custom" }
            else { "settings.sync.device_scope.follow" };
        let summary = ui_kit::i18n::t(lang, "settings.sync.device_scope.counts")
            .replace("{waiting}", &peer.scope_waiting.to_string())
            .replace("{skipped}", &peer.scope_skipped.to_string());
        div().min_h(px(58.)).px_3().py_1().flex().items_center().gap_2()
            .bg(if gray { theme::with_alpha(p.ink_soft, 18) } else { p.card })
            .rounded(theme::rs(8.))
            .child(device_icon(p, &peer.name, 34.))
            .child(div().flex_1().min_w_0()
                .child(div().flex().items_center().gap_2().text_size(px(13.))
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(if peer.name.is_empty() { ui_kit::i18n::t(lang, "settings.sync.unnamed_device").to_owned() } else { peer.name.clone() }))
                    .child(div().flex_none().text_size(px(11.)).text_color(color).child(format!("● {state}"))))
                .when(!meta.is_empty(), |el| el.child(note(p, meta)))
                .when_some(failure, |el, key| el.child(note(p, ui_kit::i18n::t(lang, key))))
                .map(|el| el.child(note(p, format!("{} · {summary}", ui_kit::i18n::t(lang, scope))))))
            .child(actions)
    }

    pub(super) fn lan_sections(
        &mut self,
        settings: &SyncSettings,
        lang: Lang,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Div; 3] {
        if self.sync.port.is_none() {
            let value = settings.lan_port.to_string();
            let port = cx.new(|cx| InputState::new(window, cx).placeholder(ui_kit::i18n::t(lang, "settings.sync.lan_port_placeholder")));
            port.update(cx, |input, cx| input.set_value(value, window, cx));
            cx.subscribe(&port, move |view, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => view.save_lan_port(lang, cx),
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                InputEvent::Change => {}
            })
            .detach();
            self.sync.port = Some(port);
        }
        let port = self.sync.port.as_ref().unwrap();
        let can_edit_port =
            settings.lan_enabled && self.sync.lan_job.is_none() && !self.sync.lan_transferring;
        let mut devices = section(p, ui_kit::i18n::t(lang, "settings.sync.my_devices"), None);
        if let Some(peers) = self.sync.paired_devices().filter(|p| !p.is_empty()) {
            devices = devices.children(peers.iter().map(|peer| self.paired_card(peer, settings, lang, p, cx)));
        } else {
            devices = devices.child(
                note(
                    p,
                    match self.sync.paired_devices() {
                        Some(_) => ui_kit::i18n::t(lang, "settings.sync.no_paired_devices"),
                        None => ui_kit::i18n::t(lang, "settings.sync.no_device_records_available"),
                    },
                )
                .px_3()
                .py_2()
                .border_1()
                .border_color(p.ink_soft)
                .rounded(theme::rs(8.)),
            );
        }
        let mut pairing = section(p, ui_kit::i18n::t(lang, "settings.sync.add_device"), None)
            .child(note(p, ui_kit::i18n::t(lang, "settings.sync.open_pairing_on_both_devices_on")));
        if let Some(job) = self.sync.lan_job.as_ref().filter(|_| settings.lan_enabled) {
            use std::time::Instant;
            let seconds = job
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs()
                .saturating_add(1)
                .min(120);
            let state = job.state();
            let failed = matches!(state, PairState::Failed(_));
            if !failed {
                let status = match &state {
                    PairState::Searching(_) => ui_kit::i18n::t(lang, "settings.sync.looking_for_nearby_devices"),
                    PairState::Connecting => ui_kit::i18n::t(lang, "settings.sync.connecting"),
                    PairState::ShowCode(_) => ui_kit::i18n::t(lang, "settings.sync.enter_these_digits_on_the_device"),
                    PairState::EnterCode => ui_kit::i18n::t(lang, "settings.sync.enter_the_six_digits_shown_on"),
                    PairState::Verifying => ui_kit::i18n::t(lang, "settings.sync.verifying_pairing_code"),
                    _ => ui_kit::i18n::t(lang, "settings.sync.waiting_for_a_connection_select_a"),
                };
                let code = match &state {
                    PairState::ShowCode(code) => Some(pairing_digits(p, code)),
                    _ => None,
                };
                let search = (settings.lan_discovery
                    && matches!(state, PairState::Waiting | PairState::Found(_) | PairState::ManualOnly))
                .then(|| {
                    paper_action("lan-find", p, ActionTone::Primary, true)
                        .child(ui_kit::i18n::t(lang, "settings.sync.find_nearby_devices"))
                        .on_click(cx.listener(|view, _, _, _| {
                            if let Some(job) = &view.sync.lan_job {
                                job.search();
                            }
                        }))
                });
                pairing = pairing.child(controls().gap_3().p_3().rounded(theme::rs(8.))
                    .bg(theme::with_alpha(p.accent, 24))
                    .border_1().border_color(theme::with_alpha(p.accent, 80))
                    .children(code)
                    .child(div().flex_1().min_w(px(140.))
                        .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} · {seconds}s", ui_kit::i18n::t(lang, "settings.sync.pairing"))))
                        .child(note(p, status))).children(search));
            }
            if !matches!(state, PairState::EnterCode) {
                self.sync.lan_code = None;
            }
            match state {
                PairState::Failed(_) => {
                    pairing = pairing.child(
                        paper_action("lan-retry", p, ActionTone::Primary, settings.lan_enabled)
                            .child(ui_kit::i18n::t(lang, "settings.sync.retry_pairing"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sync.lan_job = None;
                                view.start_lan_pairing(lang, cx);
                            })),
                    );
                }
                PairState::EnterCode => {
                    let input = self.sync.lan_code.get_or_insert_with(|| {
                        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ui_kit::i18n::t(lang, "settings.sync.pairing_code_placeholder")));
                        cx.subscribe(&input, |view, _, event: &InputEvent, cx| match event {
                            InputEvent::PressEnter { .. } => view.submit_lan_code(cx),
                            InputEvent::Focus | InputEvent::Blur | InputEvent::Change => cx.notify(),
                        }).detach();
                        input
                    });
                    let valid = lan::valid_pairing_code(&input.read(cx).value());
                    pairing = pairing.child(controls()
                        .child(div().w(px(128.)).child(paper_input(input, p, false, window, cx)))
                        .child(paper_action("lan-submit-code", p, ActionTone::Primary, valid)
                            .child(ui_kit::i18n::t(lang, "settings.sync.verify_and_pair"))
                            .on_click(cx.listener(|view, _, _, cx| view.submit_lan_code(cx)))));
                }
                PairState::Connecting | PairState::ShowCode(_) | PairState::Verifying | PairState::Done => {}
                state => {
                    let ip = self.sync.fields.as_ref().unwrap()[5].clone();
                    pairing = pairing.child(
                        controls()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(140.))
                                    .child(paper_input(&ip, p, false, window, cx)),
                            )
                            .child(
                                paper_action("lan-connect", p, ActionTone::Paper, true)
                                    .child(ui_kit::i18n::t(lang, "settings.sync.connect_by_ip"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let addr = lan::address(
                                            &ip.read(cx).value().to_string(),
                                            app_state::read(cx).settings.sync.lan_port,
                                        );
                                        if let (Some(job), Some(addr)) = (&view.sync.lan_job, addr)
                                        {
                                            job.connect(addr);
                                            view.sync.lan_notice = None;
                                        } else {
                                            view.sync.lan_notice = Some(ui_kit::i18n::t(lang, "settings.sync.enter_a_local_ipv4_address_and"));
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                    if matches!(state, PairState::ManualOnly) {
                        pairing = pairing.child(note(
                            p,
                            ui_kit::i18n::t(lang, "settings.sync.discovery_unavailable_enter_an_ip_to"),
                        ));
                    }
                    let searching = matches!(state, PairState::Searching(_));
                    if let PairState::Found(addresses) | PairState::Searching(addresses) = state {
                        if addresses.is_empty() && !searching {
                            pairing = pairing.child(note(
                                p,
                                ui_kit::i18n::t(lang, "settings.sync.no_devices_found_try_entering_an"),
                            ));
                        }
                        pairing = pairing.children(addresses.into_iter().map(|addr| {
                            let known = self.sync.paired_devices().unwrap_or_default().iter()
                                .find(|peer| peer.addr.parse::<std::net::SocketAddrV4>().ok() == Some(addr));
                            let can_pair = known.is_none();
                            let name = known.filter(|peer| !peer.name.is_empty())
                                .map(|peer| peer.name.as_str()).unwrap_or(ui_kit::i18n::t(lang, "settings.sync.lan_device"));
                            div().h(px(47.)).px_3().flex().items_center().gap_2().bg(p.card)
                                .rounded(theme::rs(8.))
                                .child(device_icon(p, known.map_or("", |peer| peer.name.as_str()), 30.))
                                .child(div().flex_1().min_w_0().text_size(px(12.))
                                    .child(div().flex().items_center().gap_2()
                                        .child(div().truncate().child(name.to_owned()))
                                        .when(known.is_some(), |row| row.child(div().px_2().rounded_full()
                                            .bg(theme::with_alpha(rgb(0x38805e), 35)).text_color(rgb(0x38805e))
                                            .child(ui_kit::i18n::t(lang, "settings.sync.paired")))))
                                    .child(note(p, format!("{} · {}", addr.ip(), addr.port()))))
                                .child(paper_action(SharedString::from(format!("lan-find-{addr}")), p, ActionTone::Paper, known.is_none())
                                    .child(ui_kit::i18n::t(lang, "settings.sync.pair"))
                                    .on_click(cx.listener(move |view, _, _, _| {
                                        if can_pair && let Some(job) = &view.sync.lan_job { job.connect(addr); }
                                    })))
                        }));
                        if searching {
                            pairing = pairing.child(div().h(px(47.)).px_3().flex().items_center().gap_2()
                                .border_1().border_dashed().border_color(p.ink_soft).rounded(theme::rs(8.))
                                .child(div().size(px(30.)).rounded(theme::rs(6.)).bg(theme::with_alpha(p.ink_soft, 32)))
                                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.looking_for_nearby_devices"))));
                        }
                    }
                }
            }
            pairing = pairing.child(
                paper_action("lan-cancel", p, ActionTone::Paper, true)
                    .child(if failed {
                        ui_kit::i18n::t(lang, "settings.sync.close")
                    } else {
                        ui_kit::i18n::t(lang, "settings.sync.cancel_pairing")
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.sync.lan_job = None;
                        view.sync.lan_code = None;
                        cx.notify();
                    })),
            );
        } else {
            pairing = pairing.child(
                paper_action("lan-open", p, ActionTone::Primary, settings.lan_enabled)
                    .child(ui_kit::i18n::t(lang, "settings.sync.open_pairing_window"))
                    .on_click(cx.listener(move |view, _, _, cx| view.start_lan_pairing(lang, cx))),
            );
        }
        pairing = pairing.children(self.sync.lan_notice.map(|text| note(p, text)));
        let network = section(p, ui_kit::i18n::t(lang, "settings.sync.local_network_sync"), None)
            .child(
                controls()
                    .justify_between()
                    .child(note(
                        p,
                        ui_kit::i18n::t(lang, "settings.sync.enable_push_and_pull_with_paired"),
                    ))
                    .child(
                        switch_track("sync-lan", settings.lan_enabled, p, true).on_click(
                            cx.listener(move |view, _, _, cx| {
                                let mut next = app_state::read(cx).settings.sync.clone();
                                next.lan_enabled = !next.lan_enabled;
                                let disabled = !next.lan_enabled;
                                if view.save_sync_options(next, lang, cx) && disabled {
                                    view.sync.lan_job = None;
                                    view.sync.lan_code = None;
                                    view.sync.lan_confirmation = None;
                                }
                            }),
                        ),
                    ),
            )
            .child(
                controls()
                    .child(note(p, ui_kit::i18n::t(lang, "settings.sync.port")))
                    .child(div().w(px(84.)).child(paper_input(port, p, !can_edit_port, window, cx)))
                    .child(paper_action("lan-save-port", p, ActionTone::Paper, can_edit_port)
                        .child(ui_kit::i18n::t(lang, "settings.sync.save_port"))
                        .on_click(cx.listener(move |view, _, _, cx| view.save_lan_port(lang, cx))))
                    .child(note(p, ui_kit::i18n::t(lang, "settings.sync.discovery")))
                    .child(
                        switch_track(
                            "sync-discovery",
                            settings.lan_discovery,
                            p,
                            settings.lan_enabled && self.sync.lan_job.is_none(),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.sync.lan_job.is_some() {
                                return;
                            }
                            let mut next = app_state::read(cx).settings.sync.clone();
                            if next.lan_enabled {
                                next.lan_discovery = !next.lan_discovery;
                                view.save_sync_options(next, lang, cx);
                            }
                        })),
                    ),
            )
            .child(
                controls()
                    .justify_between()
                    .child(note(p, ui_kit::i18n::t(lang, "settings.sync.automatic_sync_push_and_pull_with")))
                    .child(
                        switch_track(
                            "sync-lan-auto",
                            settings.lan_enabled && settings.lan_auto_sync,
                            p,
                            settings.lan_enabled,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let mut next = app_state::read(cx).settings.sync.clone();
                            if next.lan_enabled {
                                next.lan_auto_sync = !next.lan_auto_sync;
                                view.save_sync_options(next, lang, cx);
                            }
                        })),
                    ),
            );
        let network =
            network.children(self.sync.port_notice.map(|(ok, text)| {
                note(p, text).text_color(if ok { p.ink_soft } else { p.accent })
            }));
        [devices, pairing, network]
    }
}


#[cfg(test)]
mod tests {
    use super::{lan, offline_peer_controls, PeerAction};

    #[test]
    fn transport_pause_and_offline_presence_do_not_disconnect_the_saved_peer() {
        let mut peer = lan::Peer::default();
        peer.enabled = true;
        peer.status = String::from("offline");
        for (enabled, key) in [
            (false, "settings.sync.peer_lan_off"),
            (true, "settings.sync.peer_offline"),
        ] {
            let (state, action) = offline_peer_controls(&peer, enabled);
            assert_eq!(state, key);
            assert!(action == PeerAction::Disconnect);
        }
        peer.enabled = false;
        assert_eq!(offline_peer_controls(&peer, false).0, "settings.sync.disconnected");
        assert!(offline_peer_controls(&peer, false).1 == PeerAction::Remove);
    }
}
