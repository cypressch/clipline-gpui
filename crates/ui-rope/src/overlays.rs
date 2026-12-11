//! 浮层绘制顺序与共享图片缓存入口。

mod category_panel;
mod editor;
mod preview;

use super::*;

impl LineView {
    /// 渲染编辑 / 预览浮层；没有打开时返回空列表。
    pub(super) fn render_overlays(
        &mut self,
        lang: ui_kit::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        // 编辑浮层（稿纸卡）：双击文字卡 / 右键「编辑内容」后出现。
        if let Some(paper) = self.render_editor(lang, palette, width, height, cx) {
            out.push(paper);
        }
        self.render_preview_overlay(lang, palette, width, height, window, cx, &mut out);

        out.into_iter()
            .map(|element| element.into_any_element())
            .collect()
    }
}
