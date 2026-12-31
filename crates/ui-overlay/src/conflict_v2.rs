use ::sync::v2_review::{self as review, Choice, Review};
use gpui_kit::{prelude::FluentBuilder as _, *};
use ui_kit::{i18n::{Lang, t}, theme, widgets::{ActionTone, paper_action}};

use crate::preview::window::{self, Paper, Shell};
use super::{caption, language, review_palette};

pub(super) fn open(card: Option<String>, cx: &mut App) {
    let Some((_, view)) = window::open((760., 540.), cx, |_, _| Page {
        card,
        rows: Vec::new(),
        selected: 0,
        confirmation: None,
        busy: true,
        failed: false,
    }) else { return };
    view.update(cx, |shell, cx| shell.paper.load(None, cx));
}

struct Page {
    card: Option<String>,
    rows: Vec<Review>,
    selected: usize,
    confirmation: Option<Choice>,
    busy: bool,
    failed: bool,
}

impl Page {
    fn load(&mut self, choose: Option<Choice>, cx: &mut Context<Shell<Self>>) {
        let entry = self.rows.get(self.selected).cloned();
        let card = self.card.clone();
        self.busy = true;
        self.failed = false;
        self.confirmation = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                let (submitted, rows) = clip_store::db::with(|db| {
                    let submitted = choose.zip(entry).map(|(choice, entry)| review::submit(db, &entry, choice).is_ok());
                    (submitted, review::list(db, card.as_deref()))
                })?;
                if submitted == Some(true) {
                    clip_store::history::reload_from_disk();
                }
                Some((submitted, rows.ok()?))
            }).await;
            let _ = this.update(cx, |view, cx| {
                let page = &mut view.paper;
                page.busy = false;
                if let Some((submitted, rows)) = result {
                    page.rows = rows;
                    page.selected = page.selected.min(page.rows.len().saturating_sub(1));
                    page.failed = submitted == Some(false);
                } else {
                    page.failed = true;
                }
                cx.notify();
            });
        }).detach();
    }
}

impl Paper for Page {
    fn surface_color(&self, cx: &App) -> Rgba {
        review_palette(cx).card
    }

    fn content(&mut self, size: Size<Pixels>, _: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement {
        let palette = review_palette(cx);
        let lang = language(cx);
        let tr = |key| t(lang, key);
        let sidebar = div().id("v2-conflict-list").w(px(150.)).flex_shrink_0().overflow_y_scroll()
            .children(self.rows.iter().enumerate().map(|(index, row)| {
                paper_action(SharedString::from(format!("v2-conflict-{index}")), palette,
                    if index == self.selected { ActionTone::Primary } else { ActionTone::Paper }, !self.busy)
                    .child(caption(lang, &row.entity, false))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.paper.selected = index;
                        view.paper.confirmation = None;
                        view.paper.failed = false;
                        cx.notify();
                    }))
            }));
        let mut detail = div().flex_1().min_w_0().min_h_0().flex().flex_col().gap_2();
        if self.busy {
            detail = detail.child(tr("settings.sync.loading_conflict"));
        } else if let Some(entry) = self.rows.get(self.selected) {
            let fields = div().id("v2-conflict-fields").flex_1().min_h_0().overflow_y_scroll()
                .when(entry.fields.is_empty(), |view| view.child(tr("settings.sync.v2_review.no_fields")))
                .children(entry.fields.iter().map(|(key, value)| {
                    div().py_2().border_b_1().border_color(theme::with_alpha(palette.ink_soft, 45))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(field_name(lang, key)))
                        .child(div().text_color(palette.ink_soft).child(field_value(lang, key, value)))
                }));
            let buttons = div().flex().flex_wrap().gap_2();
            let buttons = if !entry.can_resolve {
                buttons.child(tr("settings.sync.the_current_version_changed_or_this"))
            } else if let Some(choice) = self.confirmation {
                buttons.child(
                    paper_action("v2-confirm", palette, ActionTone::Primary, true)
                        .child(tr("settings.sync.confirm"))
                        .on_click(cx.listener(move |view, _, _, cx| view.paper.load(Some(choice), cx))),
                ).child(
                    paper_action("v2-cancel", palette, ActionTone::Paper, true)
                        .child(tr("settings.sync.cancel"))
                        .on_click(cx.listener(|view, _, _, cx| { view.paper.confirmation = None; cx.notify(); })),
                )
            } else {
                buttons.children([
                    ("v2-local", Choice::Local, "settings.sync.keep_local", true),
                    ("v2-received", Choice::Received, "settings.sync.v2_review.apply_fields", entry.can_apply_remote),
                    ("v2-inherit", Choice::InheritIcon, "settings.sync.v2_review.inherit_icon", entry.has_icon),
                    ("v2-clear", Choice::ClearIcon, "settings.sync.v2_review.clear_icon", entry.has_icon),
                ].into_iter().filter(|(_, _, _, visible)| *visible).map(|(id, choice, label, _)| {
                    paper_action(id, palette, ActionTone::Paper, true).child(tr(label))
                        .on_click(cx.listener(move |view, _, _, cx| { view.paper.confirmation = Some(choice); cx.notify(); }))
                }))
            };
            detail = detail.child(tr("settings.sync.v2_review.received")).child(fields).child(buttons);
        } else if !self.failed {
            detail = detail.child(tr("settings.sync.no_more_pending_conflicts"));
        }
        if self.failed {
            detail = detail.child(tr("settings.sync.resolution_not_saved_check_for_version"));
        }
        div().size_full().w(size.width).h(size.height).p_3().flex().flex_col().gap_2()
            .text_sm().text_color(palette.ink)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_lg().child(tr("settings.sync.review_conflicts")))
            .child(div().flex_1().min_h_0().flex().gap_3().child(sidebar).child(detail))
            .into_any_element()
    }
}

fn field_name(lang: Lang, key: &str) -> String {
    let label = match key {
        "item.code_mark" => "preview.code_mark",
        "item.core" => "settings.sync.v2_review.content",
        "item.category" | "category.body" => "settings.sync.v2_review.category",
        "item.favorite" => "settings.sync.v2_review.favorite",
        "item.source" => "settings.sync.source_app_name",
        "item.source_icon" => "settings.sync.source_app_icon",
        "note.body" => "settings.sync.v2_review.note",
        "top.body" => "settings.sync.v2_review.pin",
        "image.body" | "asset.body" => "settings.sync.image_cards",
        "setting.body" => "settings.sync.allowlisted_settings",
        _ => return key.into(),
    };
    t(lang, label).into()
}

fn field_value(lang: Lang, key: &str, raw: &str) -> String {
    if key == "item.code_mark"
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(raw)
    {
        match value["mode"].as_str() {
            Some("auto") => return t(lang, "preview.code_auto").into(),
            Some("text") => return t(lang, "preview.code_text").into(),
            Some("code") => {
                return match value["language"].as_str() {
                    Some(language) => clip_core::code::language_label(language)
                        .unwrap_or(language).to_owned(),
                    None => t(lang, "preview.code_unknown").into(),
                };
            }
            _ => {}
        }
    }
    if key == "item.source_icon" {
        let is_icon = serde_json::from_str::<serde_json::Value>(raw).ok()
            .is_some_and(|value| value["icon"].is_string());
        return t(lang, if is_icon { "settings.sync.v2_review.icon_received" } else {
            "settings.sync.v2_review.icon_empty"
        }).into();
    }
    raw.chars().take(2048).collect()
}
