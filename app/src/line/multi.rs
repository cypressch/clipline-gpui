use super::*;
use crate::shell::i18n::{Lang, t};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Copy,
    Paste,
    Category,
    Delete,
    Clear,
}

pub(super) const ACTIONS: [(Action, &str, &str); 5] = [
    (Action::Copy, "⧉", "merge_copy"),
    (Action::Paste, "⇩", "merge_paste"),
    (Action::Category, "◈", "merge_category"),
    (Action::Delete, "✕", "merge_delete"),
    (Action::Clear, "⊘", "merge_clear"),
];

pub(super) struct Hint(pub String);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(rs(6.))
            .bg(rgb(0x32302E))
            .text_color(rgb(0xFFFFFF))
            .text_size(px(11.))
            .child(self.0.clone())
    }
}

impl LineView {
    pub(super) fn select_card(&mut self, id: u64, shift: bool) {
        if shift {
            let position = |id| self.visible_ids.iter().position(|&visible| visible == id);
            if let Some((a, b)) = self.selection_anchor.and_then(position).zip(position(id)) {
                self.selected
                    .extend(self.visible_ids[a.min(b)..=a.max(b)].iter().copied());
                return;
            }
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
        self.selection_anchor = Some(id);
    }

    pub(super) fn run_multi(&mut self, action: Action, at: Point<Pixels>, cx: &mut Context<Self>) {
        let mut ids: Vec<_> = self
            .visible_ids
            .iter()
            .filter(|id| self.selected.contains(id))
            .copied()
            .collect();
        let visible: HashSet<_> = ids.iter().copied().collect();
        ids.extend(
            self.items
                .iter()
                .filter(|item| self.selected.contains(&item.id) && !visible.contains(&item.id))
                .map(|item| item.id),
        );
        if ids.is_empty() {
            crate::notify::notice(crate::notify::Class::Result, "merge_need_select", "");
            return;
        }
        match action {
            Action::Copy | Action::Paste => {
                let target = clipboard::summon_target();
                clipboard::submit_selection(ids, action == Action::Paste, target);
            }
            Action::Category => {
                self.open_cat_pick(ids[0], at, cx);
                self.batch_category = Some(ids);
            }
            Action::Delete => {
                clipboard::remove_items(&ids);
                crate::notify::count(crate::notify::Class::Result, "nt_deleted", ids.len());
                self.items.retain(|item| !self.selected.contains(&item.id));
                self.selected.clear();
                self.selection_anchor = None;
            }
            Action::Clear => {
                self.selected.clear();
                self.selection_anchor = None;
            }
        }
        cx.notify();
    }

    pub(super) fn multi_toolbar(
        &self,
        width: Pixels,
        push: Pixels,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let capsule = |label: String, active: bool| {
            div()
                .h(px(24.))
                .px(px(8.))
                .rounded(rs(12.))
                .shadow_sm()
                .flex()
                .items_center()
                .justify_center()
                .bg(if active { palette.accent } else { palette.card })
                .text_color(if active { rgb(0xffffff) } else { palette.ink })
                .text_size(px(11.))
                .child(label)
        };
        let swallow = || cx.listener(|view, _, _, _| view.swallow_blank = true);
        // 第二排保持左对齐；首排整组随置顶胶囊让位。
        let layer = div()
            .absolute()
            .left(px(12.))
            .top(px(14.))
            .right_0()
            .h(px(0.));
        let mut controls = div()
            .absolute()
            .left(push)
            .top_0()
            .flex()
            .gap(px(4.))
            .child(
                capsule(
                    format!(
                        "{} {}",
                        if self.multi { "✓" } else { "□" },
                        t(lang, "multi")
                    ),
                    self.multi,
                )
                .id("multi-mode")
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, swallow())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.multi = !view.multi;
                    if !view.multi {
                        view.selected.clear();
                        view.selection_anchor = None;
                    }
                    view.pending_copy.clear();
                    cx.notify();
                })),
            );
        if !self.multi {
            return layer.child(controls);
        }
        controls = controls.child(
            capsule(
                t(
                    lang,
                    if self.multi_expanded {
                        "multi_collapse"
                    } else {
                        "multi_expand"
                    },
                )
                .to_string(),
                false,
            )
            .id("multi-expand")
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, swallow())
            .on_click(cx.listener(|view, _, _, cx| {
                view.multi_expanded = !view.multi_expanded;
                cx.notify();
            })),
        );
        let hidden = self.selected.len().saturating_sub(
            self.visible_ids
                .iter()
                .filter(|id| self.selected.contains(id))
                .count(),
        );
        let count = format!(
            "✓ {}{}",
            self.selected.len(),
            if hidden > 0 { " ·" } else { "" }
        );
        let hidden_label = t(lang, "multi_hidden").replace("{n}", &hidden.to_string());
        let ticket = capsule(count, false)
            .id("multi-count")
            .tooltip(move |_, cx| cx.new(|_| Hint(hidden_label.clone())).into());
        let mut row = div()
            .absolute()
            .top(px(32.))
            .left_0()
            .flex()
            .gap(px(6.))
            .child(ticket);
        if self.multi_expanded {
            row = row.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgba(0xAC9E9D99)),
            );
            for (action, glyph, key) in ACTIONS {
                let label = t(lang, key);
                row = row.child(
                    capsule(
                        if width >= px(1460.) {
                            label.into()
                        } else {
                            glyph.into()
                        },
                        false,
                    )
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(relative(0.5))
                            .w(px(3.))
                            .h(px(6.))
                            .rounded(rs(1.))
                            .bg(rgb(0xC9A981)),
                    )
                    .text_color(if action == Action::Delete {
                        rgb(0xB74C44)
                    } else {
                        palette.ink
                    })
                    .opacity(if self.selected.is_empty() { 0.5 } else { 1. })
                    .id(key)
                    .cursor_pointer()
                    .tooltip(move |_, cx| cx.new(|_| Hint(label.into())).into())
                    .on_mouse_down(MouseButton::Left, swallow())
                    .on_click(cx.listener(
                        move |view, event: &ClickEvent, _, cx| {
                            view.run_multi(action, event.position(), cx)
                        },
                    )),
                );
            }
        }
        layer.child(controls).child(row)
    }
}
