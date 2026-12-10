//! 数据同步：按设计稿分节，未接通的能力不显示为可用。

use crate::storage::db::sync::incoming::ConflictDbExt as _;
use crate::storage::db::sync::SyncDbExt as _;
use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::FluentBuilder,
    *,
};
use zeroize::Zeroizing;

use super::super::{
    SettingsView,
    widgets::{ActionTone, paper_action, rope_slider_labeled, switch_track},
};
use crate::shell::app_state;
use crate::shell::i18n::Lang;
use crate::shell::theme;
use crate::shell::theme::Palette;
use crate::storage;
use clip_store::settings::SyncChunkSize;
use clip_store::settings::SyncSettings;
use crate::storage::db::sync::incoming::ConflictChoice;
use crate::storage::sync_activity;
use crate::storage::sync_activity::Outcome;
use crate::storage::sync_activity::Phase;
use crate::storage::sync_activity::Progress;
use crate::storage::sync_activity::Transport;
use crate::storage::sync_lan_service::self as lan;
use crate::storage::sync_lan_service::PairFailure;
use crate::storage::sync_lan_service::PairJob;
use crate::storage::sync_lan_service::PairState;
use crate::storage::sync_worker;
use crate::storage::sync_worker::ProbeResult;
use crate::storage::sync_worker::RoundStatus;
use crate::storage::sync_worker::Transfer;

#[derive(Default)]
pub(crate) struct SyncPage {
    fields: Option<[Entity<InputState>; sync_worker::DRAFT_FIELDS]>,
    port: Option<Entity<InputState>>,
    port_notice: Option<(bool, &'static str)>,
    draft_notice: Option<&'static str>,
    device_notice: Option<(bool, &'static str)>,
    lan_job: Option<PairJob>,
    lan_code: Option<Entity<InputState>>,
    lan_transferring: bool,
    lan_round: Option<&'static str>,
    lan_peers: Option<Vec<lan::Peer>>,
    lan_notice: Option<&'static str>,
    lan_confirmation: Option<(String, PeerAction, std::time::Instant)>,
    checked: bool,
    tab: Option<SyncTab>,
    pub(in crate::shell::settings) scroll: ScrollHandle,
    scope_focus: Option<FocusHandle>,
    target: Option<String>,
    last_round: Option<RoundStatus>,
    activity: Option<sync_activity::Snapshot>,
    acknowledged: bool,
    conflicts: Option<u64>,
    review: Option<Result<Option<crate::storage::db::sync::ConflictPreview>, ()>>,
    review_loading: bool,
    review_choice: Option<ConflictChoice>,
    review_notice: Option<bool>,
    visit: u64,
    busy: bool,
    status: Option<(bool, String)>,
}

impl SyncPage {
    pub(in crate::shell::settings) fn show_tab(&mut self, tab: SyncTab) {
        if self.tab != Some(tab) {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.tab = Some(tab);
        self.scope_focus = None;
    }

    fn set_target(&mut self, target: Option<(String, Option<RoundStatus>)>) {
        let (url, status) = target.unzip();
        self.target = url;
        self.last_round = status.flatten();
    }

    pub(in crate::shell::settings) fn leave(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.fields = None;
        self.port = None;
        self.port_notice = None;
        self.draft_notice = None;
        self.device_notice = None;
        self.lan_job = None;
        self.lan_code = None;
        self.lan_peers = None;
        self.lan_notice = None;
        self.lan_confirmation = None;
        self.lan_round = None;
        self.checked = false;
        self.tab = None;
        self.scope_focus = None;
        self.target = None;
        self.last_round = None;
        self.activity = None;
        self.acknowledged = false;
        self.conflicts = None;
        self.review = None;
        self.review_loading = false;
        self.review_choice = None;
        self.review_notice = None;
        self.status = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncTab {
    Lan,
    Dav,
}

#[derive(Clone, Copy)]
enum Action {
    Test,
    Register,
    Transfer(Transfer),
}

fn label(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerAction { Disconnect, Connect, Remove }

impl SyncPage {
    fn paired_devices(&self) -> Option<&[lan::Peer]> {
        self.activity.as_ref().and_then(|activity| activity.lan_peers.as_deref())
            .or(self.lan_peers.as_deref())
    }
}

pub(crate) fn device_glyph(name: &str) -> &'static str {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["笔记本", "laptop", "macbook"]) { "\u{E770}" }
        else if has(&["平板", "ipad", "tablet"]) { "\u{E70A}" }
        else if has(&["手机", "phone", "安卓"]) { "\u{E8EA}" }
        else if has(&["台式", "主机", "desktop", "pc"]) { "\u{E7F4}" }
        else { "\u{E772}" }
}

pub(crate) fn device_icon(p: Palette, name: &str, side: f32) -> Div {
    let glyph = device_glyph(name);
    div().size(px(side)).flex_none().flex().items_center().justify_center()
        .rounded(theme::rs(6.)).bg(theme::with_alpha(p.accent, 25)).text_color(p.ink)
        .font_family("Segoe MDL2 Assets").text_size(px(18.)).child(glyph)
}

fn pending_conflicts() -> Option<u64> {
    clip_store::db::with(|db| db.pending_sync_conflicts())?.ok()
}

// 滑杆按实际 MB 标尺绘制，落点吸附到最近的协议档位。
fn section(p: Palette, title: &str, badge: Option<&str>) -> Div {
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

fn note(p: Palette, text: impl Into<SharedString>) -> Div {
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

fn paper_input(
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

fn pairing_digits(p: Palette, code: &str) -> Div {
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

fn controls() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

impl SettingsView {
    pub(in crate::shell::settings) fn page_sync(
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
                            let time = storage::timefmt::day_and_time(entry.finished_at);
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

    fn open_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.sync.scope_focus = Some(focus);
        cx.notify();
    }

    pub(in crate::shell::settings) fn scope_overlay(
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

    fn watch_sync_activity(&mut self, cx: &mut Context<Self>) {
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

    fn paired_card(&self, peer: &lan::Peer, settings: &SyncSettings, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Div {
        let tr = |zh, en| label(lang, zh, en);
        let presence = if settings.lan_enabled { peer.presence() } else { lan::Presence::Offline };
        let gray = presence == lan::Presence::Offline;
        let (state, color) = match presence {
            lan::Presence::Online => (tr("在线", "Online"), rgb(0x38805e)),
            lan::Presence::Reconnecting => (tr("重连中", "Reconnecting"), rgb(0xad721f)),
            lan::Presence::Offline => (tr("已断开", "Disconnected"), p.ink_soft),
            lan::Presence::Checking => (tr("探测中", "Checking"), p.ink_soft),
        };
        let mut meta = peer.addr.clone();
        for (caption, time) in [(tr("上次同步", "Last sync"), peer.last_sync), (tr("上次在线", "Last online"), peer.last_seen)] {
            if let Some(time) = time {
                if !meta.is_empty() { meta.push_str(" · "); }
                meta.push_str(&format!("{caption} {}", storage::timefmt::day_and_time(time)));
            }
        }
        let available = settings.lan_enabled && !self.sync.lan_transferring;
        let transfer = available && !self.sync.activity.as_ref().is_some_and(|s| s.is_paused(Transport::Lan));
        let uid = &peer.uid;
        let mut actions = div().flex().items_center().gap_1().flex_none();
        if gray {
            let uid = uid.clone();
            actions = actions.child(paper_action(SharedString::from(format!("lan-resume-{uid}")), p, ActionTone::Paper, available)
                .child(tr("连接", "Connect"))
                .on_click(cx.listener(move |view, _, _, cx| view.peer_action(&uid, PeerAction::Connect, lang, cx))));
        } else {
            for (pull, caption) in [(false, tr("立即同步", "Sync now")), (true, tr("只拉取", "Pull only"))] {
                let uid = uid.clone();
                actions = actions.child(paper_action(SharedString::from(format!("lan-sync-{uid}-{pull}")), p, ActionTone::Paper, transfer)
                    .child(caption)
                    .on_click(cx.listener(move |view, _, _, cx| view.run_lan(&uid, pull, lang, cx))));
            }
        }
        let destructive = if gray { PeerAction::Remove } else { PeerAction::Disconnect };
        let armed = self.sync.lan_confirmation.as_ref().is_some_and(|(id, action, until)| {
            id == uid && *action == destructive && std::time::Instant::now() < *until
        });
        let title = match (gray, armed) {
            (true, true) => tr("确认移除", "Confirm removal"),
            (true, false) => tr("移除设备", "Remove device"),
            (false, true) => tr("确认断开", "Confirm disconnect"),
            (false, false) => tr("断开", "Disconnect"),
        };
        let uid = uid.clone();
        actions = actions
            .child(paper_action(SharedString::from(format!("lan-scope-{uid}")), p, ActionTone::Paper, true)
                .child(tr("范围", "Scope"))
                .on_click(cx.listener(|view, _, window, cx| view.open_scope(window, cx))))
            .child(paper_action(SharedString::from(format!("lan-peer-action-{uid}")), p, ActionTone::Warning, available)
                .child(title)
                .on_click(cx.listener(move |view, _, _, cx| view.peer_action(&uid, destructive, lang, cx))));
        div().h(px(58.)).px_3().flex().items_center().gap_2()
            .bg(if gray { theme::with_alpha(p.ink_soft, 18) } else { p.card })
            .rounded(theme::rs(8.))
            .child(device_icon(p, &peer.name, 34.))
            .child(div().flex_1().min_w_0()
                .child(div().flex().items_center().gap_2().text_size(px(13.))
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(if peer.name.is_empty() { tr("未命名设备", "Unnamed device").to_owned() } else { peer.name.clone() }))
                    .child(div().flex_none().text_size(px(11.)).text_color(color).child(format!("● {state}"))))
                .when(!meta.is_empty(), |el| el.child(note(p, meta))))
            .child(actions)
    }

    fn peer_action(&mut self, uid: &str, action: PeerAction, lang: Lang, cx: &mut Context<Self>) {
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
                    view.sync.lan_notice = (!ok).then_some(label(lang, "设备状态已变，请重试", "Device state changed. Try again."));
                    cx.notify();
                }
            });
        }).detach();
    }

    fn lan_sections(
        &mut self,
        settings: &SyncSettings,
        lang: Lang,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Div; 3] {
        if self.sync.port.is_none() {
            let value = settings.lan_port.to_string();
            let port = cx.new(|cx| InputState::new(window, cx).placeholder("47821"));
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
        let tr = |zh, en| label(lang, zh, en);
        let mut devices = section(p, tr("我的设备", "My devices"), None);
        if let Some(peers) = self.sync.paired_devices().filter(|p| !p.is_empty()) {
            devices = devices.children(peers.iter().map(|peer| self.paired_card(peer, settings, lang, p, cx)));
        } else {
            devices = devices.child(
                note(
                    p,
                    match self.sync.paired_devices() {
                        Some(_) => tr("还没有配对设备", "No paired devices"),
                        None => tr("暂无可读取的设备记录", "No device records available"),
                    },
                )
                .px_3()
                .py_2()
                .border_1()
                .border_color(p.ink_soft)
                .rounded(theme::rs(8.)),
            );
        }
        let mut pairing = section(p, tr("添加设备", "Add device"), None)
            .child(note(p, tr("两台设备都打开配对窗口。在一台选择对端，然后输入对端显示的六位码。", "Open pairing on both devices. On one device, select the other device and enter the six digits shown there.")));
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
                    PairState::Searching(_) => tr("正在搜索附近设备…", "Looking for nearby devices…"),
                    PairState::Connecting => tr("正在连接设备…", "Connecting…"),
                    PairState::ShowCode(_) => tr("请在发起连接的设备输入这串数字", "Enter these digits on the device that started the connection"),
                    PairState::EnterCode => tr("请输入对端屏幕上的六位码", "Enter the six digits shown on the other device"),
                    PairState::Verifying => tr("正在验证配对码…", "Verifying pairing code…"),
                    _ => tr("等待连接，可从列表选择或手填 IP", "Waiting for a connection. Select a device or enter its IP"),
                };
                let code = match &state {
                    PairState::ShowCode(code) => Some(pairing_digits(p, code)),
                    _ => None,
                };
                let search = (settings.lan_discovery
                    && matches!(state, PairState::Waiting | PairState::Found(_) | PairState::ManualOnly))
                .then(|| {
                    paper_action("lan-find", p, ActionTone::Primary, true)
                        .child(tr("搜索附近设备", "Find nearby devices"))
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
                            .child(format!("{} · {seconds}s", tr("配对", "Pairing"))))
                        .child(note(p, status))).children(search));
            }
            if !matches!(state, PairState::EnterCode) {
                self.sync.lan_code = None;
            }
            match state {
                PairState::Failed(_) => {
                    pairing = pairing.child(
                        paper_action("lan-retry", p, ActionTone::Primary, settings.lan_enabled)
                            .child(tr("重试配对", "Retry pairing"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sync.lan_job = None;
                                view.start_lan_pairing(lang, cx);
                            })),
                    );
                }
                PairState::EnterCode => {
                    let input = self.sync.lan_code.get_or_insert_with(|| {
                        let input = cx.new(|cx| InputState::new(window, cx).placeholder("000000"));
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
                            .child(tr("验证并配对", "Verify and pair"))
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
                                    .child(tr("连接 IP", "Connect by IP"))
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
                                            view.sync.lan_notice = Some(label(
                                                lang,
                                                "请输入局域网 IPv4 地址和端口",
                                                "Enter a local IPv4 address and port",
                                            ));
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                    if matches!(state, PairState::ManualOnly) {
                        pairing = pairing.child(note(
                            p,
                            tr(
                                "附近发现不可用，可手填 IP 继续配对",
                                "Discovery unavailable; enter an IP to continue",
                            ),
                        ));
                    }
                    let searching = matches!(state, PairState::Searching(_));
                    if let PairState::Found(addresses) | PairState::Searching(addresses) = state {
                        if addresses.is_empty() && !searching {
                            pairing = pairing.child(note(
                                p,
                                tr(
                                    "未发现设备，可手填 IP",
                                    "No devices found; try entering an IP",
                                ),
                            ));
                        }
                        pairing = pairing.children(addresses.into_iter().map(|addr| {
                            let known = self.sync.paired_devices().unwrap_or_default().iter()
                                .find(|peer| peer.addr.parse::<std::net::SocketAddrV4>().ok() == Some(addr));
                            let can_pair = known.is_none();
                            let name = known.filter(|peer| !peer.name.is_empty())
                                .map(|peer| peer.name.as_str()).unwrap_or(tr("局域网设备", "LAN device"));
                            div().h(px(47.)).px_3().flex().items_center().gap_2().bg(p.card)
                                .rounded(theme::rs(8.))
                                .child(device_icon(p, known.map_or("", |peer| peer.name.as_str()), 30.))
                                .child(div().flex_1().min_w_0().text_size(px(12.))
                                    .child(div().flex().items_center().gap_2()
                                        .child(div().truncate().child(name.to_owned()))
                                        .when(known.is_some(), |row| row.child(div().px_2().rounded_full()
                                            .bg(theme::with_alpha(rgb(0x38805e), 35)).text_color(rgb(0x38805e))
                                            .child(tr("已配对", "Paired")))))
                                    .child(note(p, format!("{} · {}", addr.ip(), addr.port()))))
                                .child(paper_action(SharedString::from(format!("lan-find-{addr}")), p, ActionTone::Paper, known.is_none())
                                    .child(tr("配对", "Pair"))
                                    .on_click(cx.listener(move |view, _, _, _| {
                                        if can_pair && let Some(job) = &view.sync.lan_job { job.connect(addr); }
                                    })))
                        }));
                        if searching {
                            pairing = pairing.child(div().h(px(47.)).px_3().flex().items_center().gap_2()
                                .border_1().border_dashed().border_color(p.ink_soft).rounded(theme::rs(8.))
                                .child(div().size(px(30.)).rounded(theme::rs(6.)).bg(theme::with_alpha(p.ink_soft, 32)))
                                .child(note(p, tr("正在搜索附近设备…", "Looking for nearby devices…"))));
                        }
                    }
                }
            }
            pairing = pairing.child(
                paper_action("lan-cancel", p, ActionTone::Paper, true)
                    .child(if failed {
                        tr("收起", "Close")
                    } else {
                        tr("取消配对", "Cancel pairing")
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
                    .child(tr("打开配对窗口", "Open pairing window"))
                    .on_click(cx.listener(move |view, _, _, cx| view.start_lan_pairing(lang, cx))),
            );
        }
        pairing = pairing.children(self.sync.lan_notice.map(|text| note(p, text)));
        let network = section(p, tr("局域网同步", "Local network sync"), None)
            .child(
                controls()
                    .justify_between()
                    .child(note(
                        p,
                        tr(
                            "开启后可互相推送与拉取，只连接已配对设备",
                            "Enable push and pull with paired devices only",
                        ),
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
                    .child(note(p, tr("端口", "Port")))
                    .child(div().w(px(84.)).child(paper_input(port, p, !can_edit_port, window, cx)))
                    .child(paper_action("lan-save-port", p, ActionTone::Paper, can_edit_port)
                        .child(tr("保存端口", "Save port"))
                        .on_click(cx.listener(move |view, _, _, cx| view.save_lan_port(lang, cx))))
                    .child(note(p, tr("自动发现", "Discovery")))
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
                    .child(note(p, tr(
                        "自动同步 · 约每分钟与已配对设备收发",
                        "Automatic sync · Push and pull with paired devices about once a minute",
                    )))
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

    fn save_lan_port(&mut self, lang: Lang, cx: &mut Context<Self>) {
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
                label(
                    lang,
                    "请输入 1–65535 的端口",
                    "Enter a port from 1 to 65535",
                ),
            ));
            cx.notify();
            return;
        };
        next.lan_port = port;
        let ok = self.save_sync_options(next, lang, cx);
        self.sync.port_notice = Some((
            ok,
            if ok {
                label(
                    lang,
                    "端口已保存。若对端仍连接旧端口，请重新配对",
                    "Port saved. Pair again if a peer still connects to the old port",
                )
            } else {
                label(lang, "无法保存端口", "Could not save port")
            },
        ));
    }

    fn run_lan(&mut self, uid: &str, pull: bool, lang: Lang, cx: &mut Context<Self>) {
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
                        label(lang, "局域网本轮已确认", "LAN round acknowledged")
                    } else if result
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
                    {
                        label(lang, "局域网同步已暂停", "LAN sync paused")
                    } else {
                        label(
                            lang,
                            "局域网同步未完成，已确认的进度保留",
                            "LAN sync incomplete; confirmed progress is kept",
                        )
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_lan_code(&mut self, cx: &mut Context<Self>) {
        if let (Some(job), Some(input)) = (&self.sync.lan_job, &self.sync.lan_code) {
            job.submit_code(Zeroizing::new(input.read(cx).value().to_string()));
            cx.notify();
        }
    }

    pub(in crate::shell::settings) fn start_lan_pairing(&mut self, lang: Lang, cx: &mut Context<Self>) {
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
            self.sync.lan_notice = Some(label(
                lang,
                "无法打开配对窗口",
                "Could not open pairing window",
            ));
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
                        view.sync.lan_notice = Some(label(lang, "设备已配对", "Device paired"));
                        view.sync.lan_job = None;
                        view.sync.checked = false;
                    }
                    PairState::Failed(reason) => {
                        view.sync.lan_notice = Some(match reason {
                            PairFailure::Listen => label(lang, "无法监听配对端口", "Could not listen on the pairing port"),
                            PairFailure::Network => label(lang, "配对连接未完成", "Pairing connection did not complete"),
                            PairFailure::Passphrase => label(lang, "两台设备需填写同一个至少 8 字的同步口令", "Enter the same passphrase of at least 8 characters on both devices"),
                            PairFailure::Store => label(lang, "无法保存配对记录", "Could not save paired device"),
                            PairFailure::Timeout => label(lang, "配对窗口已超时", "Pairing window expired"),
                            PairFailure::Cancelled => label(lang, "配对已取消", "Pairing cancelled"),
                            PairFailure::Code => label(lang, "配对码不正确，请重试并使用新码", "Incorrect pairing code. Retry and use the new code"),
                            PairFailure::Cooldown => label(lang, "配对暂时受限，最多等 10 分钟再试", "Pairing is temporarily limited. Try again in up to 10 minutes."),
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

    fn conflict_review(&self, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let tr = |zh, en| label(lang, zh, en);
        if self.sync.review_loading {
            return Some(note(p, tr("正在读取冲突…", "Loading conflict…")));
        }
        let review = self.sync.review.as_ref()?;
        let close = paper_action("sync-review-close", p, ActionTone::Paper, true)
            .child(tr("收起", "Close"))
            .on_click(cx.listener(|view, _, _, cx| {
                view.sync.review = None;
                view.sync.review_choice = None;
                view.sync.review_notice = None;
                cx.notify();
            }));
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .bg(p.card)
            .rounded(theme::rs(8.));
        let Ok(Some(entry)) = review else {
            let text = if review.is_err() {
                tr(
                    "读取失败，收起后可重试",
                    "Could not load. Close and try again.",
                )
            } else {
                match self.sync.review_notice {
                    Some(true) => tr(
                        "裁决已保存，没有更多待裁决冲突",
                        "Resolution saved. No more pending conflicts",
                    ),
                    Some(false) => tr(
                        "裁决未保存，请收起后重试",
                        "Resolution not saved. Reopen to try again",
                    ),
                    None => tr("没有更多待裁决冲突", "No more pending conflicts"),
                }
            };
            return Some(panel.child(controls().child(note(p, text)).child(close)));
        };
        let caption = match entry.entity.as_str() {
            "item" if entry.picture_card => tr("图片卡片", "Image card"),
            "item" => tr("卡片", "Card"),
            "note" => tr("备注", "Note"),
            "category" => tr("分类", "Category"),
            "top" => tr("置顶", "Pin"),
            "image" => tr("图片", "Image"),
            "asset" => tr("共享图片资源", "Shared image resource"),
            "files" => tr("文件", "Files"),
            "setting" => tr("设置（重启后生效）", "Setting (applies after restart)"),
            _ => tr("条目", "Entry"),
        };
        let version = |title,
                       rev,
                       text: Option<&str>,
                       deleted,
                       files: Option<u32>,
                       favorite: Option<bool>| {
            let text = if entry.entity == "top" {
                if deleted {
                    tr("取消置顶", "Unpin")
                } else {
                    tr("置顶", "Pin")
                }
                .to_owned()
            } else if deleted {
                tr("删除操作", "Deletion").to_owned()
            } else if let Some(count) = files {
                format!("{} · {count}", tr("附件快照", "Attachment snapshot"))
            } else if entry.picture_card {
                tr(
                    "保留卡片、原图与缩略图（如有）",
                    "Keep card, original image, and thumbnail if available",
                )
                .to_owned()
            } else if let Some(text) = text {
                // 单张纸票限制篇幅，不把完整剪贴板长文塞进设置页。
                let mut preview: String = text.chars().take(320).collect();
                if preview.len() < text.len() {
                    preview.push('…');
                }
                if preview.is_empty() {
                    preview.push_str(tr("（空）", "(Empty)"));
                }
                preview
            } else {
                tr(
                    "无文本预览，版本仍保留",
                    "No text preview; version retained",
                )
                .to_owned()
            };
            div()
                .flex_1()
                .min_w(px(160.))
                .overflow_hidden()
                .p_2()
                .border_t_1()
                .border_color(theme::with_alpha(p.ink_soft, 48))
                .child(note(p, format!("{title} · r{rev}")))
                .child(div().text_size(px(12.)).child(text))
                .children(favorite.map(|marked| {
                    note(
                        p,
                        if marked {
                            tr("已收藏", "Favorited")
                        } else {
                            tr("未收藏", "Not favorited")
                        },
                    )
                }))
        };
        let id = entry.id;
        let choices = [
            (
                "sync-choice-local",
                ConflictChoice::Local,
                tr("保留本机", "Keep local"),
            ),
            (
                "sync-choice-remote",
                ConflictChoice::Remote,
                tr("用对端", "Use remote"),
            ),
            (
                "sync-choice-both",
                ConflictChoice::Both,
                tr("两个都要", "Keep both"),
            ),
            (
                "sync-choice-notes",
                ConflictChoice::MergeNotes,
                tr("合并备注", "Merge notes"),
            ),
        ];
        let sync = &app_state::read(cx).settings.sync;
        let actions = if entry.entity == "top" && !sync.publish_pins_favorites {
            controls().child(note(
                p,
                tr(
                    "开启「置顶与收藏」后才能保存置顶裁决",
                    "Turn on Pins and favorites to save a pin resolution",
                ),
            ))
        } else if entry.entity == "note" && !sync.publish_notes_categories {
            controls().child(note(
                p,
                tr(
                    "开启「备注与分类」后才能保存备注裁决",
                    "Turn on Notes and categories to save a note resolution",
                ),
            ))
        } else if let Some(choice) = self.sync.review_choice {
            let deletes_card = entry.entity == "item"
                && match choice {
                    ConflictChoice::Local => entry.local_deleted,
                    ConflictChoice::Remote => entry.remote_deleted,
                    _ => false,
                };
            let prompt = match choice {
                _ if deletes_card => tr(
                    "确认采用删除版本？卡片会从历史中移除，结果将同步到对端，不删除原始附件文件",
                    "Apply deletion? The card will leave history and the result will sync. Original files are not deleted",
                ),
                _ if entry.entity == "asset" => tr(
                    "确认采用所选版本？所有引用这份资源的卡片都会更新，结果将同步到对端",
                    "Use the selected version? All cards referencing this resource will update, and the result will sync to peers",
                ),
                ConflictChoice::Local => tr(
                    "确认保留本机？结果将同步到对端",
                    "Keep local? The result will sync to peers",
                ),
                ConflictChoice::Remote => tr(
                    "确认用对端？结果将同步到对端",
                    "Use remote? The result will sync to peers",
                ),
                ConflictChoice::Both => tr(
                    "保留本机卡片，并把对端版本另存为新卡？两张都会同步",
                    "Keep the local card and save the remote version as a new card? Both will sync",
                ),
                ConflictChoice::MergeNotes => tr(
                    "确认合并备注？结果将同步到对端",
                    "Merge notes? The result will sync to peers",
                ),
            };
            controls()
                .child(note(p, prompt))
                .child(
                    paper_action(
                        "sync-choice-confirm",
                        p,
                        if deletes_card {
                            ActionTone::Warning
                        } else {
                            ActionTone::Primary
                        },
                        true,
                    )
                    .child(tr("确认裁决", "Confirm"))
                    .on_click(
                        cx.listener(move |view, _, _, cx| view.resolve_conflict(id, choice, cx)),
                    ),
                )
                .child(
                    paper_action("sync-choice-cancel", p, ActionTone::Paper, true)
                        .child(tr("取消", "Cancel"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.sync.review_choice = None;
                            cx.notify();
                        })),
                )
        } else if entry.can_resolve {
            controls().children(
                choices
                    .into_iter()
                    .filter(|(_, choice, _)| match choice {
                        ConflictChoice::Both => entry.can_keep_both,
                        ConflictChoice::Local | ConflictChoice::Remote => {
                            let deleted = if matches!(choice, ConflictChoice::Local) {
                                entry.local_deleted
                            } else {
                                entry.remote_deleted
                            };
                            !(deleted
                                && (entry.child_conflict
                                    || matches!(entry.entity.as_str(), "image" | "asset")))
                        }
                        ConflictChoice::MergeNotes => {
                            entry.entity == "note" && !entry.local_deleted && !entry.remote_deleted
                        }
                    })
                    .map(|(key, choice, title)| {
                        paper_action(key, p, ActionTone::Paper, true)
                            .child(title)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.sync.review_choice = Some(choice);
                                view.sync.review_notice = None;
                                cx.notify();
                            }))
                    }),
            )
        } else {
            controls().child(note(
                p,
                tr(
                    "当前版本已变化，或此类冲突暂只支持查看",
                    "The current version changed, or this conflict is read-only",
                ),
            ))
        };
        Some(
            panel
                .child(note(
                    p,
                    format!("{caption} · {}", tr("冲突对照", "Compare versions")),
                ))
                .child(
                    controls()
                        .child(version(
                            tr("本机留档", "Local snapshot"),
                            entry.local_rev,
                            entry.local.as_deref(),
                            entry.local_deleted,
                            entry.local_files,
                            entry.local_favorite,
                        ))
                        .child(version(
                            tr("对端留档", "Remote snapshot"),
                            entry.remote_rev,
                            entry.remote.as_deref(),
                            entry.remote_deleted,
                            entry.remote_files,
                            entry.remote_favorite,
                        )),
                )
                .children(self.sync.review_notice.filter(|ok| !ok).map(|_| {
                    note(
                        p,
                        tr(
                            "裁决未保存：请检查版本是否已变化、关联冲突是否已处理、附件是否可用",
                            "Resolution not saved. Check for version changes, related conflicts, or unavailable attachments",
                        ),
                    )
                }))
                .children((entry.child_conflict && (entry.local_deleted || entry.remote_deleted)).then(|| {
                    note(p, tr("先处理这张卡片的关联冲突，再采用删除", "Resolve this card’s related conflicts before applying deletion"))
                }))
                .child(actions)
                .child(
                    controls()
                        .child(
                            paper_action("sync-review-next", p, ActionTone::Paper, true)
                                .child(tr("下一条", "Next"))
                                .on_click(
                                    cx.listener(move |view, _, _, cx| view.load_conflict(id, cx)),
                                ),
                        )
                        .child(close),
                ),
        )
    }

    fn resolve_conflict(&mut self, id: i64, choice: ConflictChoice, cx: &mut Context<Self>) {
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
                        crate::clipboard::reload_from_disk();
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

    fn load_conflict(&mut self, after: i64, cx: &mut Context<Self>) {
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

    fn save_device_name(&mut self, lang: Lang, cx: &mut Context<Self>) {
        let Some(fields) = &self.sync.fields else {
            return;
        };
        let input = &fields[4];
        let raw = input.read(cx).text().to_string();
        let name = raw.trim();
        if name.chars().count() > 40 || name.chars().any(char::is_control) {
            self.sync.device_notice = Some((
                false,
                label(
                    lang,
                    "设备名最多 40 个字，不能含控制字符",
                    "Use up to 40 characters, without control characters",
                ),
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
                label(lang, "设备名已保存", "Device name saved")
            } else {
                label(lang, "无法保存设备名", "Could not save device name")
            },
        ));
    }

    fn save_sync_options(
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
                    label(lang, "无法保存同步选项", "Could not save sync options").into(),
                ));
                cx.notify();
                false
            }
        }
    }

    fn run_webdav(&mut self, action: Action, lang: Lang, cx: &mut Context<Self>) {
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
                        _ => Err("同步操作无效"),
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
                let tr = |zh, en| label(lang, zh, en);
                let text = match result {
                    Ok((Some(ProbeResult::FolderReachable), _)) => tr(
                        "目录可访问，未校验同步口令",
                        "Folder reachable; sync passphrase not verified",
                    ),
                    Ok((Some(ProbeResult::KeyVerified), _)) => tr(
                        "连接成功，口令与云端一致",
                        "Connected; cloud passphrase verified",
                    ),
                    Ok((Some(ProbeResult::NoKeyFile), _)) => tr(
                        "目录可访问，未发现同步密钥文件",
                        "Folder reachable; no sync key file found",
                    ),
                    Ok((None, uploaded)) => match action {
                        Action::Register => {
                            view.sync.checked = true;
                            view.sync.acknowledged = false;
                            tr(
                                "目录已登记，凭据已保护",
                                "Folder registered; credentials protected",
                            )
                        }
                        Action::Transfer(Transfer::Push) if uploaded => {
                            tr("已确认上传一批", "One batch uploaded and verified")
                        }
                        Action::Transfer(Transfer::Push) => {
                            tr("暂无待上传变更", "No changes to upload")
                        }
                        _ => tr("本轮同步完成", "Sync round complete"),
                    },
                    Err(sync_worker::ATTACHMENT_REJECTED) => tr(
                        sync_worker::ATTACHMENT_REJECTED,
                        "WebDAV rejected an attachment chunk (HTTP 413). Confirmed progress kept.",
                    ),
                    Err(sync_worker::ATTACHMENT_FAILED) => tr(
                        sync_worker::ATTACHMENT_FAILED,
                        "Attachment upload failed. Confirmed progress kept.",
                    ),
                    Err(sync_worker::PUBLISH_FAILED) => tr(
                        sync_worker::PUBLISH_FAILED,
                        "WebDAV upload not confirmed. Confirmed progress kept.",
                    ),
                    Err(err) => tr(
                        err,
                        "WebDAV action failed. Check your configuration or try again.",
                    ),
                };
                view.sync.status = Some((result.is_ok(), text.into()));
                cx.notify();
            });
        })
        .detach();
    }
}
