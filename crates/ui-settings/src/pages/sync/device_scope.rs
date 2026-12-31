//! 设备卡的独立收发策略，沿用全局范围浮层的纸面。
use ::sync::sync_lan_service::{self as lan, CustomScope, Groups};
use clip_store::settings::SyncSettings;
use gpui_kit::{prelude::FluentBuilder, *};
use ui_kit::{
    i18n::{Lang, t},
    theme::{self, Palette},
    widgets::{ActionTone, paper_action, switch_track},
};

use super::view::{controls, note};
use crate::settings::SettingsView;

type Field = fn(&mut Groups) -> &mut bool;
const GROUPS: [(&str, Field); 6] = [
    ("settings.sync.image_cards", |groups| &mut groups.attachments),
    ("settings.sync.notes_and_categories", |groups| &mut groups.notes_categories),
    ("settings.sync.pins_and_favorites", |groups| &mut groups.pins_favorites),
    ("settings.sync.source_app_name", |groups| &mut groups.source),
    ("settings.sync.source_app_icon", |groups| &mut groups.source_icons),
    ("settings.sync.allowlisted_settings", |groups| &mut groups.settings),
];

#[derive(Clone)]
pub(super) struct Draft {
    uid: String,
    custom: Option<CustomScope>,
    invalid: bool,
    save_failed: bool,
    v2_active: bool,
    waiting: i64,
    skipped: i64,
}

impl Draft {
    pub(super) fn new(peer: &lan::Peer) -> Self {
        Self {
            uid: peer.uid.clone(),
            custom: peer.scope,
            invalid: peer.scope_invalid,
            save_failed: false,
            v2_active: clip_store::db::with(|db| clip_store::db::sync_v2::log::active(db.connection()))
                .and_then(Result::ok)
                .unwrap_or(false),
            waiting: peer.scope_waiting,
            skipped: peer.scope_skipped,
        }
    }
}

impl SettingsView {
    pub(super) fn device_scope_overlay(
        &self,
        draft: &Draft,
        focus: &FocusHandle,
        settings: &SyncSettings,
        lang: Lang,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let initial = CustomScope::from_publish(settings);
        let mode = controls().children([false, true].map(|custom| {
            let active = !draft.invalid && draft.custom.is_some() == custom;
            let (id, label) = if custom {
                ("peer-scope-custom", "settings.sync.device_scope.custom")
            } else {
                ("peer-scope-follow", "settings.sync.device_scope.follow")
            };
            paper_action(
                id,
                p,
                if active {
                    ActionTone::Primary
                } else {
                    ActionTone::Paper
                },
                true,
            )
            .child(t(lang, label))
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(draft) = &mut view.sync.device_scope {
                    draft.custom = custom.then(|| draft.custom.unwrap_or(initial));
                    draft.invalid = false;
                    draft.save_failed = false;
                    cx.notify();
                }
            }))
        }));
        let hint = if draft.v2_active {
            "settings.sync.device_scope.v2_hint"
        } else {
            "settings.sync.device_scope.hint"
        };
        let mode_key = if draft.v2_active {
            "settings.sync.device_scope.v2_active"
        } else {
            "settings.sync.device_scope.v1_active"
        };
        let counts = t(lang, "settings.sync.device_scope.counts")
            .replace("{waiting}", &draft.waiting.to_string())
            .replace("{skipped}", &draft.skipped.to_string());
        let configured = draft.custom.unwrap_or(initial);
        let applied_send = if draft.v2_active {
            initial.send.intersection(configured.send)
        } else {
            configured.send
        };
        let details = div()
            .child(mode)
            .child(note(p, t(lang, mode_key)))
            .child(note(p, t(lang, hint)))
            .child(note(p, counts))
            .when(!draft.invalid, |el| {
                el.child(note(p, summary(lang, "settings.sync.device_scope.send", applied_send)))
                    .child(note(p, summary(lang, "settings.sync.device_scope.receive", configured.receive)))
            })
            .when(draft.invalid, |el| {
                el.child(note(p, t(lang, "settings.sync.device_scope.invalid")))
            })
            .when(draft.save_failed, |el| {
                el.child(note(p, t(lang, "settings.sync.device_scope.save_failed")))
            });
        let mut body = div()
            .id("lan-device-scope-rows")
            .min_h(px(0.))
            .overflow_y_scroll();
        if let Some(custom) = draft.custom {
            for (send, groups) in [(true, custom.send), (false, custom.receive)] {
                let key = if send {
                    "settings.sync.device_scope.send"
                } else {
                    "settings.sync.device_scope.receive"
                };
                body = body
                    .child(
                        div()
                            .py_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t(lang, key)),
                    )
                    .child(scope_switch_row(
                        p,
                        t(lang, "settings.sync.text_links_and_colors"),
                        switch_track(&format!("peer-text-{send}"), true, p, false)
                            .into_any_element(),
                    ));
                for (index, (title, field)) in GROUPS.into_iter().enumerate() {
                    let enabled = index != 4 || groups.source;
                    let mut values = groups;
                    let switch = switch_track(
                        &format!("peer-scope-{send}-{index}"),
                        *field(&mut values),
                        p,
                        enabled,
                    )
                    .when(enabled, |el| {
                        el.on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(current) = view
                                .sync
                                .device_scope
                                .as_mut()
                                .and_then(|draft| draft.custom.as_mut())
                            {
                                let groups = if send {
                                    &mut current.send
                                } else {
                                    &mut current.receive
                                };
                                let value = field(groups);
                                *value = !*value;
                                groups.source_icons &= groups.source;
                                cx.notify();
                            }
                        }))
                    });
                    body = body.child(scope_switch_row(
                        p,
                        t(lang, title),
                        switch.into_any_element(),
                    ));
                }
            }
        }
        let footer = controls().flex_shrink_0().justify_end().child(
            paper_action("peer-scope-save", p, ActionTone::Primary, !draft.invalid)
                .child(t(lang, "settings.sync.device_scope.save"))
                .on_click(cx.listener(|view, _, _, cx| {
                    let Some(draft) = &mut view.sync.device_scope else {
                        return;
                    };
                    if draft.invalid {
                        return;
                    }
                    if lan::save_scope(&draft.uid, draft.custom) {
                        view.sync.activity = Some(::sync::sync_activity::snapshot());
                        view.close_scope(cx);
                    } else {
                        draft.save_failed = true;
                        cx.notify();
                    }
                })),
        );
        self.scope_sheet(
            focus,
            details.into_any_element(),
            body.into_any_element(),
            footer.into_any_element(),
            lang,
            p,
            cx,
        )
    }
}

fn summary(lang: Lang, direction: &'static str, mut groups: Groups) -> String {
    let allowed = std::iter::once(t(lang, "settings.sync.text_links_and_colors"))
        .chain(GROUPS.into_iter().filter_map(|(key, field)| {
            (*field(&mut groups)).then(|| t(lang, key))
        }))
        .collect::<Vec<_>>()
        .join(" · ");
    format!("{}  {allowed}", t(lang, direction))
}

fn scope_switch_row(p: Palette, title: &'static str, switch: AnyElement) -> Div {
    div()
        .min_h(px(34.))
        .flex()
        .items_center()
        .gap_2()
        .justify_between()
        .border_t_1()
        .border_color(theme::with_alpha(p.ink_soft, 35))
        .child(div().min_w_0().text_size(px(12.)).child(title))
        .child(div().flex_shrink_0().child(switch))
}
