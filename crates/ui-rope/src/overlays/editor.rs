//! 编辑稿纸的输入、保存与绘制。

use crate::*;
use crate::actions::ease_out;

/// 一条 4-4 虚线：GPUI 没有 dashed 边框，用 4px 小段拼（宽 616 就是 77 段）。
fn dashed_line(width: f32, color: Rgba) -> AnyElement {
    let mut row = div().h(px(1.)).w(px(width)).flex().gap(px(4.));
    for _ in 0..(width / 8.0).floor().max(0.0) as usize {
        row = row.child(div().w(px(4.)).h(px(1.)).bg(color));
    }
    row.into_any_element()
}

impl LineView {
    /// 打开编辑浮层（稿纸卡），正文由数据层取全文。
    ///
    /// 卡片列表里只剩 preview 摘要（≤160 字），所以三个入口（双击 / 右键「编辑内容」/
    /// 悬停左下 ✎）都得先回数据层拿全文；拿不到（已被淘汰/替换）才回退到摘要，
    /// 不能直接把空串塞进编辑器——那就是「点 ✎ 打开是空的」那个 bug。
    pub(crate) fn begin_edit_full(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let full = clip_store::history::full_text(id).unwrap_or_else(|| {
            self.items
                .iter()
                .find(|item| item.id == id)
                .map(|item| item.text.clone())
                .unwrap_or_default()
        });
        self.begin_edit(id, &full, window, cx);
    }

    /// 打开编辑浮层（稿纸卡），并把卡片内容放进编辑器。
    fn begin_edit(&mut self, id: u64, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // 预览和编辑互斥：这里直接清掉，不留淡出残影盖在稿纸上。
        self.preview = None;
        self.preview_at = None;
        self.preview_closing = None;
        self.preview_bounds = None;
        self.editing = Some(id);
        self.editor_at = Some(Instant::now());
        self.editor_closing = None;
        self.editor_saved = None;
        self.editor_esc_warn = None;
        // 双击进编辑：把第一下点击挂起的复制取消掉。
        self.pending_copy.remove(&id);
        // 双击/点 ✎ 时卡片自己也收到了按下（会武装 drag_origin）。进了编辑页面键就
        // 交回稿纸，这个残留必须清掉：在稿纸里按住左键框选文字时鼠标一移 > 6px 就会
        // 被拖出逻辑接手，启动 OLE 模态拖拽 → 卡死闪退。
        self.drag_origin = None;
        let text = text.to_string();
        // 「未保存」判断与保存对比都拿这份全文，列表里的摘要不能用。
        self.editing_original = text.clone();
        self.editor
            .update(cx, |state, cx| state.set_value(text, window, cx));
        // 打开后直接聚焦输入框，省得用户再点一下。
        let handle = self.editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// 编辑器里的当前文本。
    fn editor_value(&self, cx: &Context<Self>) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// 编辑器内容与原文是否不同（决定「保存」亮不亮、Esc 要不要二次确认）。
    pub(crate) fn editor_dirty(&self, cx: &Context<Self>) -> bool {
        // 没在编辑就没有「未保存」这回事。
        if self.editing.is_none() {
            return false;
        }
        self.editor.read(cx).value().as_ref() != self.editing_original
    }

    /// 保存编辑结果：先写 SQLite，再刷新绳上的摘要；稿纸短暂显示「已保存」。
    ///
    /// 没改动、或字数超限时不做事（此时按钮本来就是灰的，防止快捷键也能穿过去）。
    pub(crate) fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing else {
            return;
        };
        let text = self.editor_value(cx);
        if text.chars().count() > EDIT_LIMIT {
            return;
        }
        if text == self.editing_original {
            return;
        }
        // 落库 + 摘要回填都交给 clipboard（内存里不留全文）。
        let Some(updated) = clip_win::update_text(id, &text) else {
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "app.save_failed", "");
            return;
        };
        if let Some(card) = self.items.iter_mut().find(|card| card.id == id) {
            card.text = updated.text;
            card.content_hash = updated.content_hash;
        }
        let query = self.search.read(cx).value();
        if !query.trim().is_empty() {
            self.refresh_search(cx);
        }
        self.editing_original = text;
        self.editor_saved = Some(Instant::now());
        // 绳上那张卡也要有反馈：稿纸盖住正中几张时靠稿纸下沉（见 overlays），
        // 卡片露出来的时候靠这一下横移。
        self.start_single_jolt(id, cx);
        // 600ms 后把「已保存 ✓」换回常态（上扬 2px 的动画只跑前 120ms）。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.editor_saved.is_some() {
                    view.editor_saved = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 关闭编辑浮层：留 90ms 上抬淡出，真正清状态交给 settle_editor_anim。
    pub(crate) fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_none() || self.editor_closing.is_some() {
            return;
        }
        self.editor_closing = Some(Instant::now());
        cx.notify();
    }

    /// 编辑浮层动画收尾：关闭满 90ms 就清掉状态；返回是否还要继续画帧。
    pub(crate) fn settle_editor_anim(&mut self) -> bool {
        let mut active = false;
        if let Some(start) = self.editor_at {
            if start.elapsed().as_secs_f32() >= 0.12 {
                self.editor_at = None;
            } else {
                active = true;
            }
        }
        if let Some(start) = self.editor_closing {
            if start.elapsed().as_secs_f32() >= 0.09 {
                self.editor_closing = None;
                self.editing = None;
                self.editor_bounds = None;
                self.editor_esc_warn = None;
                self.editor_saved = None;
            } else {
                active = true;
            }
        }
        // 保存成功后的下沉回落跑 160ms（设计稿：「上扬 2px」换成「下沉 3px 回落」）。
        if let Some(start) = self.editor_saved {
            if start.elapsed().as_secs_f32() < 0.16 {
                active = true;
            }
        }
        active
    }

    /// 渲染「编辑内容」稿纸卡：640×300 居中，横格 + 红边线 + 上下两条虚线缝边。
    ///
    /// 稿：design/clipline-rope/edit.html。纸感三件套＝横格、红边线、两条虚线缝边，
    /// 左上角留空、不放任何装饰件。横格间距取 Textarea 的**实测行高**，不靠拍数。
    pub(super) fn render_editor(
        &mut self,
        lang: ui_kit::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = self.editing?;
        let item = self.items.iter().find(|item| item.id == id)?.clone();
        // 「减少动效」时下沉得更轻（设计稿：普通 3px / reduced 2px）。
        let reduced_motion = app_state::read(cx).settings.reduced_motion;
        // 纸面尺寸与位置（稿里 920 窗口 → left 140 / top 63）。
        const PAPER_W: f32 = 640.0;
        const PAPER_H: f32 = 300.0;
        let left = ((width.as_f32() - PAPER_W) / 2.0).max(8.0);
        let top = ((height.as_f32() - PAPER_H) / 2.0).max(8.0);
        // editor_bounds 必须与纸同尺寸：点纸外关闭靠它判断。
        self.editor_bounds = Some(Bounds {
            origin: point(px(left), px(top)),
            size: size(px(PAPER_W), px(PAPER_H)),
        });

        // 开合：出现落 8px / 120ms + 90ms 淡入；关闭上抬 6px / 90ms；
        // 保存成功则是「按下去记住」：整体下沉（普通 3px / 减少动效 2px）再 ease-out 回落到 0，160ms。
        // 为什么不是上扬：稿纸整张盖住正中三张卡，上扬在那个位置读作「页面被顶起来」；
        // 下沉回落是「捏一下」里唯一 100% 可见的那一层。
        let (dy, alpha) = match self.editor_closing {
            Some(start) => {
                let p = (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0);
                (-6.0 * p, 1.0 - p)
            }
            None => {
                let t = self
                    .editor_at
                    .map(|start| start.elapsed().as_secs_f32())
                    .unwrap_or(1.0);
                let rise = ease_out(t / 0.12);
                let sink_depth = if reduced_motion { 2.0 } else { 3.0 };
                let sink = self
                    .editor_saved
                    .map(|start| {
                        let p = (start.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
                        // 正数 = 往下沉，随 ease-out 回落到 0。
                        sink_depth * (1.0 - ease_out(p))
                    })
                    .unwrap_or(0.0);
                (-8.0 * (1.0 - rise) + sink, (t / 0.09).clamp(0.0, 1.0))
            }
        };

        // 正文状态：字数、超限、是否有改动；横格间距取实测行高（首帧布局前回落到 22）。
        let value = self.editor.read(cx).value().to_string();
        let count = value.chars().count();
        let over = count.saturating_sub(EDIT_LIMIT);
        let dirty = value != self.editing_original;
        let line_height = self.editor.read(cx).line_height().unwrap_or_else(|| fs(22.));
        let step = line_height.as_f32().max(1.0);

        let type_label = match item.kind {
            clip_core::model::Kind::Text => ui_kit::i18n::t(lang, "card.text"),
            clip_core::model::Kind::Link => ui_kit::i18n::t(lang, "rope.menu.link"),
            clip_core::model::Kind::Color => ui_kit::i18n::t(lang, "card.color"),
            clip_core::model::Kind::Image => ui_kit::i18n::t(lang, "rope.menu.image"),
            clip_core::model::Kind::File => ui_kit::i18n::t(lang, "rope.menu.file"),
        };
        // 字数：超限时变红并带「超出 N」；默认灰。
        let count_text = if over == 0 {
            format!("{count} {}", ui_kit::i18n::t(lang, "note.chars"))
        } else {
            format!(
                "{count} {} · {} {over}",
                ui_kit::i18n::t(lang, "note.chars"),
                ui_kit::i18n::t(lang, "note.over_by")
            )
        };
        let count_color = if over == 0 { rgb(0xA79E99) } else { rgb(0xC0352B) };

        // 左下角状态：有 Esc 二次确认提示优先，其次「未保存」。
        let status: Option<&'static str> = if self.editor_esc_warn.is_some() {
            Some(ui_kit::i18n::t(lang, "note.discard_hint"))
        } else if dirty {
            Some(ui_kit::i18n::t(lang, "note.unsaved"))
        } else {
            None
        };

        // 纸面：白纸 + 两层投影；聚焦时再加 2px accent@20 的环（阴影环，不占布局）。
        let mut paper = div()
            .absolute()
            .left(px(left))
            .top(px(top + dy))
            .w(px(PAPER_W))
            .h(px(PAPER_H))
            .opacity(alpha)
            .bg(rgb(0xFFFFFF))
            .rounded_tl(rs(12.))
            .rounded_tr(rs(12.))
            .rounded_bl(rs(12.))
            .rounded_br(rs(12.))
            .shadow(vec![
                BoxShadow::new(
                    px(0.),
                    px(0.),
                    Hsla::from(ui_kit::theme::with_alpha(palette.accent, 51)),
                )
                .blur_radius(px(0.))
                .spread_radius(px(2.)),
                BoxShadow::new(px(0.), px(12.), Hsla::from(rgba(0x3E342E33))).blur_radius(px(32.)),
                BoxShadow::new(px(0.), px(2.), Hsla::from(rgba(0x3E342E1A))).blur_radius(px(6.)),
            ])
            // 纸面必须挡住背后的卡片：不带 occlude 时 gpui 会把命中列表里纸后面的
            // 卡片一起派发事件——在稿纸上按住左键框选文字会顶到卡片（悬停上浮 6px、
            // 还会武装 drag_origin 启动 OLE 拖出，模态循环直接把程序卡死闪退）。
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, _cx| {
                    this.swallow_blank = true;
                }),
            );

        // ── 头部 h40：类型胶囊 + 字数 + ✕ ──
        let head = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(0.))
            .h(px(40.))
            .flex()
            .items_center()
            .child(
                div()
                    .h(px(20.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .bg(ui_kit::theme::with_alpha(palette.accent, 30))
                    .rounded(rs(10.))
                    .text_size(fs(11.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.accent)
                    .child(type_label),
            )
            .child(
                div()
                    .ml_auto()
                    .mr(px(12.))
                    .text_size(fs(11.))
                    .text_color(count_color)
                    .child(count_text),
            )
            .child(
                div()
                    .id(ElementId::Name("edit-close".into()))
                    .w(px(24.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .text_size(fs(12.))
                    .text_color(rgb(0x6F666B))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0xF4F1EF)))
                    .child("✕")
                    .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))),
            )
            // 头部下沿的缝边虚线（左右各缩 12）。
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(40.))
                    .child(dashed_line(PAPER_W - 24.0, rgb(0xEDE8E4))),
            );
        paper = paper.child(head);

        // ── 正文：横格（间距 = 实测行高）+ 红边线 + Textarea + 底部渐隐 ──
        let rows = (188.0 / step).ceil() as usize;
        let mut rules = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .h(px(188.));
        for index in 0..rows {
            rules = rules.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .top(px(index as f32 * step))
                    .h(px(1.))
                    .bg(rgb(0xF1EBE5)),
            );
        }
        let body = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(52.))
            .h(px(188.))
            .overflow_hidden()
            .child(rules)
            // 稿纸红边线：距纸左 44（正文容器 left 20 + 24）。
            .child(
                div()
                    .absolute()
                    .left(px(24.))
                    .top(px(-4.))
                    .bottom(px(0.))
                    .w(px(1.))
                    .bg(ui_kit::theme::with_alpha(palette.accent, 66)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(32.))
                    .right(px(0.))
                    .top(px(0.))
                    .bottom(px(0.))
                    .child(
                        Textarea::new(&self.editor)
                            .appearance(false)
                            .bordered(false)
                            .text_size(fs(13.))
                            .line_height(rems(1.375))
                            .text_color(palette.ink)
                            .w_full()
                            .h_full(),
                    ),
            )
            // 底部 20px 渐隐：暗示「下面还有」。
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(20.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0xFFFFFF00), 0.),
                        linear_color_stop(rgba(0xFFFFFFFF), 1.),
                    )),
            );
        paper = paper.child(body);

        // ── 底部 h60：状态 + 取消 / 保存 ──
        let mut foot = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .bottom(px(0.))
            .h(px(60.))
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(0.))
                    .child(dashed_line(PAPER_W - 24.0, rgb(0xEDE8E4))),
            );
        if let Some(text) = status {
            foot = foot
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .mr(px(6.))
                        .bg(palette.accent)
                        .rounded(rs(3.)),
                )
                .child(div().text_size(fs(10.5)).text_color(rgb(0xA79E99)).child(text));
        }
        // 取消：ghost 胶囊。
        let cancel = div()
            .id(ElementId::Name("edit-cancel".into()))
            .h(px(30.))
            .px(px(14.))
            .flex()
            .items_center()
            .rounded(rs(15.))
            .text_size(fs(13.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(0x6F666B))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xF4F1EF)))
            .child(ui_kit::i18n::t(lang, "settings.window.cancel"))
            .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)));
        // 保存：三态——已保存（600ms）→ 有改动可点 → 无改动/超限置灰。
        let saved_flash = self.editor_saved.is_some();
        let save_enabled = dirty && over == 0;
        let mut save = div()
            .id(ElementId::Name("edit-save".into()))
            .h(px(30.))
            .px(px(16.))
            .flex()
            .items_center()
            .rounded(rs(15.))
            .text_size(fs(13.));
        if saved_flash {
            save = save
                .bg(ui_kit::theme::with_alpha(palette.accent, 31))
                .text_color(palette.accent)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(ui_kit::i18n::t(lang, "note.saved_ok"));
        } else if save_enabled {
            save = save
                .bg(palette.accent)
                .text_color(rgb(0xFFFFFF))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .child(ui_kit::i18n::t(lang, "settings.window.save"))
                .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx)));
        } else {
            save = save
                .bg(rgb(0xF4F1EF))
                .text_color(rgb(0xA79E99))
                .child(ui_kit::i18n::t(lang, "settings.window.save"));
        }
        foot = foot
            .child(div().flex_1())
            .child(cancel)
            .child(div().w(px(8.)))
            .child(save);
        paper = paper.child(foot);

        Some(paper.into_any_element())
    }
}

/// 编辑内容的字数上限（超过就不允许保存，只改字色不铺红底）。
const EDIT_LIMIT: usize = 20_000;
