//! 横竖绳窗共用的 WebDAV 挂签与本机快照。

use super::*;
use ::sync::sync_worker::{DavRows, Transfer};
use gpui_kit::base::{Scrollbar, ScrollbarMode};

#[derive(Default)]
pub(crate) struct DavPanels {
    outgoing: DavRows,
    incoming: DavRows,
    incoming_revision: Option<u64>,
    read_through: u64,
    pub(super) open: Option<Transfer>,
    pub(crate) over_panel: bool,
    over_button: bool,
    pub(crate) pocket_count: usize,
    scroll: ScrollHandle,
    close: Option<Task<()>>,
    sampled: Option<Instant>,
    loading: bool,
}

impl Drop for DavPanels {
    fn drop(&mut self) {
        clip_win::global_click::set_rope_panel_wheel(false);
    }
}

impl DavPanels {
    fn set_panel_hit(&mut self, over: bool) {
        self.over_panel = over;
        clip_win::global_click::set_rope_panel_wheel(over);
    }

    pub(super) fn rows(&self, direction: Transfer) -> &DavRows {
        if direction == Transfer::Push { &self.outgoing } else { &self.incoming }
    }

    pub(crate) fn scroll_by(&self, delta: f32) -> bool {
        if !self.over_panel { return false; }
        let handle = &self.scroll;
        let y = (handle.offset().y + px(delta)).clamp(-handle.max_offset().y, px(0.));
        handle.set_offset(point(px(0.), y));
        true
    }
}

pub(crate) fn count_badge(count: usize, p: Palette) -> Div {
    div().absolute().top(px(-4.)).right(px(-4.)).h(px(14.)).min_w(px(14.))
        .px(px(3.)).rounded_full().border_1().border_color(p.card)
        .bg(p.accent).text_color(rgb(0xFFFFFF)).text_size(px(9.))
        .flex().items_center().justify_center()
        .child(if count > 99 { "99+".into() } else { count.to_string() })
}

impl LineView {
    fn mark_dav_pull_read(&mut self, cx: &mut Context<Self>) {
        if let Some(revision) = self.dav_panels.incoming_revision.take() {
            ::sync::sync_worker::dismiss_dav_pull(revision);
            self.dav_panels.read_through = revision;
            self.dav_panels.incoming = DavRows::default();
            self.close_dav_panel();
            self.invalidate_dav_panels(cx);
            cx.notify();
        }
    }

    pub(crate) fn invalidate_dav_panels(&mut self, cx: &mut Context<Self>) {
        self.dav_panels.sampled = None;
        self.refresh_dav_panels(cx);
    }

    pub(super) fn close_dav_panel(&mut self) {
        self.dav_panels.open = None;
        self.dav_panels.over_button = false;
        self.dav_panels.close = None;
        self.dav_panels.set_panel_hit(false);
    }

    pub(crate) fn refresh_dav_panels(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.dav_panels;
        let enabled = app_state::read(cx).settings.sync.webdav_available;
        if !clip_win::win_frame::rope_intent_shown() || !enabled {
            state.open = None;
            state.set_panel_hit(false);
        }
        if !clip_win::win_frame::rope_intent_shown() {
            state.sampled = None;
            self.status_filter.close_menu();
            return;
        }
        if state.loading || state.sampled.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
            return;
        }
        state.sampled = Some(Instant::now());
        state.loading = true;
        let show_deleted = self.status_filter.show_deleted();
        let status_generation = self.status_filter.sample_generation;
        cx.spawn(async move |view, cx| {
            let ((outgoing, mut incoming, mut revision), invalid, deleted_count, deleted) = cx.background_executor().spawn(async move {
                let rows = if enabled { ::sync::sync_worker::dav_panel_rows() } else { Default::default() };
                let (deleted_count, deleted) = clip_store::db::with(|db| {
                    let rows = if show_deleted { db.trash_cards().ok() } else { None };
                    (db.trash_count().unwrap_or(0), rows)
                }).unwrap_or_default();
                (rows, Self::invalid_status_cards(), deleted_count, deleted)
            }).await;
            let _ = view.update(cx, |view, cx| {
                let pockets = invalid.len() + deleted_count;
                let latest_status = view.status_filter.sample_generation == status_generation;
                let status_changed = latest_status && view.status_filter.update_sample(invalid, deleted_count, deleted);
                let state = &mut view.dav_panels;
                state.loading = false;
                if revision.is_some_and(|revision| revision <= state.read_through) {
                    incoming = DavRows::default();
                    revision = None;
                }
                if status_changed || state.outgoing != outgoing || state.incoming != incoming || state.incoming_revision != revision || (latest_status && state.pocket_count != pockets) {
                    state.outgoing = outgoing;
                    state.incoming = incoming;
                    state.incoming_revision = revision;
                    if latest_status {
                        state.pocket_count = pockets;
                    }
                    if state.open.is_some_and(|direction| state.rows(direction).count == 0) {
                        state.open = None;
                        state.set_panel_hit(false);
                    }
                    cx.notify();
                }
                if !latest_status {
                    view.invalidate_dav_panels(cx);
                }
            });
        }).detach();
    }

    pub(super) fn dav_panel_hover(&mut self, direction: Transfer, over: bool, panel: bool, cx: &mut Context<Self>) {
        if self.dav_transfer_progress.is_some() { return; }
        let state = &mut self.dav_panels;
        if over {
            if !app_state::read(cx).settings.sync.webdav_available || state.rows(direction).count == 0 {
                return;
            }
            state.close = None;
            if state.open != Some(direction) {
                state.scroll = ScrollHandle::new();
                state.open = Some(direction);
                state.over_button = false;
                state.set_panel_hit(false);
            }
            if panel { state.set_panel_hit(true); } else { state.over_button = true; }
        } else if state.open == Some(direction) {
            if panel { state.set_panel_hit(false); } else { state.over_button = false; }
            if state.over_panel || state.over_button { return; }
            // 纸签和纸片之间留出夹头，经过空隙时保持悬浮。
            state.close = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_millis(180)).await;
                let _ = view.update(cx, |view, cx| {
                    if view.dav_panels.open == Some(direction) {
                        view.dav_panels.open = None;
                        view.dav_panels.set_panel_hit(false);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    pub(super) fn dav_panel(
        &self, direction: Transfer, vertical: bool, title: &'static str,
        lang: Lang, p: Palette, cx: &Context<Self>,
    ) -> Stateful<Div> {
        let rows = self.dav_panels.rows(direction);
        let scroll = &self.dav_panels.scroll;
        let mut list = div().id("dav-transfer-rows").max_h(px(180.))
            .track_scroll(scroll).overflow_y_scroll().px(px(8.)).pr(px(14.)).pb(px(4.));
        for row in &rows.rows {
            let title = row.preview.clone().unwrap_or_else(|| row.uid.chars().take(24).collect());
            let entry = div().py(px(5.)).flex().flex_col()
                .border_b_1().border_color(ui_kit::theme::with_alpha(p.rope, 80))
                .child(div().relative().pl(px(16.)).min_w_0().truncate().font_weight(FontWeight::SEMIBOLD)
                    .child(div().absolute().left(px(3.)).top(px(5.)).size(px(5.)).rounded_full().bg(p.peg_bottom))
                    .children((!row.changes.is_empty()).then(|| div().absolute().left(px(5.)).top(px(10.))
                        .bottom_0().w(px(1.)).bg(thread_color(p))))
                    .child(title));
            let mut branches = Vec::new();
            let mut device = None;
            for change in &row.changes {
                if change.device.as_deref() != device {
                    device = change.device.as_deref();
                    if let Some(device) = device {
                        let id = device.as_bytes().chunks(32)
                            .filter_map(|chunk| std::str::from_utf8(chunk).ok())
                            .collect::<Vec<_>>().join("\n");
                        branches.push(div().text_size(px(10.)).text_color(p.ink_soft)
                            .child(format!("{} {id}", t(lang, "rope.cloud.device_id"))));
                    }
                }
                let (action, color) = match change.action.as_str() {
                    "add" => ("rope.cloud.change_add", p.peg_top),
                    "delete" => ("rope.cloud.change_delete", p.accent),
                    _ => ("rope.cloud.change_edit", p.rope),
                };
                branches.push(div().flex().items_center().gap(px(6.))
                    .child(div().flex_none().px(px(4.)).rounded(rs(3.))
                        .bg(ui_kit::theme::with_alpha(color, 75))
                        .text_size(px(10.)).child(t(lang, action)))
                    .child(div().min_w_0().truncate().child(t(lang, field_label(&change.field)))));
            }
            let count = branches.len();
            list = list.child(entry.children(branches.into_iter().enumerate().map(|(index, branch)| {
                threaded_row(branch, index + 1 == count, p)
            })));
        }
        if rows.count > rows.rows.len() {
            list = list.child(div().py_1().text_color(p.ink_soft)
                .child(t(lang, "rope.cloud.more").replace("{count}", &(rows.count - rows.rows.len()).to_string())));
        }
        div().id("dav-transfer-panel").absolute().top_full().mt(px(4.)).w(px(272.))
            .when(vertical, |panel| panel.right_0())
            .when(!vertical, |panel| panel.left_0())
            .bg(p.card).border_1().border_color(p.rope).rounded(rs(10.)).shadow_md()
            .text_size(px(11.)).text_color(p.ink).block_mouse_except_scroll()
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.dav_panel_hover(direction, *over, true, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().absolute().left(px(12.)).top(px(-4.)).w(px(12.)).h(px(8.))
                .rounded(rs(2.)).bg(p.peg_bottom))
            .child(div().px(px(9.)).py(px(5.)).flex().items_center().justify_between()
                .child(t(lang, title))
                .child(div().flex().items_center().gap(px(6.))
                    .child(div().text_color(p.ink_soft).child(rows.count.to_string()))
                    .children((direction == Transfer::Pull && self.dav_panels.incoming_revision.is_some()).then(|| {
                        let label = t(lang, "rope.transfer.mark_read");
                        div().id("rope-dav-mark-read").size(px(22.)).rounded(rs(5.))
                            .flex().items_center().justify_center().cursor_pointer()
                            .border_1().border_color(thread_color(p))
                            .hover(move |button| button.border_color(p.accent))
                            .active(|button| button.opacity(0.75))
                            .child(crate::render::vertical::glyph::icon("check", p.ink))
                            .tooltip(move |_, cx| cx.new(|_| Hint(label.to_owned())).into())
                            .on_click(cx.listener(|view, _, _, cx| view.mark_dav_pull_read(cx)))
                    }))))
            .child(div().relative().child(list)
                .children((rows.rows.iter().map(|row| 1 + row.changes.len()).sum::<usize>() > 6).then(|| Scrollbar::new(scroll)
                    .mode(ScrollbarMode::Always).styles(|s| s.thumb(|s| s.width(px(5.)).bg(p.rope))))))
    }
}

fn thread_color(p: Palette) -> Rgba {
    ui_kit::theme::with_alpha(p.rope, 190)
}

fn threaded_row(content: Div, last: bool, p: Palette) -> Div {
    let thread = thread_color(p);
    div().relative().pl(px(16.)).py(px(2.))
        .child(div().absolute().left(px(5.)).top_0().w(px(1.)).bg(thread)
            .when(last, |line| line.h(px(9.)))
            .when(!last, |line| line.bottom_0()))
        .child(div().absolute().left(px(5.)).top(px(8.)).w(px(7.)).h(px(1.)).bg(thread))
        .child(content)
}

fn field_label(field: &str) -> &'static str {
    match field {
        "item.core" => "settings.sync.v2_review.content",
        "item.code_mark" => "preview.code_mark",
        "item.category" | "category.body" => "rope.vertical.category",
        "item.favorite" => "settings.sync.v2_review.favorite",
        "item.source" => "settings.sync.source_app_name",
        "item.source_icon" => "settings.sync.source_app_icon",
        "note.body" => "rope.cloud.entity_note",
        "top.body" => "rope.cloud.entity_pin",
        "paste.body" => "rope.cloud.entity_paste",
        "image.body" | "asset.body" => "rope.cloud.entity_image",
        "setting.body" => "rope.dock.settings_tab",
        _ => "rope.cloud.entity_other",
    }
}
