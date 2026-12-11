//! 同步状态更新、配对、口令和冲突操作。

use ::sync::{
    db::sync::{SyncDbExt as _, incoming::{ConflictChoice, ConflictDbExt as _}},
    sync_activity,
    sync_lan_service::{self as lan, PairFailure, PairState},
    sync_worker::{self, ProbeResult, Transfer},
};
use clip_store::settings::{SyncChunkSize, SyncSettings};
use gpui_kit::*;
use ui_kit::{app_state, i18n::Lang};
use zeroize::Zeroizing;

use super::label;
use crate::settings::SettingsView;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Test,
    Register,
    Transfer(Transfer),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PeerAction { Disconnect, Connect, Remove }

pub(super) fn pending_conflicts() -> Option<u64> {
    clip_store::db::with(|db| db.pending_sync_conflicts())?.ok()
}

fn parse_lan_port(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|port| *port != 0)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn lan_port_input_accepts_only_nonzero_tcp_ports() {
    for (input, port) in [("1", 1), (" 47821 ", 47821), ("65535", 65535)] {
        assert_eq!(parse_lan_port(input), Some(port));
    }
    for input in ["", "0", "65536", "-1", "+1", "47 821", "端口"] {
        assert_eq!(parse_lan_port(input), None);
    }
}

impl SettingsView {
    pub(super) fn open_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.sync.scope_focus = Some(focus);
        cx.notify();
    }

    pub(super) fn watch_sync_activity(&mut self, cx: &mut Context<Self>) {
        let initial = sync_activity::snapshot();
        let mut received_revision = initial.received_revision;
        self.sync.activity = Some(initial);
        let visit = self.sync.visit;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let snapshot = sync_activity::snapshot();
                let revision = snapshot.received_revision;
                let Ok(still_here) = this.update(cx, |view, cx| {
                    if view.sync.visit != visit {
                        return false;
                    }
                    if view.sync.activity.as_ref() != Some(&snapshot) {
                        view.sync.activity = Some(snapshot);
                        cx.notify();
                    }
                    true
                }) else {
                    break;
                };
                if !still_here {
                    break;
                }
                if revision != received_revision {
                    let count = cx
                        .background_executor()
                        .spawn(async { pending_conflicts() })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.sync.visit == visit && view.sync.conflicts != count {
                            view.sync.conflicts = count;
                            cx.notify();
                        }
                    });
                    received_revision = revision;
                }
            }
        })
        .detach();
    }

    pub(super) fn peer_action(&mut self, uid: &str, action: PeerAction, lang: Lang, cx: &mut Context<Self>) {
        use std::time::{Duration, Instant};
        if !app_state::read(cx).settings.sync.lan_enabled { return; }
        let uid = uid.to_owned();
        let visit = self.sync.visit;
        let is_confirmed = self.sync.lan_confirmation.as_ref().is_some_and(|(id, pending, until)| {
            id == &uid && *pending == action && Instant::now() < *until
        });
        if action != PeerAction::Connect && !is_confirmed {
            let delay = Duration::from_secs(if action == PeerAction::Remove { 10 } else { 6 });
            let confirmation = (uid, action, Instant::now() + delay);
            self.sync.lan_confirmation = Some(confirmation.clone());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |view, cx| {
                    if view.sync.visit == visit && view.sync.lan_confirmation.as_ref() == Some(&confirmation) {
                        view.sync.lan_confirmation = None;
                        cx.notify();
                    }
                });
            }).detach();
            cx.notify();
            return;
        }
        self.sync.lan_confirmation = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ok = cx.background_executor().spawn(async move {
                match action {
                    PeerAction::Connect => lan::reconnect(&uid),
                    PeerAction::Disconnect => lan::disconnect(&uid),
                    PeerAction::Remove => lan::remove(&uid),
                }
            }).await;
            let _ = this.update(cx, |view, cx| {
                if view.sync.visit == visit {
                    view.sync.activity = Some(sync_activity::snapshot());
                    view.sync.lan_notice = (!ok).then_some(ui_kit::i18n::t(lang, "settings.sync.device_state_changed_try_again"));
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(super) fn save_lan_port(&mut self, lang: Lang, cx: &mut Context<Self>) {
        let mut next = app_state::read(cx).settings.sync.clone();
        if !next.lan_enabled || self.sync.lan_job.is_some() || self.sync.lan_transferring {
            return;
        }
        let Some(input) = &self.sync.port else {
            return;
        };
        let Some(port) = parse_lan_port(&input.read(cx).text().to_string()) else {
            self.sync.port_notice = Some((
                false,
                ui_kit::i18n::t(lang, "settings.sync.enter_a_port_from_1_to"),
            ));
            cx.notify();
            return;
        };
        next.lan_port = port;
        let ok = self.save_sync_options(next, lang, cx);
        self.sync.port_notice = Some((
            ok,
            if ok {
                ui_kit::i18n::t(lang, "settings.sync.port_saved_pair_again_if_a")
            } else {
                ui_kit::i18n::t(lang, "settings.sync.could_not_save_port")
            },
        ));
    }

    pub(super) fn run_lan(&mut self, uid: &str, pull: bool, lang: Lang, cx: &mut Context<Self>) {
        if self.sync.lan_transferring || !app_state::read(cx).settings.sync.lan_enabled {
            return;
        }
        self.sync.lan_transferring = true;
        let uid = uid.to_owned();
        let visit = self.sync.visit;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, conflicts) = cx
                .background_executor()
                .spawn(async move { (lan::transfer(&uid, pull), pending_conflicts()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.sync.lan_transferring = false;
                if view.sync.visit == visit {
                    view.sync.conflicts = conflicts;
                    view.sync.lan_round = Some(if result.is_ok() {
                        ui_kit::i18n::t(lang, "settings.sync.lan_round_acknowledged")
                    } else if result
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
                    {
                        ui_kit::i18n::t(lang, "settings.sync.lan_sync_paused")
                    } else {
                        ui_kit::i18n::t(lang, "settings.sync.lan_sync_incomplete_confirmed_progress_is")
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn submit_lan_code(&mut self, cx: &mut Context<Self>) {
        if let (Some(job), Some(input)) = (&self.sync.lan_job, &self.sync.lan_code) {
            job.submit_code(Zeroizing::new(input.read(cx).value().to_string()));
            cx.notify();
        }
    }

    pub(in crate::settings) fn start_lan_pairing(&mut self, lang: Lang, cx: &mut Context<Self>) {
        let settings = app_state::read(cx).settings.sync.clone();
        if !settings.lan_enabled || self.sync.lan_job.is_some() {
            return;
        }
        let Some(fields) = &self.sync.fields else {
            return;
        };
        let password = Zeroizing::new(fields[3].read(cx).value().to_string());
        self.sync.lan_code = None;
        self.sync.lan_notice = None;
        let Ok(job) = lan::start(
            settings.device_name,
            settings.lan_port,
            settings.lan_discovery,
            password,
        ) else {
            self.sync.lan_notice = Some(ui_kit::i18n::t(lang, "settings.sync.could_not_open_pairing_window"));
            cx.notify();
            return;
        };
        let deadline = job.deadline;
        self.sync.lan_job = Some(job);
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            let live = this.update(cx, |view, cx| {
                let Some(job) = view.sync.lan_job.as_ref().filter(|j| j.deadline == deadline) else { return false };
                match job.state() {
                    PairState::Done => {
                        view.sync.lan_notice = Some(ui_kit::i18n::t(lang, "settings.sync.device_paired"));
                        view.sync.lan_job = None;
                        view.sync.checked = false;
                    }
                    PairState::Failed(reason) => {
                        view.sync.lan_notice = Some(match reason {
                            PairFailure::Listen => ui_kit::i18n::t(lang, "settings.sync.could_not_listen_on_the_pairing"),
                            PairFailure::Network => ui_kit::i18n::t(lang, "settings.sync.pairing_connection_did_not_complete"),
                            PairFailure::Passphrase => ui_kit::i18n::t(lang, "settings.sync.enter_the_same_passphrase_of_at"),
                            PairFailure::Store => ui_kit::i18n::t(lang, "settings.sync.could_not_save_paired_device"),
                            PairFailure::Timeout => ui_kit::i18n::t(lang, "settings.sync.pairing_window_expired"),
                            PairFailure::Cancelled => ui_kit::i18n::t(lang, "settings.sync.pairing_cancelled"),
                            PairFailure::Code => ui_kit::i18n::t(lang, "settings.sync.incorrect_pairing_code_retry_and_use"),
                            PairFailure::Cooldown => ui_kit::i18n::t(lang, "settings.sync.pairing_is_temporarily_limited_try_again"),
                        });
                        cx.notify();
                        return false;
                    }
                    _ => {}
                }
                cx.notify();
                view.sync.lan_job.is_some()
            }).unwrap_or(false);
            if !live { break; }
        }).detach();
    }

    pub(super) fn resolve_conflict(&mut self, id: i64, choice: ConflictChoice, cx: &mut Context<Self>) {
        if self.sync.review_loading {
            return;
        }
        self.sync.review_loading = true;
        self.sync.review_choice = None;
        let visit = self.sync.visit;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (ok, count, next) = cx
                .background_executor()
                .spawn(async move {
                    let result = clip_store::db::with(|db| {
                        let ok = db.resolve_sync_conflict(id, choice).is_ok();
                        (
                            ok,
                            db.pending_sync_conflicts().ok(),
                            db.next_sync_conflict(if ok { 0 } else { id - 1 })
                                .map_err(|_| ()),
                        )
                    })
                    .unwrap_or((false, None, Err(())));
                    if result.0 {
                        clip_store::history::reload_from_disk();
                    }
                    result
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.sync.visit == visit {
                    view.sync.review_loading = false;
                    view.sync.review_notice = Some(ok);
                    view.sync.conflicts = count;
                    view.sync.review = Some(next);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn load_conflict(&mut self, after: i64, cx: &mut Context<Self>) {
        if self.sync.review_loading {
            return;
        }
        self.sync.review_loading = true;
        self.sync.review_choice = None;
        self.sync.review_notice = None;
        let visit = self.sync.visit;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    clip_store::db::with(|db| db.next_sync_conflict(after))
                        .ok_or(())?
                        .map_err(|_| ())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.sync.visit == visit {
                    view.sync.review_loading = false;
                    view.sync.review = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn save_device_name(&mut self, lang: Lang, cx: &mut Context<Self>) {
        let Some(fields) = &self.sync.fields else {
            return;
        };
        let input = &fields[4];
        let raw = input.read(cx).text().to_string();
        let name = raw.trim();
        if name.chars().count() > 40 || name.chars().any(char::is_control) {
            self.sync.device_notice = Some((
                false,
                ui_kit::i18n::t(lang, "settings.sync.use_up_to_40_characters_without"),
            ));
            cx.notify();
            return;
        }
        let mut options = app_state::read(cx).settings.sync.clone();
        options.device_name = name.to_owned();
        let saved = self.save_sync_options(options, lang, cx);
        self.sync.device_notice = Some((
            saved,
            if saved {
                ui_kit::i18n::t(lang, "settings.sync.device_name_saved")
            } else {
                ui_kit::i18n::t(lang, "settings.sync.could_not_save_device_name")
            },
        ));
    }

    pub(super) fn save_sync_options(
        &mut self,
        options: SyncSettings,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut saved = clip_store::settings::load_settings().0;
        saved.sync = options.clone();
        match clip_store::settings::save_settings(&saved) {
            Ok(()) => {
                app_state::update(cx, |settings| settings.sync = options);
                self.sync.status = None;
                cx.notify();
                true
            }
            Err(_) => {
                self.sync.status = Some((
                    false,
                    ui_kit::i18n::t(lang, "settings.sync.could_not_save_sync_options").into(),
                ));
                cx.notify();
                false
            }
        }
    }

    pub(super) fn run_webdav(&mut self, action: Action, lang: Lang, cx: &mut Context<Self>) {
        if self.sync.busy {
            return;
        }
        let settings = &app_state::read(cx).settings.sync;
        if !settings.webdav_available {
            return;
        }
        let size = SyncChunkSize::custom(settings.chunk_kib);
        let mut credentials = None;
        match action {
            Action::Transfer(_) if self.sync.target.is_none() => return,
            Action::Transfer(_) => {}
            Action::Register if settings.webdav_enabled || !self.sync.acknowledged => return,
            _ => {
                let Some(fields) = &self.sync.fields else {
                    return;
                };
                // 测试或登记失败时保留输入，以便原地修改重试。
                credentials = Some(std::array::from_fn(|i| {
                    Zeroizing::new(fields[i].read(cx).text().to_string())
                }));
            }
        }
        self.sync.busy = true;
        let visit = self.sync.visit;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, registered, conflicts) = cx
                .background_executor()
                .spawn(async move {
                    let result = match (action, credentials) {
                        (Action::Test, Some([url, user, password, passphrase])) => {
                            sync_worker::test_connection(
                                url.trim(),
                                user.trim(),
                                &password,
                                &passphrase,
                            )
                            .map(|probe| (Some(probe), false))
                        }
                        (Action::Register, Some([url, user, password, passphrase])) => {
                            sync_worker::configure(url.trim(), user.trim(), &password, &passphrase)
                                .map(|_| (None, false))
                        }
                        (Action::Transfer(direction), _) => {
                            sync_worker::transfer(direction, size).map(|uploaded| (None, uploaded))
                        }
                        _ => Err(ui_kit::i18n::t(Lang::Zh, "settings.sync.invalid_action")),
                    };
                    let registered = if matches!(action, Action::Register | Action::Transfer(_)) {
                        sync_worker::configured_target()
                    } else {
                        None
                    };
                    (result, registered, pending_conflicts())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.sync.busy = false;
                if view.sync.visit != visit {
                    cx.notify();
                    return;
                }
                view.sync.conflicts = conflicts;
                if matches!(action, Action::Register | Action::Transfer(_)) {
                    view.sync.set_target(registered);
                }
                let text = match result {
                    Ok((Some(ProbeResult::FolderReachable), _)) => ui_kit::i18n::t(lang, "settings.sync.folder_reachable_sync_passphrase_not_verified"),
                    Ok((Some(ProbeResult::KeyVerified), _)) => ui_kit::i18n::t(lang, "settings.sync.connected_cloud_passphrase_verified"),
                    Ok((Some(ProbeResult::NoKeyFile), _)) => ui_kit::i18n::t(lang, "settings.sync.folder_reachable_no_sync_key_file"),
                    Ok((None, uploaded)) => match action {
                        Action::Register => {
                            view.sync.checked = true;
                            view.sync.acknowledged = false;
                            ui_kit::i18n::t(lang, "settings.sync.folder_registered_credentials_protected")
                        }
                        Action::Transfer(Transfer::Push) if uploaded => {
                            ui_kit::i18n::t(lang, "settings.sync.one_batch_uploaded_and_verified")
                        }
                        Action::Transfer(Transfer::Push) => {
                            ui_kit::i18n::t(lang, "settings.sync.no_changes_to_upload")
                        }
                        _ => ui_kit::i18n::t(lang, "settings.sync.sync_round_complete"),
                    },
                    Err(sync_worker::ATTACHMENT_REJECTED) => ui_kit::i18n::t(lang, "settings.sync.webdav_rejected_an_attachment_chunk_http"),
                    Err(sync_worker::ATTACHMENT_FAILED) => ui_kit::i18n::t(lang, "settings.sync.attachment_upload_failed_confirmed_progress_kept"),
                    Err(sync_worker::PUBLISH_FAILED) => ui_kit::i18n::t(lang, "settings.sync.webdav_upload_not_confirmed_confirmed_progress"),
                    Err(err) => label(lang, err, ui_kit::i18n::t(Lang::En, "settings.sync.webdav_action_failed")),
                };
                view.sync.status = Some((result.is_ok(), text.into()));
                cx.notify();
            });
        })
        .detach();
    }
}
