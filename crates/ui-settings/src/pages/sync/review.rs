//! 同步冲突裁决界面。

use ::sync::db::sync::incoming::ConflictChoice;
use gpui_kit::*;
use ui_kit::{app_state, i18n::Lang, theme::{self, Palette}, widgets::{ActionTone, paper_action}};

use super::{label, view::{controls, note}};
use crate::settings::SettingsView;

impl SettingsView {
    pub(super) fn conflict_review(&self, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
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
}
