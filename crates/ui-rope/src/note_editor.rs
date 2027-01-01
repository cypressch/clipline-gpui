//! 晾衣绳上的备注输入条。

use super::*;
use ui_kit::theme::with_alpha;

/// 备注输入上限：备注是短文本，但不拦人（超了只变色）。
pub(crate) const NOTE_LIMIT: usize = 200;

/// 备注输入条：贴在「被点的那张卡片」下沿（208×34），唯一的输入形态。
///
/// 这里三件事：打开时载入原文、Enter 存盘（`clip_store::history::set_note`）、渲染那条输入条。
/// 常驻展示由 `ui_card::note::card_note` 绘制。
impl LineView {
    /// 打开备注输入条（已有备注就带出来）。
    pub(crate) fn open_note(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.items.iter().find(|item| item.id == id)
            .and_then(|item| item.note.clone()).unwrap_or_default();
        if clip_store::privacy::display(&body) != body { return; }
        self.note_target = Some(id);
        self.note_bounds = None;
        self.note_closing = None;
        self.note_saved = None;
        self.note_original = body.clone();
        // 备注条和别的浮层互斥（菜单 / 预览 / 稿纸同屏会打架）。
        self.menu = None;
        self.close_paper(cx);
        self.note_editor
            .update(cx, |state, cx| state.set_value(body, window, cx));
        // 打开就直接聚焦输入框，省得再点一下（窗口之前会消失是另一处 bug：
        // 票/票根画在卡片外面，按下没报「归我」，根层当空白点击把绳子收了）。
        let handle = self.note_editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 收起备注输入条：留 140ms 淡出，真正清状态交给 `settle_note_anim`。
    pub(crate) fn close_note(&mut self, cx: &mut Context<Self>) {
        if self.note_target.is_none() {
            return;
        }
        self.note_closing = Some(std::time::Instant::now());
        self.note_bounds = None;
        cx.notify();
    }

    /// 保存备注：写库 + 刷新内存里那张卡，然后收起输入条。
    pub(crate) fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.note_target else {
            return;
        };
        let body = self.note_editor.read(cx).value().to_string();
        // 备注是短文本：超上限直接截断，不弹错。
        let body: String = body.chars().take(NOTE_LIMIT).collect();
        let body = body.trim().to_string();
        // set_note 内部会写库 + 同步内存列表（空内容 = 删备注），这里只补一次重绘。
        clip_store::history::set_note(id, &body);
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.note = if body.is_empty() { None } else { Some(body) };
        }
        self.refresh_search(cx);
        self.note_saved = Some(std::time::Instant::now());
        self.close_note(cx);
    }

    /// 关闭动画走完就把状态清干净（每次渲染调一次，返回是否还要再来一帧）。
    pub(crate) fn settle_note_anim(&mut self) -> bool {
        let Some(start) = self.note_closing else {
            return false;
        };
        if start.elapsed().as_millis() >= 140 {
            self.note_closing = None;
            self.note_target = None;
            false
        } else {
            true
        }
    }

    /// 备注输入条（没打开、也不在关闭动画里时返回 None）。
    pub(super) fn render_note(
        &mut self,
        lang: ui_kit::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // 关闭动画期间 target 已经清掉了，靠 note_closing 记住「最后一帧画谁」。
        // 关闭动画期间 target 还要留着（要画最后一帧），由 settle_note_anim 清。
        let closing = self.note_closing.is_some();
        let Some(id) = self.note_target else {
            return None;
        };
        let alpha = if closing {
            let t = (self
                .note_closing
                .map(|start| start.elapsed().as_secs_f32())
                .unwrap_or(0.)
                / 0.14)
                .clamp(0., 1.);
            1. - t
        } else {
            1.
        };
        // 锚点：被点的那张卡。卡片还没量到 bounds（第一帧）就先不画。
        let Some(bounds) = self.card_bounds.get(&id).copied() else {
            return None;
        };
        const BAR_W: f32 = 208.;
        const BAR_H: f32 = 34.;
        const GAP: f32 = 8.;
        let card_left = bounds.origin.x.as_f32();
        let card_top = bounds.origin.y.as_f32();
        let card_bottom = card_top + bounds.size.height.as_f32();
        // 用当前卡宽居中，缩放后仍贴住被点的卡片。
        let left = (card_left + (bounds.size.width.as_f32() - BAR_W) / 2.)
            .clamp(8., (width.as_f32() - BAR_W - 8.).max(8.));
        // 下方放不下就翻到卡片上方，不压住底栏。
        let below = card_bottom + GAP;
        let flip = below + BAR_H > height.as_f32() - 45.;
        let top = if flip {
            card_top - GAP - BAR_H - 6.
        } else {
            below
        };
        self.note_bounds = Some(Bounds {
            origin: point(px(left), px(top)),
            size: size(px(BAR_W), px(BAR_H)),
        });
        let value = self.note_editor.read(cx).value().to_string();
        let value_len = value.chars().count();
        let dirty = value != self.note_original;
        let saved = self
            .note_saved
            .map(|start| start.elapsed().as_millis() < 600)
            .unwrap_or(false);
        let accent = palette.accent;
        // 备注条可能覆盖相邻卡片，整条独占命中，子控件仍可正常编辑和点击。
        let bar = div()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .absolute()
            .left(px(left))
            .top(px(top + (1. - alpha) * 8.))
            .w(px(BAR_W))
            .h(px(BAR_H))
            .flex()
            .items_center()
            .gap_1()
            .pl(px(10.))
            .pr(px(6.))
            .bg(rgb(0xFFFDFB))
            .border_1()
            .border_color(with_alpha(accent, 90))
            .rounded_tl(rs(8.))
            .rounded_tr(rs(8.))
            .rounded_bl(rs(8.))
            .rounded_br(rs(8.))
            .shadow_md()
            .opacity(alpha)
            // 左 2px accent：gpui 只能四边同色，用一条竖条代替（上下各留 5）。
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(5.))
                    .bottom(px(5.))
                    .w(px(2.))
                    .bg(accent),
            )
            // 小舌：条在卡片下方时朝上指；翻到上方时朝下。
            .child(
                div()
                    .absolute()
                    .left(px((BAR_W - 10.) / 2.))
                    .top(px(if flip { BAR_H } else { -6. }))
                    .w(px(10.))
                    .h(px(6.))
                    .bg(rgb(0xFFFDFB)),
            )
            .child(
                div().flex_1().min_w(px(0.)).child(
                    Input::new(&self.note_editor)
                        .appearance(false)
                        .bordered(false)
                        .text_size(fs(13.)),
                ),
            )
            .child(
                div()
                    .text_size(fs(10.))
                    .text_color(if saved { accent } else { palette.ink_soft })
                    .child(if saved {
                        ui_kit::i18n::t(lang, "note_saved").to_string()
                    } else {
                        format!("{value_len}")
                    }),
            )
            .child(
                div()
                    .id(ElementId::Name("note-ok".into()))
                    .w(px(20.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rs(10.))
                    .text_size(fs(11.))
                    .text_color(rgb(0xFFFFFF))
                    // 没改动就置灰：原样不变的保存没意义。
                    .bg(if dirty {
                        accent
                    } else {
                        with_alpha(palette.ink_soft, 60)
                    })
                    .cursor_pointer()
                    .child("✓")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        if this.note_target.is_some() {
                            this.save_note(cx);
                        }
                    })),
            )
            .child(
                div()
                    .id(ElementId::Name("note-x".into()))
                    .w(px(20.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rs(10.))
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .cursor_pointer()
                    .hover(|style| style.bg(with_alpha(palette.ink_soft, 24)))
                    .child("✕")
                    .on_click(cx.listener(|this, _, _, cx| { cx.stop_propagation(); this.close_note(cx); })),
            );
        Some(bar.into_any_element())
    }
}
