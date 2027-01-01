use ::sync::v2_review::{self as review, Choice, Review};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::collections::BTreeMap;
use ui_kit::{
    i18n::{Lang, t},
    theme,
    widgets::{ActionTone, paper_action},
};

use super::{caption, language, review_palette};
use crate::preview::window::{self, Paper, Shell};

pub(super) fn open(card: Option<String>, cx: &mut App) {
    let Some((_, view)) = window::open((960., 620.), cx, |window, cx| Page {
        images: ui_card::peekimg::ImageCache::new(clip_store::IMAGE_CACHE_BUDGET),
        show_same: false,
        expanded: false,
        search: cx.new(|cx| {
            InputState::new(window, cx).placeholder(if language(cx) == Lang::Zh {
                "搜索摘要、短号、设备或字段"
            } else {
                "Search summary, ID, device or field"
            })
        }),
        picks: Default::default(),
        card,
        rows: Vec::new(),
        selected: None,
        confirmation: None,
        busy: true,
        failed: false,
    }) else {
        return;
    };
    view.update(cx, |shell, cx| {
        cx.subscribe(&shell.paper.search, |shell, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                shell.paper.confirmation = None;
                shell.paper.expanded = false;
                cx.notify()
            }
        })
        .detach();
        shell.paper.load(None, cx);
    });
}

struct Page {
    card: Option<String>,
    rows: Vec<Review>,
    selected: Option<usize>,
    images: ui_card::peekimg::ImageCache,
    show_same: bool,
    expanded: bool,
    search: Entity<InputState>,
    picks: BTreeMap<(String, String), BTreeMap<String, Choice>>,
    confirmation: Option<()>,
    busy: bool,
    failed: bool,
}

impl Page {
    fn load(&mut self, choose: Option<()>, cx: &mut Context<Shell<Self>>) {
        let entry = self.selected.and_then(|i| self.rows.get(i)).cloned();
        let picks = entry
            .as_ref()
            .and_then(|e| self.picks.get(&(e.local.clone(), e.incoming.clone())))
            .cloned()
            .unwrap_or_default();
        let card = self.card.clone();
        self.busy = true;
        self.failed = false;
        self.confirmation = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (submitted, rows) = clip_store::db::with(|db| {
                        let submitted = choose
                            .zip(entry)
                            .map(|(_, entry)| review::submit_fields(db, &entry, &picks).is_ok());
                        (submitted, review::list(db, card.as_deref()))
                    })?;
                    if submitted == Some(true) {
                        clip_store::history::reload_from_disk();
                    }
                    Some((submitted, rows.ok()?))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let page = &mut view.paper;
                page.busy = false;
                if let Some((submitted, rows)) = result {
                    page.picks.retain(|pair, _| {
                        rows.iter().any(|r| {
                            pair == &(r.local.clone(), r.incoming.clone()) && page.rows.contains(r)
                        })
                    });
                    page.rows = rows;
                    page.selected = None;
                    page.failed = submitted == Some(false);
                } else {
                    page.failed = true;
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Paper for Page {
    fn closing(&mut self, w: &mut Window, _: &mut App) {
        self.images.clear();
        self.images.flush_dropped(w);
    }
    fn surface_color(&self, cx: &App) -> Rgba {
        review_palette(cx).card
    }

    fn content(
        &mut self,
        size: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Shell<Self>>,
    ) -> AnyElement {
        self.images.flush_dropped(window);
        let palette = review_palette(cx);
        let lang = language(cx);
        let tr = |key| t(lang, key);
        let narrow = size.width < px(720.);
        let q = self.search.read(cx).value().trim().to_lowercase();
        let visible = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let title = row
                    .values
                    .get("@title")
                    .filter(|v| !v.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| caption(lang, &row.entity, false).to_string());
                let labels = row
                    .fields
                    .iter()
                    .map(|(k, v)| {
                        let status = if k == "item.source_icon"
                            || row.unavailable.contains(k)
                            || !row.values.contains_key(k)
                        {
                            if lang == Lang::Zh {
                                "需核对"
                            } else {
                                "Check"
                            }
                        } else if foldable(row, k, v) {
                            if lang == Lang::Zh { "相同" } else { "Same" }
                        } else if lang == Lang::Zh {
                            "差异"
                        } else {
                            "Changed"
                        };
                        format!("{} · {status}", field_name(lang, k))
                    })
                    .collect::<Vec<_>>()
                    .join(" / ");
                format!("{title} {} {} {labels}", row.uid, row.device)
                    .to_lowercase()
                    .contains(&q)
                    .then_some((index, title, labels))
            })
            .collect::<Vec<_>>();
        select_visible(&mut self.selected, &mut self.confirmation, &visible);
        let thumbs = clip_store::history::store()
            .lock()
            .unwrap()
            .iter()
            .filter_map(|i| Some((i.uid.clone(), i.thumb_path.clone()?)))
            .collect::<BTreeMap<_, _>>();
        let sidebar = div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_none()
            .when(narrow, |d| d.h(px(148.)).w_full())
            .when(!narrow, |d| {
                d.w(px(if size.width < px(820.) { 236. } else { 286. }))
            })
            .child(ui_kit::widgets::paper_input(&self.search,palette,window,cx))
            .child(
                div()
                    .id("queue")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(visible.iter().map(|(i, title, labels)| {
                        let index = *i;
                        let row = &self.rows[index];
                        let active = Some(index) == self.selected;
                        let suffix = short_uid(&row.uid, self.rows.iter().map(|r| r.uid.as_str()));
                        let thumb = thumbs.get(&row.uid).and_then(|path| {
                            self.images.render_get(
                                (path.clone(), 88, 64),
                                |shell: &mut Shell<Page>| &mut shell.paper.images,
                                cx,
                            )
                        });
                        div()
                            .id(("conflict", index)).rounded(theme::rs(9.))
                            .children(thumb.map(|data| {
                                img(data)
                                    .w(px(44.))
                                    .h(px(32.))
                                    .object_fit(ObjectFit::Contain)
                            }))
                            .p_3()
                            .border_l_3()
                            .border_color(if active { palette.accent } else { palette.card })
                            .bg(if active {
                                theme::with_alpha(palette.accent, 25)
                            } else {
                                palette.card
                            })
                            .hover(move |s| s.bg(theme::with_alpha(palette.ink, 10)))
                            .cursor_pointer()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title.clone()),
                            )
                            .child(div().text_xs().text_color(palette.ink_soft).child(format!(
                                "{} · {} · {}",
                                match row.values.get("@kind").map(String::as_str) {
                                    Some("0") => tr("card.text"),
                                    Some("1") => tr("rope.menu.link"),
                                    Some("2") => tr("card.color"),
                                    Some("3") => tr("rope.menu.image"),
                                    Some("4") => tr("rope.menu.file"),
                                    _ => caption(lang, &row.entity, false),
                                },
                                suffix,
                                clip_win::timefmt::day_and_time(row.at)
                            )))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.accent)
                                    .child(labels.clone()),
                            )
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                let p = &mut shell.paper;
                                if !p.busy {
                                    p.expanded = false;
                                    p.selected = Some(index);
                                    p.confirmation = None;
                                    cx.notify()
                                }
                            }))
                    })),
            );
        let mut detail = div().flex_1().min_w_0().min_h_0().flex().flex_col().gap_2();
        if self.busy {
            detail = detail.child(tr("settings.sync.loading_conflict"));
        } else if let Some((index, title, _)) =
            visible.iter().find(|(i, _, _)| Some(*i) == self.selected)
        {
            let entry = &self.rows[*index];
            let pair = (entry.local.clone(), entry.incoming.clone());
            let picks = self.picks.entry(pair.clone()).or_default();
            default_same(entry, picks);
            let confirm = self.confirmation.is_some();
            let mut fields = div().id("compare").flex_1().min_h_0().overflow_y_scroll();
            let mut summary = Vec::new();
            let equal = entry
                .fields
                .iter()
                .filter(|(k, v)| foldable(entry, k, v))
                .count();
            if equal > 0 && !confirm {
                fields = fields.child(
                    div()
                        .id("same")
                        .cursor_pointer()
                        .p_2()
                        .text_color(palette.ink_soft)
                        .child(format!(
                            "{} {} ({equal})",
                            if self.show_same { "▾" } else { "▸" },
                            if lang == Lang::Zh {
                                "相同项"
                            } else {
                                "Unchanged"
                            }
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.paper.show_same = !s.paper.show_same;
                            cx.notify()
                        })),
                );
            }
            if entry.fields.is_empty() {
                fields = fields.child(tr("settings.sync.v2_review.no_fields"));
            }
            for (key, raw) in &entry.fields {
                let mut row = div().flex().flex_wrap().gap_2().py_2();
                let mut local = entry
                    .values
                    .get(key)
                    .map(|v| field_value(lang, key, v))
                    .unwrap_or_else(|| "—".into());
                let mut other = if key == "item.category"
                    && let Some(name) = &entry.category_name
                {
                    clip_store::privacy::display(name).into_owned()
                } else {
                    field_value(lang, key, raw)
                };
                let blocked = entry.unavailable.contains(key);
                let same = foldable(entry, key, raw);
                if let Some(choice) = picks.get(key) {
                    summary.push(format!(
                        "{} · {}",
                        field_name(lang, key),
                        tr(choice_key(*choice))
                    ));
                }
                if same && !self.show_same && !confirm {
                    continue;
                }
                if key == "item.core" && !self.expanded && local != other {
                    let delta = first_difference(&local, &other);
                    local = context_lines(&local, delta);
                    other = context_lines(&other, delta);
                }
                for (choice, name, value) in [
                    (Choice::Local, tr("settings.sync.keep_local"), local),
                    (
                        Choice::Received,
                        tr("settings.sync.v2_review.received"),
                        other,
                    ),
                    (
                        Choice::InheritIcon,
                        tr("settings.sync.v2_review.inherit_icon"),
                        String::new(),
                    ),
                    (
                        Choice::ClearIcon,
                        tr("settings.sync.v2_review.clear_icon"),
                        String::new(),
                    ),
                ] {
                    if matches!(choice, Choice::InheritIcon | Choice::ClearIcon)
                        && key != "item.source_icon"
                    {
                        continue;
                    }
                    let disabled = blocked && choice == Choice::Received;
                    let on = picks.get(key) == Some(&choice);

                    if confirm && !on {
                        continue;
                    }
                    let k = key.clone();
                    let token = pair.clone();
                    row = row.child(
                        div()
                            .id(ElementId::Name(format!("{key}-{choice:?}").into()))
                            .flex_1()
                            .min_w(px(if narrow {
                                size.width.as_f32() - 50.
                            } else {
                                178.
                            }))
                            .p_3()
                            .rounded(theme::rs(8.))
                            .border_1()
                            .border_color(if on { palette.accent } else { palette.rope })
                            .bg(if on {
                                theme::with_alpha(palette.accent, 22)
                            } else {
                                palette.card
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .child(format!("{} {name}", if on { "●" } else { "○" })),
                            )
                            .child(div().child(value))
                            .when(disabled, |d| d.opacity(0.45).child("⚠"))
                            .when(!disabled && !confirm && entry.can_resolve, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.border_color(palette.accent))
                                    .active(|s| s.opacity(0.8))
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        shell
                                            .paper
                                            .picks
                                            .entry(token.clone())
                                            .or_default()
                                            .insert(k.clone(), choice);
                                        cx.notify()
                                    }))
                            }),
                    );
                }
                let mut label = div()
                    .flex()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(field_name(lang, key));
                label = label
                    .child(
                        if blocked || key == "item.source_icon" || !entry.values.contains_key(key) {
                            if lang == Lang::Zh {
                                "需核对"
                            } else {
                                "Check"
                            }
                        } else if same {
                            "="
                        } else if lang == Lang::Zh {
                            "有差异"
                        } else {
                            "Changed"
                        },
                    )
                    .text_color(if same {
                        palette.ink_soft
                    } else {
                        palette.accent
                    });
                if key == "item.code_mark"
                    && let Some(hash) = entry.values.get("@digest")
                {
                    label = label.child(hash.chars().take(12).collect::<String>());
                }
                if key == "item.core" {
                    label = label.child(
                        div()
                            .id("show-full")
                            .px_2()
                            .cursor_pointer()
                            .text_color(palette.accent)
                            .child(match (lang == Lang::Zh, self.expanded) {
                                (true, true) => "收起",
                                (true, false) => "全文",
                                (false, true) => "Less",
                                _ => "Full text",
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.paper.expanded = !s.paper.expanded;
                                cx.notify()
                            })),
                    );
                }
                fields = fields.child(label).child(row);
            }
            let ready = entry.can_resolve && complete(&entry.fields, picks);
            if picks.get("item.source") == Some(&Choice::Received) {
                detail=detail.child(if lang==Lang::Zh{"更换来源会重置单卡图标。如有图标字段，请同时选实收图标，或保留本机来源"}else{"Changing source resets the icon. Accept its incoming icon if present, or keep local source."});
            }
            let short = short_uid(&entry.uid, self.rows.iter().map(|r| r.uid.as_str()));
            detail = detail
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.clone()),
                        )
                        .child(div().max_w(px(145.)).truncate().child(format!("#{short}")))
                        .child(div().max_w(px(160.)).truncate().child(entry.device.clone())),
                )
                .child(fields)
                .child(div().text_xs().child(summary.join(" / ")))
                .when(!entry.can_resolve, |d| {
                    d.child(tr("settings.sync.the_current_version_changed_or_this"))
                })
                .child(
                    div()
                        .flex()
                        .gap_2().w_full().justify_end()
                        .when(confirm, |d| {
                            d.child(
                                paper_action("cancel", palette, ActionTone::Paper, true)
                                    .child(tr("settings.sync.cancel"))
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.paper.confirmation = None;
                                        cx.notify()
                                    })),
                            )
                        })
                        .child(
                            paper_action("commit", palette, ActionTone::Primary, ready)
                                .child(if confirm {
                                    tr("settings.sync.confirm")
                                } else if entry.fields.is_empty() {
                                    tr("settings.sync.keep_local")
                                } else {
                                    if lang == Lang::Zh {
                                        "核对结果"
                                    } else {
                                        "Review choices"
                                    }
                                })
                                .when(ready, |d| {
                                    d.on_click(cx.listener(move |s, _, _, cx| {
                                        let p = &s.paper;
                                        if p.busy
                                            || p.confirmation.is_some() != confirm
                                            || p.search.read(cx).value().trim().to_lowercase() != q
                                            || !p.selected.and_then(|i| p.rows.get(i)).is_some_and(
                                                |r| r.local == pair.0 && r.incoming == pair.1,
                                            )
                                        {
                                            return;
                                        }
                                        if confirm {
                                            s.paper.load(Some(()), cx)
                                        } else {
                                            s.paper.confirmation = Some(());
                                            cx.notify()
                                        }
                                    }))
                                }),
                        ),
                );
        } else if !q.is_empty() {
            detail = detail.child(if lang == Lang::Zh {
                "没有匹配的冲突"
            } else {
                "No matching conflicts"
            });
        } else if !self.failed {
            detail = detail.child(tr("settings.sync.no_more_pending_conflicts"));
        }
        if self.failed {
            detail = detail.child(tr("settings.sync.resolution_not_saved_check_for_version"));
        }
        div()
            .size_full()
            .w(size.width)
            .h(size.height)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .text_color(palette.ink)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_lg()
                    .child(if lang == Lang::Zh {
                        "冲突裁决"
                    } else {
                        "Resolve conflicts"
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(narrow, |d| d.flex_col())
                    .gap_3()
                    .child(sidebar)
                    .child(detail),
            )
            .into_any_element()
    }
}

fn select_visible(
    selected: &mut Option<usize>,
    confirm: &mut Option<()>,
    rows: &[(usize, String, String)],
) {
    if !rows.iter().any(|row| Some(row.0) == *selected) {
        *selected = rows.first().map(|row| row.0);
        *confirm = None;
    }
}

// 来源变更会先清空单卡覆盖，历史图标片段不能证明当前有效图标。
fn foldable(row: &Review, key: &str, raw: &str) -> bool {
    safe_equal(
        key,
        row.values.get(key).map(String::as_str),
        raw,
        row.unavailable.contains(key),
    ) && row.can_resolve
}
fn safe_equal(key: &str, local: Option<&str>, raw: &str, blocked: bool) -> bool {
    !blocked
        && key != "item.source_icon"
        && local == Some(raw)
        && serde_json::from_str::<serde_json::Value>(raw).is_ok()
}
fn default_same(row: &Review, picks: &mut BTreeMap<String, Choice>) {
    for (key, raw) in &row.fields {
        if foldable(row, key, raw) {
            picks.entry(key.clone()).or_insert(Choice::Local);
        }
    }
}
fn complete(fields: &[(String, String)], picks: &BTreeMap<String, Choice>) -> bool {
    fields.len() == picks.len()
        && fields.iter().all(|(k, _)| picks.contains_key(k))
        && !(picks.get("item.source") == Some(&Choice::Received)
            && picks
                .get("item.source_icon")
                .is_some_and(|v| *v != Choice::Received))
}
fn choice_key(choice: Choice) -> &'static str {
    match choice {
        Choice::Local => "settings.sync.keep_local",
        Choice::Received => "settings.sync.v2_review.received",
        Choice::InheritIcon => "settings.sync.v2_review.inherit_icon",
        Choice::ClearIcon => "settings.sync.v2_review.clear_icon",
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
                        .unwrap_or(language)
                        .to_owned(),
                    None => t(lang, "preview.code_unknown").into(),
                };
            }
            _ => {}
        }
    }
    if key == "item.source_icon" {
        let is_icon = serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .is_some_and(|value| value["icon"].is_string());
        return t(
            lang,
            if is_icon {
                "settings.sync.v2_review.icon_received"
            } else {
                "settings.sync.v2_review.icon_empty"
            },
        )
        .into();
    }
    fn display(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::Null => "∅".into(),
            serde_json::Value::String(s) if s.is_empty() => "“”".into(),
            serde_json::Value::String(s) => clip_store::privacy::display(s).into_owned(),
            serde_json::Value::Object(m) => m
                .iter()
                .map(|(k, v)| format!("{k}  {}", display(v)))
                .collect::<Vec<_>>()
                .join("\n"),
            serde_json::Value::Array(a) => a.iter().map(display).collect::<Vec<_>>().join(" · "),
            _ => v.to_string(),
        }
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        if key == "item.favorite" {
            return match v["pinned"].as_i64() {
                Some(1) => "★",
                Some(0) => "☆",
                _ => "—",
            }
            .into();
        }
        let part = match key {
            "item.core" => "text",
            "item.source" => "name",
            "item.category" => "category_uid",
            "note.body" => "body",
            "top.body" => "topped_at",
            _ => "",
        };
        if let Some(value) = v.get(part) {
            return display(value);
        }
    }
    serde_json::from_str(raw)
        .map(|v| display(&v))
        .unwrap_or_else(|_| "—".into())
        .chars()
        .take(2048)
        .collect()
}

fn short_uid<'a>(uid: &'a str, others: impl Iterator<Item = &'a str>) -> &'a str {
    let len = others
        .filter(|v| *v != uid)
        .map(|v| {
            uid.chars()
                .rev()
                .zip(v.chars().rev())
                .take_while(|(a, b)| a == b)
                .count()
                + 1
        })
        .max()
        .unwrap_or(0)
        .max(10);
    &uid[uid.char_indices().rev().nth(len - 1).map_or(0, |(i, _)| i)..]
}
#[cfg(test)]
mod tests {
    use super::{BTreeMap, Choice, choice_key, complete, safe_equal, select_visible};
    #[test]
    fn mixed_fields_and_icon_dependency() {
        let fields = vec![
            ("item.favorite".into(), "0".into()),
            ("item.core".into(), "1".into()),
        ];
        assert!(safe_equal("item.favorite", Some("0"), "0", false));
        assert!(!safe_equal("item.core", Some("0"), "1", false));
        assert!(!safe_equal("item.core", None, "1", false));
        assert!(!safe_equal("item.category", Some("1"), "1", true));
        let mut picks = BTreeMap::from([("item.favorite".into(), Choice::Local)]);
        assert!(!complete(&fields, &picks));
        picks.insert("item.core".into(), Choice::Received);
        assert!(complete(&fields, &picks));
        assert!(!safe_equal("item.source_icon", Some("{}"), "{}", false));
        let fields = vec![
            ("item.source".into(), "{}".into()),
            ("item.source_icon".into(), "{}".into()),
        ];
        for choice in [
            Choice::Local,
            Choice::InheritIcon,
            Choice::ClearIcon,
            Choice::Received,
        ] {
            let mut picks = BTreeMap::from([
                ("item.source".into(), Choice::Received),
                ("item.source_icon".into(), choice),
            ]);
            assert_eq!(complete(&fields, &picks), choice == Choice::Received);
            picks.insert("item.source".into(), Choice::Local);
            assert!(complete(&fields, &picks));
        }
        assert_ne!(
            choice_key(Choice::InheritIcon),
            choice_key(Choice::Received)
        );
        assert_ne!(choice_key(Choice::ClearIcon), choice_key(Choice::Received));
    }
    #[test]
    fn changing_filter_drops_hidden_confirmation() {
        let mut selected = Some(2);
        let mut confirm = Some(());
        select_visible(
            &mut selected,
            &mut confirm,
            &[(1, String::new(), String::new())],
        );
        assert_eq!((selected, confirm), (Some(1), None));
    }
    #[test]
    fn no_match_has_no_target() {
        let mut selected = Some(0);
        let mut confirm = Some(());
        select_visible(&mut selected, &mut confirm, &[]);
        assert_eq!((selected, confirm), (None, None));
    }
    #[test]
    fn suffix_collision() {
        let ids = ["aaa0abcdefghij", "aaa1abcdefghij", "短号"];
        assert_eq!(super::short_uid(ids[0], ids.into_iter()), "0abcdefghij");
        assert_eq!(super::short_uid(ids[2], ids.into_iter()), "短号");
    }
}

fn first_difference(a: &str, b: &str) -> usize {
    a.split('\n')
        .zip(b.split('\n'))
        .take_while(|(x, y)| x == y)
        .count()
}
fn context_lines(s: &str, line: usize) -> String {
    let start = line.saturating_sub(1);
    s.split('\n')
        .enumerate()
        .skip(start)
        .take(line + 2 - start)
        .map(|(i, v)| format!("{}  {v}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}
