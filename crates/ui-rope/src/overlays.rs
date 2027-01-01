//! 绳窗浮层和独立纸窗入口。

mod category_panel;
mod editor;
mod editor_json;
mod preview;

use super::*;

use gpui_kit::base::Root;
use ui_overlay::preview::window::{Paper, Shell};

pub(super) struct PaperWindow {
    handle: WindowHandle<Root>,
    close: Box<dyn Fn(&mut App)->bool>,
    pub(super) preview: bool,
}

impl PaperWindow {
    fn new<P: Paper>(handle: WindowHandle<Root>, view: Entity<Shell<P>>, preview: bool) -> Self {
        let view = view.downgrade();
        Self { handle, preview, close: Box::new(move |cx| {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |shell, cx| {
                    if !preview && !shell.paper.escape(cx){return false}
                    shell.close(window,cx);true
                }).unwrap_or(true)
            }).unwrap_or(true)
        }) }
    }

    pub(super) fn alive(&self, cx: &mut App) -> bool {
        self.handle.update(cx, |_, _, _| ()).is_ok()
    }
}

impl LineView {
    pub(crate) fn close_paper(&mut self, cx: &mut Context<Self>) {
        if let Some(paper) = self.paper.take() && !(paper.close)(cx) { self.paper=Some(paper); }
    }
}
