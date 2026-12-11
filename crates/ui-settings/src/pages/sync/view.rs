//! 同步页布局、WebDAV 表单、传输状态和范围浮层。

use ::sync::{
    sync_activity::{self, Outcome, Phase, Progress, Transport},
    sync_lan_service as lan,
    sync_worker::{self, RoundStatus, Transfer},
};
use clip_store::settings::{SyncChunkSize, SyncSettings};
use gpui_kit::{component::input::{Input, InputEvent, InputState}, prelude::FluentBuilder, *};
use ui_kit::{app_state, i18n::Lang, overlay::SyncTab, theme::{self, Palette}, widgets::{ActionTone, paper_action, rope_slider_labeled, switch_track}};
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

pub(super) fn paper_input(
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
        Transport::Lan => label(lang, "局域网", "LAN"),
        Transport::Dav => "WebDAV",
    }
}

fn batch_counts(lang: Lang, progress: &Progress) -> String {
    match lang {
        Lang::Zh => format!(
            "已确认上传 {} 批、接收 {} 批",
            progress.sent, progress.received
        ),
        Lang::En => format!(
            "{} pushed, {} received (confirmed batches)",
            progress.sent, progress.received
        ),
    }
}

fn progress_label(lang: Lang, progress: &Progress) -> String {
    let phase = match progress.phase {
        Phase::Connect => label(lang, "连接校验中", "Verifying connection"),
        Phase::Push => label(lang, "正在推送", "Pushing"),
        Phase::Pull => label(lang, "正在拉取", "Pulling"),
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
                match lang {
                    Lang::Zh => format!("当前对象 · 已校验 {done}/{total} 块"),
                    Lang::En => format!("Current object · {done}/{total} chunks verified"),
                },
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
                        Phase::Connect => label(lang, "校验连接", "Connect"),
                        Phase::Push => label(lang, "推送", "Push"),
                        Phase::Pull => label(lang, "拉取", "Pull"),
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
        let tr = |zh, en| label(lang, zh, en);
        if self.sync.fields.is_none() {
            let draft = sync_worker::form_draft(&settings.device_name);
            self.sync.draft_notice = draft.as_ref().err().copied();
            let fields = std::array::from_fn(|index| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(matches!(index, 2 | 3))
                        .placeholder(match index {
                            4 => tr("输入设备名", "Enter a device name"),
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
                let (ready, conflicts, peers) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            sync_worker::configured_target(),
                            pending_conflicts(),
                            lan::peers(),
                        )
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.sync.visit == visit {
                        view.sync.checked = true;
                        view.sync.lan_peers = peers;
                        view.sync.set_target(ready);
                        view.sync.conflicts = conflicts;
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
                tr("测试连接", "Test connection"),
                Action::Test,
                true,
                ActionTone::Paper,
            ),
            (
                "dav-register",
                tr("登记 WebDAV 目录", "Register WebDAV folder"),
                Action::Register,
                !settings.webdav_enabled && self.sync.acknowledged,
                ActionTone::Primary,
            ),
            (
                "dav-upload",
                tr("立即上传一批", "Upload one batch"),
                Action::Transfer(Transfer::Push),
                ready,
                ActionTone::Primary,
            ),
            (
                "dav-pull",
                tr("拉取云端", "Pull from cloud"),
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
            (true, tr("处理中…", "Working…").into())
        } else {
            self.sync.status.clone().unwrap_or((
                true,
                if ready {
                    tr("已登记 WebDAV 目录", "WebDAV folder registered")
                } else {
                    tr("尚未登记 WebDAV 目录", "No WebDAV folder registered")
                }
                .into(),
            ))
        };
        let transfer_hint = if !cloud || busy {
            None
        } else if !ready && settings.webdav_enabled {
            Some(tr(
                "本机尚未登记此目录。先关闭自动同步，再登记 WebDAV 目录。",
                "This device has no registered folder. Turn off automatic sync, then register the WebDAV folder.",
            ))
        } else if !ready {
            Some(tr(
                "本机尚未登记。请在上方填写同步口令（已有云端库用原口令），确认下方提示后点「登记 WebDAV 目录」。登记成功即可手动上传或拉取。",
                "Enter the sync passphrase above (use the original for an existing cloud library), confirm below, then select Register WebDAV folder to enable manual upload and pull.",
            ))
        } else if paused {
            Some(tr(
                "WebDAV 已暂停。请在「同步状态」恢复后再上传或拉取。",
                "WebDAV is paused. Resume it under Sync status before uploading or pulling.",
            ))
        } else {
            None
        };
        let mut save_name = paper_action("sync-device-save", p, ActionTone::Paper, lan_editable)
            .child(tr("保存设备名", "Save device name"));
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
                        format!("{} {target}", tr("当前目录：", "Current folder:")),
                    )
                    .min_w(px(0.)),
                )
                .child(
                    paper_action("dav-open", p, ActionTone::Paper, cloud_editable)
                        .child(tr("打开云端", "Open cloud folder"))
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
                        tr(
                            "我知道口令丢失后无法解密",
                            "I understand that losing the passphrase prevents decryption",
                        ),
                    ))
                    .child(switch),
            )
        };
        let [devices, pairing, local_network] = self.lan_sections(settings, lang, p, window, cx);
        let lan_panel = div().child(local_network.border_t_0())
            .child(section(p, tr("本机设备名", "This device"), None)
                .child(note(p, tr("设备名在配对确认后交给对端；云端只使用设备 ID。", "Your peer receives this name after pairing. The cloud uses only a device ID.")))
                .child(controls().child(div().flex_1().min_w(px(160.)).child(paper_input(name, p, !lan_editable, window, cx))).child(save_name))
                .children(self.sync.device_notice.map(|(ok, text)| note(p, text).text_color(if ok { p.ink_soft } else { p.accent }))))
            .child(devices).child(pairing);
        let shared_head = section_with_action(p, tr("同步口令", "Sync passphrase"), Some("Argon2id"),
            Some(paper_action("sync-open-scope", p, ActionTone::Paper, true)
                .child(tr("同步范围…", "Sync scope…"))
                .on_click(cx.listener(|view, _, window, cx| view.open_scope(window, cx)))
                .into_any_element()))
                .child(note(p, tr("口令只在本机派生加密密钥，云端只保存密文。", "The key is derived locally. Only encrypted data is stored in the cloud.")))
                .child(field(tr("同步口令", "Sync passphrase"), if passphrase_editable {
                    paper_input(passphrase, p, false, window, cx).mask_toggle()
                } else {
                    paper_input(passphrase, p, true, window, cx)
                }, true))
                .child(note(p, tr("输入会加密保存在本机。口令丢失无法找回，暂不支持更换已有云端库的口令。", "Inputs are saved locally with encryption. Passphrase recovery and rotation are not available.")).text_color(p.accent))
                .when_some(self.sync.draft_notice, |el, err| el.child(note(p, tr(err, "Could not read or save the local sync draft")).text_color(p.accent)));
        let dav_panel = section_with_action(p, tr("WebDAV 云端", "WebDAV cloud"), Some(tr("坚果云等", "HTTPS")), Some(cloud_switch.into_any_element())).border_t_0()
                .child(note(p, tr("只传密文块；先同步存量，之后按变更追加，断网后可续传。", "Only encrypted chunks are sent. Later rounds send new changes and can resume after interruptions.")))
                .child(note(p, tr("输入自动保存为本机加密草稿，不会更改已登记的配置。", "Edits are saved as an encrypted local draft and do not change the registered configuration.")))
                .child(field(tr("文件夹地址", "Folder URL"), paper_input(&fields[0], p, !cloud_editable, window, cx), false))
                .child(field(tr("账号", "Account"), paper_input(&fields[1], p, !cloud_editable, window, cx), false))
                .child(field(tr("应用密码", "App password"), paper_input(&fields[2], p, !cloud_editable, window, cx), false))
                .child(note(p, tr("凭据由 Windows DPAPI 保护。测试只读；登记可能创建云端密钥文件，但不上传卡片。更换目录前请关闭自动同步。", "Windows DPAPI protects credentials. Testing is read-only. Registration may create a cloud key file but does not upload cards. Turn off automatic sync before changing folders.")))
                .child(controls().justify_between()
                    .child(note(p, tr("图片分块大小（1–32 MiB）", "Image chunk size (1–32 MiB)")))
                    .child(controls().children(chunks).when(!cloud_editable, |el| el.child(note(p, format!("{mib} MiB")))).child(test)))
                .children(transfer_hint.map(|hint| note(p, hint).text_color(p.accent)))
                .children(confirm_passphrase)
                .child(controls().justify_between().child(controls().child(register).child(upload).child(pull))
                    .child(controls().child(note(p, tr("自动同步", "Automatic sync"))).child(toggle)))
                .children(registered)
                .child(note(p, status).text_color(if ok { p.ink_soft } else { p.accent }));
        let (selected_transport, status_title) = match tab {
            SyncTab::Lan => (Transport::Lan, tr("局域网状态", "LAN status")),
            SyncTab::Dav => (Transport::Dav, tr("云端状态", "Cloud status")),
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
                            (Some(progress), true) => format!("{title} · {} · {}", tr("将在本批结束后暂停", "Pausing after the current batch"), batch_counts(lang, &progress)),
                            (None, _) => format!("{title} · {}", tr("已暂停，已确认进度保留", "Paused; confirmed progress is kept")),
                        };
                        Some(div().px_3().py_2().flex().flex_col().gap_2()
                            .rounded(theme::rs(8.)).bg(theme::with_alpha(p.accent, 20))
                            .child(controls().justify_between().child(note(p, status))
                            .child(paper_action(id, p, ActionTone::Paper, true)
                                .child(if paused { tr("恢复", "Resume") } else { tr("暂停", "Pause") })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    sync_activity::set_paused(transport, !paused);
                                    if transport == Transport::Lan { view.sync.lan_round = None; }
                                    view.sync.activity = Some(sync_activity::snapshot());
                                    cx.notify();
                                }))))
                            .children(active.map(|progress| sync_meter(p, lang, progress))))
                    }).collect::<Vec<_>>()
                }))
                .when(tab == SyncTab::Lan, |el| el.children(self.sync.lan_transferring.then(|| note(p, tr("正在处理局域网同步请求…", "Handling LAN sync request…"))).or_else(|| self.sync.lan_round.map(|text| note(p, text)))))
                .children((tab == SyncTab::Dav && !self.sync.activity.iter().any(|a| a.has_activity(Transport::Dav))).then(|| match self.sync.last_round {
                    Some(RoundStatus::Complete) => note(p, tr("✓ 最近一轮 WebDAV 同步已完成", "✓ Last WebDAV round completed")),
                    Some(RoundStatus::Incomplete) => note(p, tr("最近一轮 WebDAV 尚未确认完成，已确认进度保留", "Last WebDAV round is not confirmed complete; confirmed progress is kept")),
                    None => note(p, tr("暂无 WebDAV 同步记录", "No WebDAV sync rounds recorded")),
                }))
                .children(self.sync.activity.iter().filter(|a| a.recent.iter().any(|entry| entry.progress.transport == selected_transport)).map(|activity| {
                    div().flex().flex_col().gap_1().pt_2()
                        .child(note(p, tr("本次运行 · 最近同步", "Recent sync · This session")))
                        .children(activity.recent.iter().filter(|entry| entry.progress.transport == selected_transport).map(|entry| {
                            let time = clip_win::timefmt::day_and_time(entry.finished_at);
                            let (mark, result) = match entry.outcome {
                                Outcome::Complete => ("✓", tr("本轮完成", "Round complete")),
                                Outcome::Incomplete => ("!", tr("本轮未完成", "Round incomplete")),
                                Outcome::Paused => ("Ⅱ", tr("本轮已暂停", "Round paused")),
                            };
                            let detail = entry.failure.map(|failure| {
                                let stage = tr(failure.stage.0, failure.stage.1);
                                let reason = tr(failure.reason.0, failure.reason.1);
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
            let text = format!("{count} {}", tr("条冲突待裁决 · 两个版本已保留", "pending conflicts · Both versions retained"));
            controls().justify_between().child(note(p, text)).px_3().py_2()
                .rounded(theme::rs(8.)).bg(theme::with_alpha(p.accent, 26))
                .when(self.sync.review.is_none() && !self.sync.review_loading, |el| {
                    el.child(paper_action("sync-review", p, ActionTone::Paper, true)
                        .child(tr("去裁决", "Review conflicts"))
                        .on_click(cx.listener(|view, _, _, cx| view.load_conflict(0, cx))))
                })
        });
        let count = self.sync.paired_devices().map_or(0, <[_]>::len);
        let tabs = div().flex().gap_1().border_b_1()
            .border_color(theme::with_alpha(p.ink_soft, 48))
            .children([
                ("sync-tab-lan", SyncTab::Lan, tr("局域网同步", "Local network"), format!("{count} {}", tr("台", "devices"))),
                ("sync-tab-dav", SyncTab::Dav, tr("WebDAV 云端", "WebDAV cloud"), if ready { tr("已连接", "Connected") } else { tr("未登记", "Not registered") }.into()),
            ].map(|(id, choice, title, state)| {
                let selected = choice == tab;
                paper_action(id, p, if selected { ActionTone::Primary } else { ActionTone::Paper }, true)
                    .h(px(34.)).px(px(14.))
                    .when(selected, |el| el.border_t_2().border_color(p.accent))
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
            .children(self.conflict_review(lang, p, cx))
            .child(tabs)
            .child(match tab { SyncTab::Lan => lan_panel, SyncTab::Dav => dav_panel })
            .child(channel_status)
    }

    pub(in crate::settings) fn scope_overlay(
        &self, settings: &SyncSettings, lang: Lang, p: Palette, cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let focus = self.sync.scope_focus.as_ref()?;
        let tr = |zh, en| label(lang, zh, en);
        let close = |view: &mut Self, cx: &mut Context<Self>| {
            view.sync.scope_focus = None;
            cx.notify();
        };
        let row = |title, description, switch: AnyElement| {
            div().min_h(px(47.)).flex().items_center().gap_2().justify_between()
                .border_t_1().border_color(theme::with_alpha(p.ink_soft, 35))
                .child(div().min_w(px(0.)).text_size(px(12.)).child(title).child(note(p, description)))
                .child(div().flex_shrink_0().child(switch))
        };
        type ScopeField = fn(&mut SyncSettings) -> &mut bool;
        let rows: [(_, _, _, ScopeField); 6] = [
            ("sync-scope-attachments", tr("图片卡", "Image cards"), tr("关掉后新图留本机，仍可接收对端图片", "New local images stay local; incoming images still sync"), |s| &mut s.publish_attachments),
            ("sync-scope-source", tr("来源应用名称", "Source app name"), tr("只影响新记录的版本", "Applies to new change records only"), |s| &mut s.publish_source),
            ("sync-scope-source-icons", tr("来源应用图标", "Source app icon"), tr("需先打开来源名称", "Requires source app names"), |s| &mut s.publish_source_icons),
            ("sync-scope-notes-categories", tr("备注与分类", "Notes and categories"), tr("关掉后本机的备注、分类改动不发送", "Turn off to keep local note and category changes here"), |s| &mut s.publish_notes_categories),
            ("sync-scope-pins-favorites", tr("置顶与收藏", "Pins and favorites"), tr("关掉后本机的置顶、收藏改动不发送", "Turn off to keep local pin and favorite changes here"), |s| &mut s.publish_pins_favorites),
            ("sync-scope-settings", tr("白名单设置", "Allowlisted settings"), tr("关掉后不发送也不应用收到的设置", "Off: neither send nor apply settings"), |s| &mut s.sync_allowed_settings),
        ];
        let mut current = settings.clone();
        let body = div().id("sync-scope-rows").min_h(px(0.)).overflow_y_scroll()
            .child(row(tr("正文（文字 / 链接 / 颜色）", "Text, links and colors"), tr("始终同步，不可关闭", "Always included"), switch_track("sync-scope-text", true, p, false).into_any_element()))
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
        // 遮罩和纸面是兄弟，点击纸面不冒泡成点击遮罩；底栏保留自己的命中区。
        Some(div().absolute().top_0().left_0().right_0().bottom(px(64.))
            .flex().items_center().justify_center()
            .child(div().id("sync-scope-dismiss").absolute().inset_0().occlude()
                .bg(rgba(0x28221E4D)).on_click(cx.listener(move |view, _, _, cx| close(view, cx))))
            .child(div().id("sync-scope-dialog").occlude().track_focus(focus)
                .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" { cx.stop_propagation(); close(view, cx); }
                }))
                .w(px(440.)).max_w_full().max_h_full().px(px(18.)).py_3()
                .flex().flex_col().gap_2().rounded(theme::rs(12.)).shadow_lg()
                .bg(p.card).text_color(p.ink)
                .child(div().flex_shrink_0().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(tr("同步范围", "Sync scope")))
                .child(note(p, tr("对所有已配对设备与 WebDAV 一起生效。已记录的版本不会撤回。", "Applies to all paired devices and WebDAV. Recorded versions are not recalled.")))
                .child(body)
                .child(controls().flex_shrink_0().justify_between()
                    .child(note(p, tr("即时生效，无需保存", "Changes apply immediately")))
                    .child(paper_action("sync-scope-done", p, ActionTone::Primary, true)
                        .child(tr("完成", "Done"))
                        .on_click(cx.listener(move |view, _, _, cx| close(view, cx))))))
            .into_any_element())
    }
}
