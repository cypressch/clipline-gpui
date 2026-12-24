//! 绳窗编辑入口和稿纸正文。
use crate::*;
use clip_core::model::Kind;
use gpui_kit::{component::input::{Editor, EditorState, Textarea, TextareaState}, prelude::FluentBuilder as _};
use ui_overlay::preview::{json, window::{self, Paper, Shell}};
use super::editor_json::{self, Draft};

impl LineView {
    pub(crate) fn begin_edit_full(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(id, cx);
    }

    pub fn open_editor(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(item) = self.items.iter().find(|item| item.id == id) else { return };
        let kind = item.kind;
        let text = clip_store::history::full_text(id).unwrap_or_else(|| item.text.clone());
        if clip_store::privacy::hides(item.sensitive) || clip_store::privacy::display(&text) != text {
            return;
        }
        let is_json = json::recognize(kind, &text).is_some();
        self.close_paper(cx);
        crate::hooks::preview::close();
        self.pending_copy.remove(&id);
        self.drag_origin = None;
        let rope = cx.entity().downgrade();
        if let Some((handle, view)) = window::open((760., 560.), cx, move |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = TextareaState::new(window, cx);
                editor.set_value(text.clone(), window, cx);
                editor
            });
            let focus = editor.read(cx).focus_handle(cx);
            let subscription = cx.subscribe_in(&editor, window, |shell: &mut Shell<EditorPaper>, _, event, _window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } => shell.paper.save(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
            let json = is_json.then(|| {
                let code = cx.new(|cx| {
                    let mut code = EditorState::new(window, cx).language("json").line_number(true).submit_on_enter(true);
                    code.set_highlighter("json", cx);
                    code.set_value(text.clone(), window, cx);
                    code
                });
                let subscription = cx.subscribe_in(&code, window, |shell: &mut Shell<EditorPaper>, _, event, _window, cx| {
                    if !shell.paper.json_active { return; }
                    match event {
                        InputEvent::Change => shell.paper.schedule_validation(cx),
                        InputEvent::PressEnter { shift: false, .. } => shell.paper.save(cx),
                        _ => {}
                    }
                });
                JsonEditor { code, draft: Draft::new(text.clone().into()), _subscription: subscription }
            });
            let fixture = cfg!(debug_assertions) && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some()
                && std::env::var_os("CLIPLINE_PAPER_JSON").is_some_and(|mode| mode == "edit");
            let (focus, json_active) = match (fixture, &json) {
                (true, Some(json)) => {
                    eprintln!("PAPER_JSON_EDITOR=1");
                    (json.code.read(cx).focus_handle(cx), true)
                }
                _ => (focus, false),
            };
            EditorPaper { id, kind, editor, focus, original: text, json, json_active, editor_saved: None, editor_esc_warn: None, rope, _subscription: subscription, font: 13. }
        }) {
            self.paper = Some(super::PaperWindow::new(handle, view, false));
        }
        cx.notify();
    }
}

struct JsonEditor {
    code: Entity<EditorState>,
    draft: Draft,
    _subscription: Subscription,
}

struct EditorPaper {
    id: u64,
    kind: Kind,
    editor: Entity<TextareaState>,
    focus: FocusHandle,
    original: String,
    json: Option<JsonEditor>,
    json_active: bool,
    editor_saved: Option<Instant>,
    editor_esc_warn: Option<Instant>,
    rope: WeakEntity<LineView>,
    _subscription: Subscription,
    font: f32,
}

impl EditorPaper {
    fn active_json(&self) -> Option<&JsonEditor> {
        self.json.as_ref().filter(|_| self.json_active)
    }

    fn value(&self, cx: &App) -> SharedString {
        match self.active_json() {
            Some(json) => json.code.read(cx).value(),
            None => self.editor.read(cx).value(),
        }
    }

    fn switch_tab(&mut self, json_active: bool, window: &mut Window, cx: &mut Context<Shell<Self>>) {
        if self.json_active == json_active || self.json.is_none() { return; }
        let value = self.value(cx);
        self.json_active = json_active;
        let json = self.json.as_mut().unwrap();
        if json_active {
            json.code.update(cx, |code, cx| {
                if code.value() != value { code.set_value(value, window, cx); }
                code.focus_handle(cx).focus(window, cx);
            });
            self.schedule_validation(cx);
        } else {
            json.draft.pending = None;
            self.editor.update(cx, |editor, cx| {
                if editor.value() != value { editor.set_value(value, window, cx); }
                editor.focus_handle(cx).focus(window, cx);
            });
        }
        cx.notify();
    }

    fn schedule_validation(&mut self, cx: &mut Context<Shell<Self>>) {
        let Some(json) = &mut self.json else { return; };
        let text = json.code.read(cx).value();
        // 丢弃上一次计时任务。保存还会比对实际正文，防止旧结果放行新输入。
        if json.draft.checked == text {
            json.draft.pending = None;
        } else {
            let task = cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let _ = shell.update(cx, |shell, cx| {
                    if let Some(json) = &mut shell.paper.json {
                        if json.code.read(cx).value() != text { return; }
                        json.draft = Draft::new(text);
                        cx.notify();
                    }
                });
            });
            self.json.as_mut().unwrap().draft.pending = Some(task);
        }
        cx.notify();
    }

    fn reformat(&mut self, pretty: bool, window: &mut Window, cx: &mut Context<Shell<Self>>) {
        let Some(json) = self.active_json() else { return; };
        let Ok(value) = &json.draft.result else { return; };
        if json.draft.pending.is_some() || json.draft.checked != json.code.read(cx).value() { return; }
        let formatted = json::serialize(value, pretty);
        json.code.update(cx, |code, cx| code.replace_all(formatted, window, cx));
        self.schedule_validation(cx);
    }

    fn save(&mut self, cx: &mut Context<Shell<Self>>) {
        let text = self.value(cx);
        let json = self.active_json().map(|json| &json.draft);
        let Some(updated) = editor_json::save_checked(&text, &self.original, json, EDIT_LIMIT, |text| clip_win::update_text(self.id, text)) else { return; };
        let Some(updated) = updated else {
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "app.save_failed", "");
            return;
        };
        let id = self.id;
        let _ = self.rope.update(cx, move |view, cx| {
            if let Some(card) = view.items.iter_mut().find(|card| card.id == id) {
                card.text = updated.text;
                card.content_hash = updated.content_hash;
            }
            if !view.search.read(cx).value().trim().is_empty() { view.refresh_search(cx); }
            view.start_single_jolt(id, cx);
            cx.notify();
        });
        self.original = text.to_string();
        let at = Instant::now();
        self.editor_saved = Some(at);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.paper.editor_saved == Some(at) { shell.paper.editor_saved = None; cx.notify(); }
            });
        }).detach();
        cx.notify();
    }
}

impl Paper for EditorPaper {
    fn surface_color(&self, _cx: &App) -> Rgba { rgb(0xFFFFFF) }

    fn focus(&self) -> Option<FocusHandle> { Some(self.focus.clone()) }

    fn escape(&mut self, cx: &mut Context<Shell<Self>>) -> bool {
        if self.value(cx).as_ref() == self.original || self.editor_esc_warn.is_some() { return true }
        let at = Instant::now();
        self.editor_esc_warn = Some(at);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.paper.editor_esc_warn == Some(at) { shell.paper.editor_esc_warn = None; cx.notify(); }
            });
        }).detach();
        cx.notify();
        false
    }

    fn zoom(&mut self, delta: f32, cx: &mut Context<Shell<Self>>) {
        if delta != 0. { self.font = (self.font + delta.signum()).clamp(10., 32.); cx.notify(); }
    }

    fn content(&mut self, size: Size<Pixels>, _: &mut Window, cx: &mut Context<Shell<Self>>) -> AnyElement {
        let prefs = &app_state::read(cx).settings;
        let lang = ui_kit::i18n::resolve(&prefs.lang);
        let palette = ui_kit::theme::palette_with_accent(ThemeId::from_key(&prefs.theme), &prefs.accent);
        // 正文状态：字数、超限、是否有改动；横格间距取实测行高（首帧布局前回落到 22）。
        let value = self.value(cx);
        let count = value.chars().count();
        let over = count.saturating_sub(EDIT_LIMIT);
        let dirty = value.as_ref() != self.original;
        let line_height = self.editor.read(cx).line_height().unwrap_or_else(|| px(22.));
        let step = line_height.as_f32().max(1.0);

        let type_label = match self.kind {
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

        // 白纸底由共用外壳绘制，正文保持透明，避免直角底色盖住外壳圆角。
        let mut paper = div().relative().w(size.width).h(size.height)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_lowercase();
                if event.keystroke.modifiers.control && key == "s" {
                    cx.stop_propagation();
                    this.paper.save(cx);
                } else if key == "enter" && this.paper.json_active
                    && !event.keystroke.modifiers.shift && !event.keystroke.modifiers.control
                {
                    cx.stop_propagation();
                    this.paper.save(cx);
                }
                let _ = window;
            }));
        let paper_width = size.width.as_f32();
        let body_top = 36.;
        let body_height = (size.height.as_f32() - body_top - 60.).max(0.);

        // ── 头部 h24：类型胶囊 + 字数 ──
        let head = div()
            .absolute()
            .left(px(20.))
            .right(px(20.))
            .top(px(0.))
            .h(px(24.))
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
                    .text_size(px(11.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.accent)
                    .child(type_label),
            )
            .children(self.json.as_ref().map(|_| {
                div().flex().ml(px(8.)).gap_1().items_center().children([
                    (false, "edit-tab-text", ui_kit::i18n::t(lang, "card.text")),
                    (true, "edit-tab-json", "JSON"),
                ].into_iter().map(|(active, id, label)| {
                    let selected = self.json_active == active;
                    div().id(id).px_2().h(px(24.)).flex().items_center().rounded(rs(6.)).text_xs()
                        .text_color(if selected { palette.accent } else { palette.ink_soft })
                        .when(selected, |div| div.bg(ui_kit::theme::with_alpha(palette.accent, 24)))
                        .cursor_pointer().hover(|s| s.opacity(0.78)).child(label)
                        .on_click(cx.listener(move |this, _, window, cx| this.paper.switch_tab(active, window, cx)))
                }))
            }))
            .child(
                div()
                    .ml_auto()
                    .text_size(px(11.))
                    .text_color(count_color)
                    .child(count_text),
            )
            // 头部下沿的缝边虚线（左右各缩 12）。
            .child(
                div()
                    .absolute()
                    .left(px(-8.))
                    .right(px(-8.))
                    .top(px(24.))
                    .child(dashed_line(paper_width - 24.0, rgb(0xEDE8E4))),
            );
        paper = paper.child(head);

        // ── 正文：横格（间距 = 实测行高）+ 红边线 + Textarea + 底部渐隐 ──
        let rows = (body_height / step).ceil() as usize;
        let mut rules = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .h(px(body_height));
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
            .top(px(body_top))
            .h(px(body_height))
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
                            .text_size(px(self.font))
                            .line_height(rems(1.375 * self.font / 13.))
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
        if let Some(json) = self.active_json() {
            paper = paper.child(div().id("edit-json-editor").absolute().left(px(20.)).right(px(20.)).top(px(body_top))
                .h(px(body_height)).overflow_hidden().bg(rgb(0xFFFDFB))
                .child(Editor::new(&json.code).appearance(false).bordered(false)
                    .text_size(px(self.font)).text_color(palette.ink).w_full().h(relative(1.))));
        } else {
            paper = paper.child(body);
        }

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
                    .child(dashed_line(paper_width - 24.0, rgb(0xEDE8E4))),
            );
        if let Some(json) = self.active_json() {
            let (label, color) = json.draft.status(&value, lang);
            let (label, color) = if self.editor_esc_warn.is_some() {
                (ui_kit::i18n::t(lang, "note.discard_hint").into(), 0xA79E99)
            } else { (label, color) };
            foot = foot.child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                .text_xs().text_color(rgb(color)).child(label));
        } else if let Some(text) = status {
            foot = foot
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .mr(px(6.))
                        .bg(palette.accent)
                        .rounded(rs(3.)),
                )
                .child(div().text_size(px(10.5)).text_color(rgb(0xA79E99)).child(text));
        }
        // 取消：ghost 胶囊。
        let cancel = div()
            .id(ElementId::Name("edit-cancel".into()))
            .h(px(30.))
            .px(px(14.))
            .flex()
            .items_center()
            .rounded(rs(15.))
            .text_size(px(13.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(0x6F666B))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(0xF4F1EF)))
            .child(ui_kit::i18n::t(lang, "settings.window.cancel"))
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        // 保存：三态——已保存（600ms）→ 有改动可点 → 无改动/超限置灰。
        let saved_flash = self.editor_saved.is_some();
        let save_enabled = editor_json::can_save(&value, &self.original, self.active_json().map(|json| &json.draft), EDIT_LIMIT);
        let mut save = div()
            .id(ElementId::Name("edit-save".into()))
            .h(px(30.))
            .px(px(16.))
            .flex()
            .items_center()
            .rounded(rs(15.))
            .text_size(px(13.));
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
                .on_click(cx.listener(|this, _, _, cx| this.paper.save(cx)));
        } else {
            save = save
                .bg(rgb(0xF4F1EF))
                .text_color(rgb(0xA79E99))
                .child(ui_kit::i18n::t(lang, "settings.window.save"));
        }
        foot = foot.child(div().flex_1());
        if let Some(json) = self.active_json() {
            let enabled = json.draft.pending.is_none() && json.draft.checked == value && json.draft.result.is_ok();
            for (pretty, id, label) in [(true, "edit-json-format", "preview.json_format"), (false, "edit-json-compact", "preview.json_compact")] {
                let mut button = div().id(id).flex_shrink_0().h(px(30.)).px_2().flex().items_center().rounded(rs(6.))
                    .text_xs().text_color(if enabled { palette.ink_soft } else { rgb(0xA79E99) })
                    .child(ui_kit::i18n::t(lang, label));
                if enabled {
                    button = button.cursor_pointer().hover(|s| s.bg(rgb(0xF4F1EF)))
                        .on_click(cx.listener(move |this, _, window, cx| this.paper.reformat(pretty, window, cx)));
                }
                foot = foot.child(button);
            }
        }
        foot = foot.child(cancel)
            .child(div().w(px(8.)))
            .child(save);
        paper = paper.child(foot);

        paper.into_any_element()
    }
}

/// 编辑内容的字数上限（超过就不允许保存，只改字色不铺红底）。
const EDIT_LIMIT: usize = 20_000;

/// 一条 4-4 虚线：GPUI 没有 dashed 边框，用 4px 小段拼（宽 616 就是 77 段）。
fn dashed_line(width: f32, color: Rgba) -> AnyElement {
    let mut row = div().h(px(1.)).w(px(width)).flex().gap(px(4.));
    for _ in 0..(width / 8.0).floor().max(0.0) as usize {
        row = row.child(div().w(px(4.)).h(px(1.)).bg(color));
    }
    row.into_any_element()
}
