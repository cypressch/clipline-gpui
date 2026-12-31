//! 设置与纸卡共用的同步冲突裁决窗。

use ::sync::db::sync::{ConflictPreview, SyncDbExt as _, incoming::{ConflictChoice, ConflictDbExt as _}};
use gpui_kit::{component::diff::{Diff, DiffFile, DiffMode, DiffState}, prelude::FluentBuilder as _, *};
use similar::{ChangeTag, TextDiff};
use ui_kit::{app_state, i18n::{self, Lang}, theme::{self, Palette}, widgets::{ActionTone, paper_action}};

use crate::preview::window::{self, Paper, Shell};

#[path = "conflict_v2.rs"]
mod v2;

type Row = (i64, String);

pub fn open(card: Option<String>, cx: &mut App) {
    if clip_store::db::with(|db| clip_store::db::sync_v2::log::active(db.connection()))
        .and_then(Result::ok).unwrap_or(false)
    {
        v2::open(card, cx);
        return;
    }
    let Some((_, entity)) = window::open((890., 580.), cx, |_, cx| Review {
        card,
        rows: Vec::new(),
        selected: None,
        entry: None,
        diff: cx.new(|cx| DiffState::new([], cx).with_context_lines(None)),
        soft_wrap: false,
        busy: true,
        error: false,
        choice: None,
    }) else { return };
    entity.update(cx, |view, cx| view.paper.load(None, None, cx));
}

struct Review {
    card: Option<String>,
    rows: Vec<Row>,
    selected: Option<i64>,
    entry: Option<ConflictPreview>,
    diff: Entity<DiffState>,
    soft_wrap: bool,
    busy: bool,
    error: bool,
    choice: Option<ConflictChoice>,
}

impl Review {
    fn load(&mut self, preferred: Option<i64>, submit: Option<(i64, ConflictChoice)>, cx: &mut Context<Shell<Self>>) {
        self.busy = true;
        self.error = false;
        self.choice = None;
        let card = self.card.clone();
        let lang = language(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                let (resolved, data) = clip_store::db::with(|db| {
                    let resolved = submit.map(|(id, choice)| db.resolve_sync_conflict(id, choice).is_ok());
                    let data = (|| {
                        let rows = db.conflict_rows(card.as_deref()).ok()?;
                        let selected = preferred.filter(|id| rows.iter().any(|row| row.0 == *id))
                            .or_else(|| rows.first().map(|row| row.0));
                        let entry = match selected {
                            Some(id) => db.conflict_review(id).ok()?,
                            None => None,
                        };
                        Some((rows, selected, entry))
                    })();
                    (resolved, data)
                })?;
                if resolved == Some(true) {
                    clip_store::history::reload_from_disk();
                }
                let (rows, selected, entry) = data?;
                let files = match &entry {
                    Some(entry) => diff_files(&snapshot(entry, true, lang), &snapshot(entry, false, lang)).ok()?,
                    None => Vec::new(),
                };
                Some((rows, selected, entry, files, resolved == Some(false)))
            }).await;
            let _ = this.update(cx, |view, cx| {
                let paper = &mut view.paper;
                paper.busy = false;
                if let Some((rows, selected, entry, files, failed)) = result {
                    paper.rows = rows;
                    paper.selected = selected;
                    paper.entry = entry;
                    paper.diff.update(cx, |diff, cx| diff.set_files(files, cx));
                    paper.error = failed;
                } else {
                    paper.entry = None;
                    paper.error = true;
                }
                cx.notify();
            });
        }).detach();
    }

    fn actions(&self, entry: &ConflictPreview, p: Palette, lang: Lang, cx: &mut Context<Shell<Self>>) -> Div {
        let tr = |key| i18n::t(lang, key);
        let sync = &app_state::read(cx).settings.sync;
        let controls = div().flex().flex_wrap().items_center().justify_end().gap_2();
        if entry.entity == "top" && !sync.publish_pins_favorites {
            return controls.child(tr("settings.sync.turn_on_pins_and_favorites_to"));
        }
        if entry.entity == "note" && !sync.publish_notes_categories {
            return controls.child(tr("settings.sync.turn_on_notes_and_categories_to"));
        }
        if !entry.can_resolve {
            return controls.child(tr("settings.sync.the_current_version_changed_or_this"));
        }
        if let Some(choice) = self.choice {
            let id = entry.id;
            let deletes_card = entry.entity == "item" && deletes(entry, choice);
            let message = match choice {
                _ if deletes_card => "settings.sync.apply_deletion_the_card_will_leave",
                _ if entry.entity == "asset" => "settings.sync.use_the_selected_version_all_cards",
                ConflictChoice::Local => "settings.sync.keep_local_the_result_will_sync",
                ConflictChoice::Remote => "settings.sync.use_remote_the_result_will_sync",
                ConflictChoice::Both => "settings.sync.keep_the_local_card_and_save",
                ConflictChoice::MergeNotes => "settings.sync.merge_notes_the_result_will_sync",
            };
            return controls.child(tr(message))
                .child(paper_action("review-confirm", p, if deletes_card { ActionTone::Warning } else { ActionTone::Primary }, true)
                    .child(tr("settings.sync.confirm"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.paper.busy { view.paper.load(Some(id), Some((id, choice)), cx); }
                    })))
                .child(paper_action("review-cancel", p, ActionTone::Paper, true)
                    .child(tr("settings.sync.cancel"))
                    .on_click(cx.listener(|view, _, _, cx| { view.paper.choice = None; cx.notify(); })));
        }
        controls.children([
            ("review-local", ConflictChoice::Local, "settings.sync.keep_local"),
            ("review-remote", ConflictChoice::Remote, "settings.sync.use_remote"),
            ("review-both", ConflictChoice::Both, "settings.sync.keep_both"),
            ("review-merge", ConflictChoice::MergeNotes, "settings.sync.merge_notes"),
        ].into_iter().filter(|(_, choice, _)| match choice {
            ConflictChoice::Both => entry.can_keep_both,
            ConflictChoice::Local | ConflictChoice::Remote => {
                !(deletes(entry, *choice) && (entry.child_conflict || matches!(entry.entity.as_str(), "image" | "asset")))
            }
            ConflictChoice::MergeNotes => entry.entity == "note" && !entry.local_deleted && !entry.remote_deleted,
        }).map(|(id, choice, label)| {
            paper_action(id, p, ActionTone::Paper, true).child(tr(label))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.paper.choice = Some(choice);
                    view.paper.error = false;
                    cx.notify();
                }))
        }))
    }
}

fn review_palette(cx: &App) -> Palette {
    let state = app_state::read(cx);
    theme::palette_with_accent(state.theme, &state.settings.accent)
}

fn view_button(id: &'static str, p: Palette, selected: bool) -> Stateful<Div> {
    let tone = if selected { ActionTone::Primary } else { ActionTone::Paper };
    paper_action(id, p, tone, true).h(px(22.)).px(px(6.)).gap(px(4.)).text_size(px(11.))
}

impl Paper for Review {
    fn surface_color(&self, cx: &App) -> Rgba {
        review_palette(cx).card
    }

    fn content(&mut self, size: Size<Pixels>, _: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement {
        let p = review_palette(cx);
        let lang = language(cx);
        let tr = |key| i18n::t(lang, key);
        let border = theme::with_alpha(p.ink_soft, 45);
        let mode = self.diff.read(cx).mode();
        let mut comparison = div().flex_1().min_w_0().min_h_0().flex().flex_col().gap_2().p_3();
        if self.busy {
            comparison = comparison.child(tr("settings.sync.loading_conflict"));
        } else if let Some(entry) = &self.entry {
            let toolbar = div().flex().flex_wrap().items_center().gap_2()
                .child(div().flex_1().child(caption(lang, &entry.entity, entry.picture_card)))
                .child(view_button("review-wrap", p, self.soft_wrap)
                    .child(tr("settings.sync.diff_wrap"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.paper.soft_wrap = !view.paper.soft_wrap;
                        cx.notify();
                    })))
                .children([
                    ("review-unified", DiffMode::Unified, "settings.sync.diff_unified"),
                    ("review-split", DiffMode::Split, "settings.sync.diff_split"),
                ].map(|(id, value, label)| {
                    view_button(id, p, mode == value)
                        .child(tr(label)).on_click(cx.listener(move |view, _, _, cx| {
                            view.paper.diff.update(cx, |diff, cx| diff.set_mode(value, cx));
                            cx.notify();
                        }))
                }));
            let versions = div().flex().text_xs().text_color(p.ink_soft)
                .child(div().flex_1().child(format!("− {} · r{}", tr("settings.sync.local_snapshot"), entry.local_rev)))
                .child(div().flex_1().child(format!("+ {} · r{}", tr("settings.sync.remote_snapshot"), entry.remote_rev)));
            comparison = comparison.child(toolbar).child(versions)
                .child(div().flex_1().min_h_0().overflow_hidden().border_1().border_color(border)
                    .rounded(theme::rs(6.)).child(Diff::new(&self.diff)
                        .header_visible(false).syntax_highlight(false).soft_wrap(self.soft_wrap).size_full()))
                .when(self.error, |el| el.child(tr("settings.sync.resolution_not_saved_check_for_version")))
                .when(entry.child_conflict && (entry.local_deleted || entry.remote_deleted), |el| {
                    el.child(tr("settings.sync.resolve_this_card_s_related_conflicts"))
                })
                .child(self.actions(entry, p, lang, cx));
        } else {
            comparison = comparison.child(tr(if self.error { "settings.sync.could_not_load_close_and_try" }
                else { "settings.sync.no_more_pending_conflicts" }));
        }
        let list = div().id("conflict-rows").flex_1().min_h_0().overflow_y_scroll()
            .children(self.rows.iter().map(|(id, entity)| {
                let id = *id;
                let selected = self.selected == Some(id);
                div().id(("conflict-row", id as usize)).px_2().py_2().rounded(theme::rs(5.))
                    .bg(if selected { theme::with_alpha(p.accent, 53) } else { p.panel })
                    .hover(move |s| s.bg(theme::with_alpha(p.accent, 35)))
                    .cursor_pointer().child(format!("{} · #{id}", caption(lang, entity, false)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.paper.busy && view.paper.selected != Some(id) {
                            view.paper.load(Some(id), None, cx);
                        }
                    }))
            }));
        div().w(size.width).h(size.height).p_3().flex().flex_col().gap_2().text_sm().text_color(p.ink)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_lg().child(tr("settings.sync.review_conflicts")))
            .child(div().flex().flex_1().min_h_0().overflow_hidden().rounded(theme::rs(8.))
                .border_1().border_color(border)
                .child(div().flex().flex_col().w(px(156.)).flex_shrink_0().p_2().bg(p.panel)
                    .rounded_tl(theme::rs(8.)).rounded_bl(theme::rs(8.)).border_r_1().border_color(border).child(list))
                .child(comparison)).into_any_element()
    }
}

fn language(cx: &App) -> Lang {
    i18n::resolve(&app_state::read(cx).settings.lang)
}

fn caption(lang: Lang, entity: &str, picture: bool) -> &'static str {
    i18n::t(lang, match entity {
        "item" if picture => "settings.sync.image_card",
        "item" => "settings.sync.card",
        "note" => "settings.sync.note",
        "category" => "settings.sync.category",
        "top" => "settings.sync.pin",
        "image" => "settings.sync.image",
        "asset" => "settings.sync.shared_image_resource",
        "files" => "settings.sync.files",
        "setting" => "settings.sync.setting_applies_after_restart",
        _ => "settings.sync.entry",
    })
}

fn deletes(entry: &ConflictPreview, choice: ConflictChoice) -> bool {
    match choice {
        ConflictChoice::Local => entry.local_deleted,
        ConflictChoice::Remote => entry.remote_deleted,
        _ => false,
    }
}

fn snapshot(entry: &ConflictPreview, local: bool, lang: Lang) -> String {
    let (deleted, text, files, favorite) = if local {
        (entry.local_deleted, entry.local.as_deref(), entry.local_files, entry.local_favorite)
    } else {
        (entry.remote_deleted, entry.remote.as_deref(), entry.remote_files, entry.remote_favorite)
    };
    let tr = |key| i18n::t(lang, key);
    let mut body = if entry.entity == "top" {
        tr(if deleted { "settings.sync.unpin" } else { "settings.sync.pin" }).to_owned()
    } else if deleted {
        tr("settings.sync.deletion").to_owned()
    } else if let Some(count) = files {
        format!("{} · {count}", tr("settings.sync.attachment_snapshot"))
    } else if let Some(text) = text {
        if text.is_empty() {
            tr("settings.sync.empty").to_owned()
        } else {
            let display = clip_store::privacy::display(text);
            let mut chars = display.chars();
            let mut preview: String = chars.by_ref().take(20_000).collect();
            if chars.next().is_some() { preview.push('…'); }
            preview
        }
    } else if entry.picture_card {
        tr("settings.sync.keep_card_original_image_and_thumbnail").to_owned()
    } else {
        tr("settings.sync.no_text_preview_version_retained").to_owned()
    };
    if let Some(marked) = favorite {
        body.push('\n');
        body.push_str(tr(if marked { "settings.sync.favorited" } else { "settings.sync.not_favorited" }));
    }
    body
}

fn diff_files(local: &str, remote: &str) -> Result<Vec<DiffFile>, component::diff::DiffParseError> {
    use std::fmt::Write as _;
    let lhs = local.replace("\r\n", "\n");
    let rhs = remote.replace("\r\n", "\n");
    let old = lhs.split('\n').collect::<Vec<_>>();
    let new = rhs.split('\n').collect::<Vec<_>>();
    let diff = TextDiff::configure().timeout(std::time::Duration::from_millis(100)).diff_slices(&old, &new);
    let mut patch = format!("--- a/snapshot.txt\n+++ b/snapshot.txt\n@@ -1,{} +1,{} @@\n", old.len(), new.len());
    for change in diff.iter_all_changes() {
        let prefix = match change.tag() { ChangeTag::Equal => ' ', ChangeTag::Delete => '-', ChangeTag::Insert => '+' };
        let _ = writeln!(patch, "{prefix}{}", change.value());
    }
    DiffFile::parse(&patch)
}

#[cfg(test)]
mod tests {
    use super::diff_files;

    #[test]
    fn review_diff_keeps_context_and_accepts_patch_like_text() {
        let files = diff_files("中文\r\n--- old\n", "中文\n+++ new\n").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].additions(), 1);
        assert_eq!(files[0].deletions(), 1);
        assert_eq!(diff_files("same", "same").unwrap()[0].additions(), 0);
    }
}
