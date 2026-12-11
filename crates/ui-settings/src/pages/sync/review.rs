//! 同步冲突裁决界面。

use ::sync::db::sync::incoming::ConflictChoice;
use gpui_kit::*;
use ui_kit::{app_state, i18n::Lang, theme::{self, Palette}, widgets::{ActionTone, paper_action}};

use super::{view::{controls, note}};
use crate::settings::SettingsView;

impl SettingsView {
    pub(super) fn conflict_review(&self, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if self.sync.review_loading {
            return Some(note(p, ui_kit::i18n::t(lang, "settings.sync.loading_conflict")));
        }
        let review = self.sync.review.as_ref()?;
        let close = paper_action("sync-review-close", p, ActionTone::Paper, true)
            .child(ui_kit::i18n::t(lang, "settings.sync.close"))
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
                ui_kit::i18n::t(lang, "settings.sync.could_not_load_close_and_try")
            } else {
                match self.sync.review_notice {
                    Some(true) => ui_kit::i18n::t(lang, "settings.sync.resolution_saved_no_more_pending_conflicts"),
                    Some(false) => ui_kit::i18n::t(lang, "settings.sync.resolution_not_saved_reopen_to_try"),
                    None => ui_kit::i18n::t(lang, "settings.sync.no_more_pending_conflicts"),
                }
            };
            return Some(panel.child(controls().child(note(p, text)).child(close)));
        };
        let caption = match entry.entity.as_str() {
            "item" if entry.picture_card => ui_kit::i18n::t(lang, "settings.sync.image_card"),
            "item" => ui_kit::i18n::t(lang, "settings.sync.card"),
            "note" => ui_kit::i18n::t(lang, "settings.sync.note"),
            "category" => ui_kit::i18n::t(lang, "settings.sync.category"),
            "top" => ui_kit::i18n::t(lang, "settings.sync.pin"),
            "image" => ui_kit::i18n::t(lang, "settings.sync.image"),
            "asset" => ui_kit::i18n::t(lang, "settings.sync.shared_image_resource"),
            "files" => ui_kit::i18n::t(lang, "settings.sync.files"),
            "setting" => ui_kit::i18n::t(lang, "settings.sync.setting_applies_after_restart"),
            _ => ui_kit::i18n::t(lang, "settings.sync.entry"),
        };
        let version = |title,
                       rev,
                       text: Option<&str>,
                       deleted,
                       files: Option<u32>,
                       favorite: Option<bool>| {
            let text = if entry.entity == "top" {
                if deleted {
                    ui_kit::i18n::t(lang, "settings.sync.unpin")
                } else {
                    ui_kit::i18n::t(lang, "settings.sync.pin")
                }
                .to_owned()
            } else if deleted {
                ui_kit::i18n::t(lang, "settings.sync.deletion").to_owned()
            } else if let Some(count) = files {
                format!("{} · {count}", ui_kit::i18n::t(lang, "settings.sync.attachment_snapshot"))
            } else if entry.picture_card {
                ui_kit::i18n::t(lang, "settings.sync.keep_card_original_image_and_thumbnail")
                .to_owned()
            } else if let Some(text) = text {
                // 单张纸票限制篇幅，不把完整剪贴板长文塞进设置页。
                let mut preview: String = text.chars().take(320).collect();
                if preview.len() < text.len() {
                    preview.push('…');
                }
                if preview.is_empty() {
                    preview.push_str(ui_kit::i18n::t(lang, "settings.sync.empty"));
                }
                preview
            } else {
                ui_kit::i18n::t(lang, "settings.sync.no_text_preview_version_retained")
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
                            ui_kit::i18n::t(lang, "settings.sync.favorited")
                        } else {
                            ui_kit::i18n::t(lang, "settings.sync.not_favorited")
                        },
                    )
                }))
        };
        let id = entry.id;
        let choices = [
            (
                "sync-choice-local",
                ConflictChoice::Local,
                ui_kit::i18n::t(lang, "settings.sync.keep_local"),
            ),
            (
                "sync-choice-remote",
                ConflictChoice::Remote,
                ui_kit::i18n::t(lang, "settings.sync.use_remote"),
            ),
            (
                "sync-choice-both",
                ConflictChoice::Both,
                ui_kit::i18n::t(lang, "settings.sync.keep_both"),
            ),
            (
                "sync-choice-notes",
                ConflictChoice::MergeNotes,
                ui_kit::i18n::t(lang, "settings.sync.merge_notes"),
            ),
        ];
        let sync = &app_state::read(cx).settings.sync;
        let actions = if entry.entity == "top" && !sync.publish_pins_favorites {
            controls().child(note(
                p,
                ui_kit::i18n::t(lang, "settings.sync.turn_on_pins_and_favorites_to"),
            ))
        } else if entry.entity == "note" && !sync.publish_notes_categories {
            controls().child(note(
                p,
                ui_kit::i18n::t(lang, "settings.sync.turn_on_notes_and_categories_to"),
            ))
        } else if let Some(choice) = self.sync.review_choice {
            let deletes_card = entry.entity == "item"
                && match choice {
                    ConflictChoice::Local => entry.local_deleted,
                    ConflictChoice::Remote => entry.remote_deleted,
                    _ => false,
                };
            let prompt = match choice {
                _ if deletes_card => ui_kit::i18n::t(lang, "settings.sync.apply_deletion_the_card_will_leave"),
                _ if entry.entity == "asset" => ui_kit::i18n::t(lang, "settings.sync.use_the_selected_version_all_cards"),
                ConflictChoice::Local => ui_kit::i18n::t(lang, "settings.sync.keep_local_the_result_will_sync"),
                ConflictChoice::Remote => ui_kit::i18n::t(lang, "settings.sync.use_remote_the_result_will_sync"),
                ConflictChoice::Both => ui_kit::i18n::t(lang, "settings.sync.keep_the_local_card_and_save"),
                ConflictChoice::MergeNotes => ui_kit::i18n::t(lang, "settings.sync.merge_notes_the_result_will_sync"),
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
                    .child(ui_kit::i18n::t(lang, "settings.sync.confirm"))
                    .on_click(
                        cx.listener(move |view, _, _, cx| view.resolve_conflict(id, choice, cx)),
                    ),
                )
                .child(
                    paper_action("sync-choice-cancel", p, ActionTone::Paper, true)
                        .child(ui_kit::i18n::t(lang, "settings.sync.cancel"))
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
                ui_kit::i18n::t(lang, "settings.sync.the_current_version_changed_or_this"),
            ))
        };
        Some(
            panel
                .child(note(
                    p,
                    format!("{caption} · {}", ui_kit::i18n::t(lang, "settings.sync.compare_versions")),
                ))
                .child(
                    controls()
                        .child(version(
                            ui_kit::i18n::t(lang, "settings.sync.local_snapshot"),
                            entry.local_rev,
                            entry.local.as_deref(),
                            entry.local_deleted,
                            entry.local_files,
                            entry.local_favorite,
                        ))
                        .child(version(
                            ui_kit::i18n::t(lang, "settings.sync.remote_snapshot"),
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
                        ui_kit::i18n::t(lang, "settings.sync.resolution_not_saved_check_for_version"),
                    )
                }))
                .children((entry.child_conflict && (entry.local_deleted || entry.remote_deleted)).then(|| {
                    note(p, ui_kit::i18n::t(lang, "settings.sync.resolve_this_card_s_related_conflicts"))
                }))
                .child(actions)
                .child(
                    controls()
                        .child(
                            paper_action("sync-review-next", p, ActionTone::Paper, true)
                                .child(ui_kit::i18n::t(lang, "settings.sync.next"))
                                .on_click(
                                    cx.listener(move |view, _, _, cx| view.load_conflict(id, cx)),
                                ),
                        )
                        .child(close),
                ),
        )
    }
}
