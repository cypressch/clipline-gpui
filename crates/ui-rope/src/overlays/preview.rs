//! 绳窗预览入口。
use crate::*;
use ui_overlay::preview::{body::PreviewPaper, window};

impl LineView {
    pub(crate) fn preview_card(&mut self, id: u64, cx: &mut Context<Self>) {
        self.open_preview(id, cx);
    }

    /// 从绳窗打开指定卡片的预览。
    pub fn open_preview(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter().find(|item| item.id == id).cloned() else { return };
        if self.status_filter.active() || clip_store::item_file_invalid(&item) { return; }
        self.close_paper(cx);
        if self.paper.is_some(){return}
        self.drag_origin = None;
        if item.kind == clip_core::model::Kind::Image {
            if let Some(target) = crate::hooks::preview::Target::of_item(&item) {
                crate::hooks::preview::open(target, cx);
            }
            return;
        }
        crate::hooks::preview::close();
        let category = item.category_id.and_then(|id| self.categories.iter().find(|cat| cat.id == id))
            .map(|cat| (cat.name.chars().take(8).collect(), crate::category::color_of(cat.color)));
        // 开窗时读取一次主记录更新时间，拖边重绘只读快照。
        let updated_at = clip_store::db::with(|db| db.item_updated_at(id).ok()).flatten();
        let rope = cx.entity().downgrade();
        let width=if item.kind==clip_core::model::Kind::File {if item.files.len()==1{520.}else{760.}}else{720.};
        let edit=rope.clone();
        let mut paper = PreviewPaper::new(item, category, updated_at, move |id, cx| {
            let _ = rope.update(cx, |view, cx| view.record_card_copy(&[id], cx));
        });
        paper.on_edit=Some(Box::new(move|id,cx|{let _=edit.update(cx,|view,cx|view.open_editor(id,cx));}));
        if cfg!(debug_assertions) && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some()
            && let Some(lines) = paper.json_line_count()
        {
            eprintln!("PAPER_JSON_PREVIEW={lines}");
        }
        if let Some((handle, view)) = window::open((width, 520.), cx, |_, _| paper) {
            self.paper = Some(super::PaperWindow::new(handle, view, true));
        }
        cx.notify();
    }
}
