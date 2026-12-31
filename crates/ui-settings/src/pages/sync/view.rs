//! 同步页布局、WebDAV 表单、传输状态和范围浮层。

use ::sync::{
    sync_activity::{self, Outcome, Phase, Progress, Transport},
    sync_lan_service as lan,
    sync_worker::{self, RoundStatus, Transfer},
};
use clip_store::settings::{SyncChunkSize, SyncSettings};
use gpui_kit::{component::input::{Input, InputEvent, InputState}, prelude::FluentBuilder, *};
use ui_kit::{app_state, i18n::Lang, overlay::SyncTab, theme::{self, Palette}, widgets::{ActionTone, paper_action, rope_slider_labeled, segmented, switch_track}};
use zeroize::Zeroizing;

use super::{actions::{Action, pending_conflicts}, label};
use crate::settings::SettingsView;

// 滑杆按实际 MB 标尺绘制，落点吸附到最近的协议档位。
pub(super) fn section(p: Palette, title: &str, badge: Option<&str>) -> Div {
    section_with_action(p, title, badge, None)
}

fn section_with_action(
    p: Palette,
    title: &str,
    badge: Option<&str>,
    action: Option<AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py(px(13.))
        .border_t_1()
        .border_color(theme::with_alpha(p.ink_soft, 48))
        .child(
            controls()
                .gap(px(7.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().size(px(6.)).rounded_full().bg(p.accent))
                .child(title.to_owned())
                .children(badge.map(|text| {
                    note(p, text.to_owned())
                        .px_2()
                        .py(px(2.))
                        .rounded(theme::rs(8.))
                        .bg(theme::with_alpha(p.ink_soft, 22))
                }))
                .children(action.map(|action| div().ml_auto().child(action))),
        )
}

pub(super) fn note(p: Palette, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(p.ink_soft)
        .child(text.into())
}

fn field(title: &str, input: impl IntoElement, align_right: bool) -> Div {
    controls()
        .gap_2()
        .text_size(px(12.))
        .child(
            div()
                .w(px(96.))
                .flex_shrink_0()
                .when(align_right, |label| label.text_right())
                .child(title.to_owned()),
        )
        .child(div().flex_1().min_w(px(0.)).child(input))
}

pub(in crate::settings::pages) fn paper_input(
    state: &Entity<InputState>,
    p: Palette,
    disabled: bool,
    window: &Window,
    cx: &App,
) -> Input {
    let focused = !disabled && state.read(cx).focus_handle(cx).is_focused(window);
    Input::new(state)
        .appearance(false)
        .focus_bordered(false)
        .disabled(disabled)
        .bg(p.card)
        .rounded(theme::rs(6.))
        .border_1()
        .border_color(if focused {
            p.accent
        } else {
            theme::with_alpha(p.ink_soft, 48)
        })
        .text_color(p.ink)
        .opacity(if disabled { 0.55 } else { 1. })
}

pub(super) fn pairing_digits(p: Palette, code: &str) -> Div {
    div()
        .flex()
        .gap(px(5.))
        .children(code.chars().map(|digit| {
            div()
                .w(px(24.))
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .bg(p.card)
                .border_1()
                .border_color(theme::with_alpha(p.ink_soft, 48))
                .border_t_2()
                .border_color(p.accent)
                .rounded(theme::rs(5.))
                .font_family("Consolas")
                .text_size(px(18.))
                .text_color(p.ink)
                .child(digit.to_string())
        }))
}

fn transport_label(lang: Lang, transport: Transport) -> &'static str {
    match transport {
        Transport::Lan => ui_kit::i18n::t(lang, "settings.sync.lan"),
        Transport::Dav => "WebDAV",
    }
}

fn batch_counts(lang: Lang, progress: &Progress) -> String {
    ui_kit::i18n::t(lang, "settings.sync.0_pushed_1_received_confirmed_batches").replace("{0}", &progress.sent.to_string()).replace("{1}", &progress.received.to_string())
}

fn progress_label(lang: Lang, progress: &Progress) -> String {
    let phase = match progress.phase {
        Phase::Connect => ui_kit::i18n::t(lang, "settings.sync.verifying_connection"),
        Phase::Push => ui_kit::i18n::t(lang, "settings.sync.pushing"),
        Phase::Pull => ui_kit::i18n::t(lang, "settings.sync.pulling"),
    };
    format!(
        "{} · {phase} · {}",
        transport_label(lang, progress.transport),
        batch_counts(lang, progress)
    )
}

fn sync_meter(p: Palette, lang: Lang, progress: Progress) -> Div {
    let track = || {
        div()
            .w_full()
            .h(px(5.))
            .rounded_full()
            .bg(theme::with_alpha(p.ink_soft, 30))
    };
    if let Some((done, total)) = progress.chunks {
        let fraction = done as f32 / total.max(1) as f32;
        return div()
            .child(
                track().child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(p.accent),
                ),
            )
            .child(note(
                p,
                ui_kit::i18n::t(lang, "settings.sync.current_object_done_total_chunks_verified").replace("{done}", &done.to_string()).replace("{total}", &total.to_string()),
            ));
    }
    // 总批数未知时只标记当前阶段，不用固定百分比冒充传输量。
    div()
        .flex()
        .gap_1()
        .children([Phase::Connect, Phase::Push, Phase::Pull].map(|phase| {
            div()
                .flex_1()
                .min_w_0()
                .child(track().when(phase == progress.phase, |bar| bar.bg(p.accent)))
                .child(note(
                    p,
                    match phase {
                        Phase::Connect => ui_kit::i18n::t(lang, "settings.sync.connect_2"),
                        Phase::Push => ui_kit::i18n::t(lang, "settings.sync.push"),
                        Phase::Pull => ui_kit::i18n::t(lang, "settings.sync.pull"),
                    },
                ))
        }))
}

pub(super) fn controls() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

impl SettingsView {
    pub(in crate::settings) fn page_sync(
        &mut self,
        content: Div,
        settings: &SyncSettings,
        lang: Lang,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.sync.fields.is_none() {
            let draft = sync_worker::form_draft(&settings.device_name);
            self.sync.draft_notice = draft.as_ref().err().copied();
            let fields = std::array::from_fn(|index| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(matches!(index, 2 | 3))
                        .placeholder(match index {
                            4 => ui_kit::i18n::t(lang, "settings.sync.enter_a_device_name"),
                            5 => "192.168.1.20:47821",
                            _ => "",
                        })
                });
                let value = draft.as_ref().map_or_else(
                    |_| {
                        if index == 4 {
                            settings.device_name.as_str()
                        } else {
                            ""
                        }
                    },
                    |draft| draft[index].as_str(),
                );
                input.update(cx, |input, cx| input.set_value(value, window, cx));
                input
            });
            for input in &fields {
                cx.subscribe(input, |view, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                        cx.notify();
                    }
                    if matches!(event, InputEvent::Change)
                        && let Some(fields) = &view.sync.fields
                        && fields.contains(&input)
                    {
                        let values = fields
                            .each_ref()
                            .map(|field| Zeroizing::new(field.read(cx).text().to_string()));
                        let notice =
                            sync_worker::save_form_draft(values.each_ref().map(|v| v.as_str()))
                                .err();
                        if view.sync.draft_notice != notice {
                            view.sync.draft_notice = notice;
                            cx.notify();
                        }
                    }
                })
                .detach();
            }
            self.sync.fields = Some(fields);
        }
        let fields = self.sync.fields.as_ref().unwrap().clone();
        if !self.sync.checked && !self.sync.busy {
            self.sync.busy = true;
            let visit = self.sync.visit;
            cx.spawn(async move |this, cx| {
                let (ready, conflicts, peers, membership_locked, field_level_active, field_level_detached) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            sync_worker::configured_target(),
                            pending_conflicts(),
                            lan::peers(),
                            sync_worker::webdav_membership_locked(),
                            sync_worker::webdav_field_level(),
                            sync_worker::webdav_field_detached(),
                        )
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.sync.visit == visit {
                        view.sync.checked = true;
                        view.sync.lan_peers = peers;
                        view.sync.set_target(ready);
                        view.sync.conflicts = conflicts;
                        view.sync.membership_locked = membership_locked;
                        view.sync.field_level_active = field_level_active;
                        view.sync.field_level_detached = field_level_detached;
                    }
                    view.sync.busy = false;
                    cx.notify();
                });
            })
            .detach();
        }
        if self.sync.activity.is_none() {
            self.watch_sync_activity(cx);
        }
        let busy = self.sync.busy;
        let ready = self.sync.target.is_some();
        let tab = self.sync.tab.unwrap_or(if !settings.lan_enabled && ready {
            SyncTab::Dav
        } else {
            SyncTab::Lan
        });
        let cloud = settings.webdav_available;
        let cloud_editable = cloud && !busy;
        let lan_editable = settings.lan_enabled && !busy;
        let passphrase_editable = (cloud || settings.lan_enabled) && !busy;
        let passphrase = &fields[3];
        if !passphrase_editable && !passphrase.read(cx).presentation().is_masked() {
            passphrase.update(cx, |input, cx| input.set_masked(true, window, cx));
        }
        let name = &fields[4];
        let cloud_switch = switch_track("sync-dav-master", cloud, p, !busy).on_click(cx.listener(
            move |view, _, _, cx| {
                if view.sync.busy {
                    return;
                }
                let mut next = app_state::read(cx).settings.sync.clone();
                next.webdav_available = !next.webdav_available;
                if view.save_sync_options(next, lang, cx) {
                    view.sync.acknowledged = false;
                }
            },
        ));
        let toggle = switch_track(
            "dav-automatic",
            settings.webdav_enabled,
            p,
            cloud_editable && (ready || settings.webdav_enabled),
        )
        .on_click(cx.listener(move |view, _, _, cx| {
            if view.sync.busy {
                return;
            }
            let mut next = app_state::read(cx).settings.sync.clone();
            if !next.webdav_available || (!next.webdav_enabled && view.sync.target.is_none()) {
                return;
            }
            next.webdav_enabled = !next.webdav_enabled;
            view.save_sync_options(next, lang, cx);
        }));
        let weak = cx.entity().downgrade();
        let interval = cloud_editable.then(|| segmented(
            "dav-interval",
            SyncSettings::WEBDAV_INTERVALS.map(|minutes| {
                let label = if minutes == 60 {
                    ui_kit::i18n::t(lang, "settings.sync.one_hour").to_owned()
                } else {
                    ui_kit::i18n::t(lang, "settings.sync.minutes").replace("{n}", &minutes.to_string())
                };
                (minutes, label)
            }),
            settings.webdav_interval(),
            move |minutes, _, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let mut next = app_state::read(cx).settings.sync.clone();
                    if !view.sync.busy && next.webdav_available && next.webdav_interval() != minutes {
                        next.webdav_interval_minutes = minutes;
                        view.save_sync_options(next, lang, cx);
                    }
                });
            },
        ));
        let mib = SyncChunkSize::dav_mib(settings.chunk_kib);
        let weak = cx.entity().downgrade();
        let chunks = cloud_editable.then(|| {
            rope_slider_labeled(
                "dav-chunk",
                mib,
                SyncChunkSize::DAV_MIB,
                format!("{mib} MiB"),
                p,
                std::rc::Rc::new(move |value, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        let mut next = app_state::read(cx).settings.sync.clone();
                        let kib = value * SyncChunkSize::KIB_PER_MIB;
                        if !view.sync.busy && next.webdav_available && next.chunk_kib != kib {
                            next.chunk_kib = kib;
                            view.save_sync_options(next, lang, cx);
                        }
                    });
                }),
            )
        });
        let actions = [
            (
                "dav-test",
                ui_kit::i18n::t(lang, "settings.sync.test_connection"),
                Action::Test,
                true,
                ActionTone::Paper,
            ),
            (
                "dav-register",
                ui_kit::i18n::t(lang, "settings.sync.register_webdav_folder"),
                Action::Register,
                self.sync.can_register_webdav(settings.webdav_enabled),
                ActionTone::Primary,
            ),
            (
                "dav-upload",
                ui_kit::i18n::t(lang, "settings.sync.upload_one_batch"),
                Action::Transfer(Transfer::Push),
                ready,
                ActionTone::Primary,
            ),
            (
                "dav-pull",
                ui_kit::i18n::t(lang, "settings.sync.pull_from_cloud"),
                Action::Transfer(Transfer::Pull),
                ready,
                ActionTone::Paper,
            ),
        ];
        let paused = self
            .sync
            .activity
            .as_ref()
            .is_some_and(|state| state.is_paused(Transport::Dav));
        let [test, register, upload, pull] = actions.map(|(id, title, action, allowed, tone)| {
            let enabled = allowed
                && cloud_editable
                && !(matches!(action, Action::Transfer(_)) && paused);
            let button = paper_action(id, p, tone, enabled).child(title);
            if enabled {
                button
                    .on_click(cx.listener(move |view, _, _, cx| view.run_webdav(action, lang, cx)))
            } else {
                button
            }
        });
        let (ok, status) = if busy {
            (true, ui_kit::i18n::t(lang, "settings.sync.working").into())
        } else {
            self.sync.status.clone().unwrap_or((
                true,
                if ready {
                    ui_kit::i18n::t(lang, "settings.sync.webdav_folder_registered")
                } else {
                    ui_kit::i18n::t(lang, "settings.sync.no_webdav_folder_registered")
                }
                .into(),
            ))
        };
        let transfer_hint = if !cloud || busy {
            None
        } else if !ready && settings.webdav_enabled {
            Some(ui_kit::i18n::t(lang, "settings.sync.this_device_has_no_registered_folder"))
        } else if !ready {
            Some(ui_kit::i18n::t(lang, "settings.sync.enter_the_sync_passphrase_above_use"))
        } else if paused {
            Some(ui_kit::i18n::t(lang, "settings.sync.webdav_is_paused_resume_it_under"))
        } else {
            None
        };
        let mut save_name = paper_action("sync-device-save", p, ActionTone::Paper, lan_editable)
            .child(ui_kit::i18n::t(lang, "settings.sync.save_device_name"));
        if lan_editable {
            save_name = save_name.on_click(cx.listener(move |view, _, _, cx| {
                if !view.sync.busy && app_state::read(cx).settings.sync.lan_enabled {
                    view.save_device_name(lang, cx);
                }
            }));
        }
        let registered = self.sync.target.as_ref().map(|target| {
            let url = target.clone();
            controls()
                .justify_between()
                .child(
                    note(
                        p,
                        format!("{} {target}", ui_kit::i18n::t(lang, "settings.sync.current_folder")),
                    )
                    .min_w(px(0.)),
                )
                .child(
                    paper_action("dav-open", p, ActionTone::Paper, cloud_editable)
                        .child(ui_kit::i18n::t(lang, "settings.sync.open_cloud_folder"))
                        .on_click(move |_, _, cx| {
                            if cloud_editable && app_state::read(cx).settings.sync.webdav_available
                            {
                                cx.open_url(&url);
                            }
                        }),
                )
        });
        let acknowledgment = self.sync.acknowledged;
        let confirm_passphrase = if !cloud || settings.webdav_enabled {
            None
        } else {
            let mut switch = switch_track("sync-key-risk", acknowledgment, p, !busy);
            if !busy {
                switch = switch.on_click(cx.listener(|view, _, _, cx| {
                    if !view.sync.busy && app_state::read(cx).settings.sync.webdav_available {
                        view.sync.acknowledged = !view.sync.acknowledged;
                        cx.notify();
                    }
                }));
            }
            Some(
                controls()
                    .child(note(
                        p,
                        ui_kit::i18n::t(lang, "settings.sync.i_understand_that_losing_the_passphrase"),
                    ))
                    .child(switch),
            )
        };
        let [devices, pairing, local_network] = self.lan_sections(settings, lang, p, window, cx);
        let lan_panel = div().child(local_network.border_t_0())
            .child(section(p, ui_kit::i18n::t(lang, "settings.sync.this_device"), None)
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.your_peer_receives_this_name_after")))
                .child(controls().child(div().flex_1().min_w(px(160.)).child(paper_input(name, p, !lan_editable, window, cx))).child(save_name))
                .children(self.sync.device_notice.map(|(ok, text)| note(p, text).text_color(if ok { p.ink_soft } else { p.accent }))))
            .child(devices).child(pairing);
        let shared_head = section_with_action(p, ui_kit::i18n::t(lang, "settings.sync.sync_passphrase"), Some("Argon2id"),
            Some(paper_action("sync-open-scope", p, ActionTone::Paper, true)
                .child(ui_kit::i18n::t(lang, "settings.sync.sync_scope"))
                .on_click(cx.listener(|view, _, window, cx| view.open_scope(window, cx)))
                .into_any_element()))
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.the_key_is_derived_locally_only")))
                .child(field(ui_kit::i18n::t(lang, "settings.sync.sync_passphrase"), if passphrase_editable {
                    paper_input(passphrase, p, false, window, cx).mask_toggle()
                } else {
                    paper_input(passphrase, p, true, window, cx)
                }, true))
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.inputs_are_saved_locally_with_encryption")).text_color(p.accent))
                .when_some(self.sync.draft_notice, |el, err| el.child(note(p, label(lang, err, ui_kit::i18n::t(Lang::En, "settings.sync.draft_read_or_save_failed"))).text_color(p.accent)));
        let dav_panel = section_with_action(p, ui_kit::i18n::t(lang, "settings.sync.webdav_cloud"), Some(ui_kit::i18n::t(lang, "settings.sync.https")), Some(cloud_switch.into_any_element())).border_t_0()
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.only_encrypted_chunks_are_sent_later")))
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.edits_are_saved_as_an_encrypted")))
                .child(field(ui_kit::i18n::t(lang, "settings.sync.folder_url"), paper_input(&fields[0], p, !cloud_editable, window, cx), false))
                .child(field(ui_kit::i18n::t(lang, "settings.sync.account"), paper_input(&fields[1], p, !cloud_editable, window, cx), false))
                .child(field(ui_kit::i18n::t(lang, "settings.sync.app_password"), paper_input(&fields[2], p, !cloud_editable, window, cx), false))
                .child(note(p, ui_kit::i18n::t(lang, "settings.sync.windows_dpapi_protects_credentials_testing_is")))
                .child(controls().justify_between()
                    .child(note(p, ui_kit::i18n::t(lang, "settings.sync.image_chunk_size_1_32_mib")))
                    .child(controls().children(chunks).when(!cloud_editable, |el| el.child(note(p, format!("{mib} MiB")))).child(test)))
                .children(transfer_hint.map(|hint| note(p, hint).text_color(p.accent)))
                .children(confirm_passphrase)
                .when(self.sync.membership_locked, |panel| panel.child(note(p,
                    ui_kit::i18n::t(lang, "settings.sync.field_level.membership_locked"))))
                .child(controls().justify_between().child(controls().child(register).child(upload).child(pull))
                    .child(controls().child(note(p, ui_kit::i18n::t(lang, "settings.sync.automatic_sync"))).child(toggle)))
                .when_some(interval, |el, interval| el.child(controls().justify_between()
                    .child(note(p, ui_kit::i18n::t(lang, "settings.sync.automatic_interval")))
                    .child(interval)))
                .children(registered)
                .child(note(p, status).text_color(if ok { p.ink_soft } else { p.accent }));
        let (selected_transport, status_title) = match tab {
            SyncTab::Lan => (Transport::Lan, ui_kit::i18n::t(lang, "settings.sync.lan_status")),
            SyncTab::Dav => (Transport::Dav, ui_kit::i18n::t(lang, "settings.sync.cloud_status")),
        };
        let channel_status = section(p, status_title, None)
                .children(self.sync.activity.iter().flat_map(|state| {
                    [(Transport::Lan, "lan-pause"), (Transport::Dav, "dav-pause")].into_iter().zip(state.active).filter_map(|((transport, id), active)| {
                        if transport != selected_transport {
                            return None;
                        }
                        let paused = state.is_paused(transport);
                        if !paused && active.is_none() {
                            return None;
                        }
                        let title = transport_label(lang, transport);
                        let status = match (active, paused) {
                            (Some(progress), false) => progress_label(lang, &progress),
                            (Some(progress), true) => format!("{title} · {} · {}", ui_kit::i18n::t(lang, "settings.sync.pausing_after_the_current_batch"), batch_counts(lang, &progress)),
                            (None, _) => format!("{title} · {}", ui_kit::i18n::t(lang, "settings.sync.paused_confirmed_progress_is_kept")),
                        };
                        Some(div().px_3().py_2().flex().flex_col().gap_2()
                            .rounded(theme::rs(8.)).bg(theme::with_alpha(p.accent, 20))
                            .child(controls().justify_between().child(note(p, status))
                            .child(paper_action(id, p, ActionTone::Paper, true)
                                .child(if paused { ui_kit::i18n::t(lang, "settings.sync.resume") } else { ui_kit::i18n::t(lang, "settings.sync.pause") })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    sync_activity::set_paused(transport, !paused);
                                    if transport == Transport::Lan { view.sync.lan_round = None; }
                                    view.sync.activity = Some(sync_activity::snapshot());
                                    cx.notify();
                                }))))
                            .children(active.map(|progress| sync_meter(p, lang, progress))))
                    }).collect::<Vec<_>>()
                }))
                .when(tab == SyncTab::Lan, |el| el.children(self.sync.lan_transferring.then(|| note(p, ui_kit::i18n::t(lang, "settings.sync.handling_lan_sync_request"))).or_else(|| self.sync.lan_round.map(|text| note(p, text)))))
                .children((tab == SyncTab::Dav && !self.sync.activity.iter().any(|a| a.has_activity(Transport::Dav))).then(|| match self.sync.last_round {
                    Some(RoundStatus::Complete) => note(p, ui_kit::i18n::t(lang, "settings.sync.last_webdav_round_completed")),
                    Some(RoundStatus::Incomplete) => note(p, ui_kit::i18n::t(lang, "settings.sync.last_webdav_round_is_not_confirmed")),
                    None => note(p, ui_kit::i18n::t(lang, "settings.sync.no_webdav_sync_rounds_recorded")),
                }))
                .children(self.sync.activity.iter().filter(|a| a.recent.iter().any(|entry| entry.progress.transport == selected_transport)).map(|activity| {
                    div().flex().flex_col().gap_1().pt_2()
                        .child(note(p, ui_kit::i18n::t(lang, "settings.sync.recent_sync_this_session")))
                        .children(activity.recent.iter().filter(|entry| entry.progress.transport == selected_transport).map(|entry| {
                            let time = clip_win::timefmt::day_and_time(entry.finished_at);
                            let (mark, result) = match entry.outcome {
                                Outcome::Complete => ("✓", ui_kit::i18n::t(lang, "settings.sync.round_complete")),
                                Outcome::Incomplete => ("!", ui_kit::i18n::t(lang, "settings.sync.round_incomplete")),
                                Outcome::Paused => ("Ⅱ", ui_kit::i18n::t(lang, "settings.sync.round_paused")),
                            };
                            let detail = entry.failure.map(|failure| {
                                let stage = label(lang, failure.stage.0, failure.stage.1);
                                let reason = label(lang, failure.reason.0, failure.reason.1);
                                match failure.http {
                                    Some(status) => format!("{stage} · {reason} (HTTP {status})"),
                                    None => format!("{stage} · {reason}"),
                                }
                            });
                            controls().gap_2().px_3().py_1().rounded(theme::rs(6.)).bg(p.card)
                                .child(note(p, time).flex_shrink_0())
                                .child(div().text_size(px(12.)).text_color(if entry.outcome == Outcome::Incomplete { p.accent } else { p.ink_soft }).child(mark))
                                .child(note(p, format!("{} · {result} · {}", transport_label(lang, entry.progress.transport), batch_counts(lang, &entry.progress))))
                                .when_some(detail, |el, detail| el.child(note(p, detail).text_color(p.accent)))
                        }))
                }));
        let conflicts = self.sync.conflicts.filter(|&count| count > 0).map(|count| {
            let text = format!("{count} {}", ui_kit::i18n::t(lang, "settings.sync.pending_conflicts_both_versions_retained"));
            controls().justify_between().child(note(p, text)).px_3().py_2()
                .rounded(theme::rs(8.)).bg(theme::with_alpha(p.accent, 26))
                .child(paper_action("sync-review", p, ActionTone::Paper, true)
                    .child(ui_kit::i18n::t(lang, "settings.sync.review_conflicts"))
                    .on_click(|_, _, cx| (crate::hooks::get().open_conflicts)(cx)))
        });
        let count = self.sync.paired_devices().map_or(0, <[_]>::len);
        let tabs = div().mt(px(14.)).flex().gap(px(6.)).border_b_1()
            .border_color(theme::with_alpha(p.ink_soft, 48))
            .children([
                ("sync-tab-lan", SyncTab::Lan, ui_kit::i18n::t(lang, "settings.sync.local_network"), format!("{count} {}", ui_kit::i18n::t(lang, "settings.sync.devices"))),
                ("sync-tab-dav", SyncTab::Dav, ui_kit::i18n::t(lang, "settings.sync.webdav_cloud"), if ready { ui_kit::i18n::t(lang, "settings.sync.connected") } else { ui_kit::i18n::t(lang, "settings.sync.not_registered") }.into()),
            ].map(|(id, choice, title, state)| {
                let selected = choice == tab;
                div().id(id).relative().flex().items_center().gap(px(7.))
                    .h(px(37.)).px(px(14.)).rounded_t(theme::rs(8.))
                    .border_b_2().border_color(if selected { p.accent } else { theme::with_alpha(p.rope, 0) })
                    .bg(if selected { p.card } else { theme::with_alpha(p.card, 85) })
                    .text_color(if selected { p.accent } else { p.ink })
                    .text_size(px(12.)).font_weight(if selected { FontWeight::BOLD } else { FontWeight::MEDIUM })
                    .cursor_pointer()
                    .hover(move |style| style.bg(p.card))
                    .active(|style| style.opacity(0.8))
                    .children(selected.then(|| div().absolute().top(px(-3.)).left(px(13.)).w(px(12.)).h(px(6.))
                        .rounded(theme::rs(2.)).bg(p.peg_bottom)))
                    .child(title).child(note(p, state))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.sync.tab = Some(choice);
                        view.sync.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }))
            }));
        content.gap_0()
            .child(shared_head.border_t_0())
            .children(conflicts)
            .child(tabs)
            .child(match tab { SyncTab::Lan => lan_panel, SyncTab::Dav => dav_panel })
            .when(tab == SyncTab::Dav && ready, |page| {
                let code_marks_waiting = clip_store::db::with(|db| db.connection().query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_device d JOIN meta m
                     ON m.key='code_marks_blocked:'||d.device_uid
                     WHERE d.kind='webdav' AND d.enabled=1 AND d.path IS NULL AND m.value='1')",
                    [], |row| row.get::<_, bool>(0),
                )).and_then(Result::ok).unwrap_or(false);
                page.child(self.field_level_panel(p, lang, cx))
                    .when(code_marks_waiting, |page| page.child(note(
                        p, ui_kit::i18n::t(lang, "settings.sync.code_marks_waiting"),
                    )))
            })
            .child(channel_status)
    }

    pub(in crate::settings) fn scope_overlay(
        &self, settings: &SyncSettings, lang: Lang, p: Palette, cx: &mut Context<Self>,
    ) -> Option<AnyElement> {

        let focus = self.sync.scope_focus.as_ref()?;
        if let Some(draft) = &self.sync.device_scope {
            return Some(self.device_scope_overlay(draft, focus, settings, lang, p, cx));
        }
        let row = |title, description, switch: AnyElement| {
            div().min_h(px(47.)).flex().items_center().gap_2().justify_between()
                .border_t_1().border_color(theme::with_alpha(p.ink_soft, 35))
                .child(div().min_w(px(0.)).text_size(px(12.)).child(title).child(note(p, description)))
                .child(div().flex_shrink_0().child(switch))
        };
        type ScopeField = fn(&mut SyncSettings) -> &mut bool;
        let rows: [(_, _, _, ScopeField); 6] = [
            ("sync-scope-attachments", ui_kit::i18n::t(lang, "settings.sync.image_cards"), ui_kit::i18n::t(lang, "settings.sync.new_local_images_stay_local_incoming"), |s| &mut s.publish_attachments),
            ("sync-scope-source", ui_kit::i18n::t(lang, "settings.sync.source_app_name"), ui_kit::i18n::t(lang, "settings.sync.applies_to_new_change_records_only"), |s| &mut s.publish_source),
            ("sync-scope-source-icons", ui_kit::i18n::t(lang, "settings.sync.source_app_icon"), ui_kit::i18n::t(lang, "settings.sync.requires_source_app_names"), |s| &mut s.publish_source_icons),
            ("sync-scope-notes-categories", ui_kit::i18n::t(lang, "settings.sync.notes_and_categories"), ui_kit::i18n::t(lang, "settings.sync.turn_off_to_keep_local_note"), |s| &mut s.publish_notes_categories),
            ("sync-scope-pins-favorites", ui_kit::i18n::t(lang, "settings.sync.pins_and_favorites"), ui_kit::i18n::t(lang, "settings.sync.turn_off_to_keep_local_pin"), |s| &mut s.publish_pins_favorites),
            ("sync-scope-settings", ui_kit::i18n::t(lang, "settings.sync.allowlisted_settings"), ui_kit::i18n::t(lang, "settings.sync.off_neither_send_nor_apply_settings"), |s| &mut s.sync_allowed_settings),
        ];
        let mut current = settings.clone();
        let body = div().id("sync-scope-rows").min_h(px(0.)).overflow_y_scroll()
            .child(row(ui_kit::i18n::t(lang, "settings.sync.text_links_and_colors"), ui_kit::i18n::t(lang, "settings.sync.always_included"), switch_track("sync-scope-text", true, p, false).into_any_element()))
            .children(rows.map(|(id, title, description, field)| {
                let needs_source = id == "sync-scope-source-icons";
                let available = !needs_source || current.publish_source;
                let enabled = available && !self.sync.busy;
                let control = switch_track(id, available && *field(&mut current), p, enabled)
                    .when(enabled, |el| el.on_click(cx.listener(move |view, _, _, cx| {
                        let mut next = app_state::read(cx).settings.sync.clone();
                        if !view.sync.busy && (!needs_source || next.publish_source) {
                            let value = field(&mut next);
                            *value = !*value;
                            view.save_sync_options(next, lang, cx);
                        }
                    })));
                row(title, description, control.into_any_element())
            }));
        let footer = controls().flex_shrink_0().justify_between()
            .child(note(p, ui_kit::i18n::t(lang, "settings.sync.changes_apply_immediately")))
            .child(paper_action("sync-scope-done", p, ActionTone::Primary, true)
                .child(ui_kit::i18n::t(lang, "settings.sync.done"))
                .on_click(cx.listener(|view, _, _, cx| view.close_scope(cx))));
        Some(self.scope_sheet(focus, note(p, ui_kit::i18n::t(lang, "settings.sync.applies_to_all_paired_devices_and")).into_any_element(),
            body.into_any_element(), footer.into_any_element(), lang, p, cx))
    }

    pub(super) fn close_scope(&mut self, cx: &mut Context<Self>) {
        self.sync.scope_focus = None;
        self.sync.device_scope = None;
        cx.notify();
    }

    pub(super) fn scope_sheet(
        &self, focus: &FocusHandle, details: AnyElement, body: AnyElement, footer: AnyElement,
        lang: Lang, p: Palette, cx: &mut Context<Self>,
    ) -> AnyElement {
        // 遮罩和纸面是兄弟，底栏保留自己的命中区。
        div().absolute().top_0().left_0().right_0().bottom(px(64.))
            .flex().items_center().justify_center()
            .child(div().id("sync-scope-dismiss").absolute().inset_0().occlude()
                .bg(rgba(0x28221E4D)).on_click(cx.listener(|view, _, _, cx| view.close_scope(cx))))
            .child(div().id("sync-scope-dialog").occlude().track_focus(focus)
                .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" { cx.stop_propagation(); view.close_scope(cx); }
                }))
                .w(px(440.)).max_w_full().max_h_full().px(px(18.)).py_3()
                .flex().flex_col().gap_2().rounded(theme::rs(12.)).shadow_lg()
                .bg(p.card).text_color(p.ink)
                .child(div().flex_shrink_0().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD)
                    .child(ui_kit::i18n::t(lang, "settings.sync.sync_scope_2")))
                .child(div().flex_shrink_0().min_w_0().whitespace_normal().child(details))
                .child(body)
                .child(div().flex_shrink_0().min_w_0().child(footer)))
            .into_any_element()
    }
}
