//! 横竖绳窗共用的 WebDAV 挂签与本机快照。

use super::*;
use ::sync::sync_worker::{DavRows, Transfer};
use gpui_kit::base::{Scrollbar, ScrollbarMode};

#[derive(Default)]
pub(crate) struct DavPanels {
    outgoing: DavRows,
    incoming: DavRows,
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
    pub(crate) fn refresh_dav_panels(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.dav_panels;
        let enabled = app_state::read(cx).settings.sync.webdav_available;
        if !clip_win::win_frame::rope_intent_shown() || !enabled {
            state.open = None;
            state.set_panel_hit(false);
        }
        if !clip_win::win_frame::rope_intent_shown() {
            state.sampled = None;
            return;
        }
        if state.loading || state.sampled.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
            return;
        }
        state.sampled = Some(Instant::now());
        state.loading = true;
        cx.spawn(async move |view, cx| {
            let ((outgoing, incoming), pockets) = cx.background_executor().spawn(async move {
                let rows = if enabled { ::sync::sync_worker::dav_panel_rows() } else { Default::default() };
                (rows, Self::pocket_count())
            }).await;
            let _ = view.update(cx, |view, cx| {
                let state = &mut view.dav_panels;
                state.loading = false;
                if state.outgoing != outgoing || state.incoming != incoming || state.pocket_count != pockets {
                    state.outgoing = outgoing;
                    state.incoming = incoming;
                    state.pocket_count = pockets;
                    if state.open.is_some_and(|direction| state.rows(direction).count == 0) {
                        state.open = None;
                        state.set_panel_hit(false);
                    }
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(super) fn dav_panel_hover(&mut self, direction: Transfer, over: bool, panel: bool, cx: &mut Context<Self>) {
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
            let key = match row.entity.as_str() {
                "item" => "rope.cloud.entity_card",
                "note" => "rope.cloud.entity_note",
                "top" => "rope.cloud.entity_pin",
                "paste" => "rope.cloud.entity_paste",
                "image" | "asset" => "rope.cloud.entity_image",
                "category" => "rope.vertical.category",
                "setting" => "rope.dock.settings_tab",
                _ => "rope.cloud.entity_other",
            };
            let title = row.preview.clone().unwrap_or_else(|| row.uid.chars().take(24).collect());
            list = list.child(div().h(px(24.)).flex().items_center().gap(px(6.))
                .border_b_1().border_color(ui_kit::theme::with_alpha(p.rope, 80))
                .child(div().flex_none().text_color(if row.deleted { p.accent } else { p.ink_soft })
                    .child(if row.deleted { format!("{} · {}", t(lang, key), t(lang, "rope.cloud.removed")) } else { t(lang, key).into() }))
                .child(div().flex_1().min_w_0().truncate().child(title)));
        }
        if rows.count > rows.rows.len() {
            list = list.child(div().py_1().text_color(p.ink_soft)
                .child(t(lang, "rope.cloud.more").replace("{count}", &(rows.count - rows.rows.len()).to_string())));
        }
        div().id("dav-transfer-panel").absolute().top_full().mt(px(4.)).w(px(254.))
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
            .child(div().px(px(9.)).py(px(5.)).flex().justify_between()
                .child(t(lang, title)).child(div().text_color(p.ink_soft).child(rows.count.to_string())))
            .child(div().relative().child(list)
                .children((rows.rows.len() > 7).then(|| Scrollbar::new(scroll)
                    .mode(ScrollbarMode::Always).styles(|s| s.thumb(|s| s.width(px(5.)).bg(p.rope))))))
    }
}
