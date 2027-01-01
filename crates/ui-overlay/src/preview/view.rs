//! 卡片绘制、信息面板与缩放提示。

use gpui_kit::*;
use ui_card::{fs, peekimg};
use ui_kit::{app_state, theme::{Palette, rs}};

use super::PreviewCard;

/// 面板 − / + 按钮一档走多少。
const ZOOM_STEP_BUTTON: f32 = 1.25;

/// 信息面板宽度（逻辑 px）。值列 = 300 − 20（左右内边距）− 56（标签列）− 8（缝）= 216。
const PANEL_W: f32 = 300.0;
/// 面板离卡片边缘的内边距：16 让面板左上直角离开 r12 的圆角弧。
const PANEL_INSET: f32 = 16.0;
/// 标签列宽。
const PANEL_LABEL_W: f32 = 56.0;
/// 面板底：0xC4（比原 0xB8 亮一档），白图下标签更好读。
const PANEL_BG: u32 = 0x141210C4;
/// 标签色：0xD0（原 0xA0 在白图上只有 4.12:1，改后 5.71:1）。
const PANEL_LABEL_INK: u32 = 0xFFFFFFD0;
/// 卡片圆角。
const CARD_RADIUS: f32 = 12.0;
/// 卡片自绘 1px 边界色（白图落在浅桌面上时唯一的边界）。
const CARD_EDGE: u32 = 0x14121033;

/// 缩放提示：首帧后 1.5s 露出，停 2s，再 0.3s 淡出（纯 opacity，不动布局）。
const HINT_DELAY: f32 = 1.5;
/// 提示停留时长。
const HINT_HOLD: f32 = 2.0;
/// 提示淡出时长。
const HINT_FADE: f32 = 0.3;

/// 缩放提示的透明度：露出前 0，停 2s，再 0.3s 线性淡出。
fn hint_opacity(elapsed: f32) -> f32 {
    let visible = elapsed - HINT_DELAY;
    if visible <= 0.0 {
        0.0
    } else if visible <= HINT_HOLD {
        1.0
    } else if visible <= HINT_HOLD + HINT_FADE {
        1.0 - (visible - HINT_HOLD) / HINT_FADE
    } else {
        0.0
    }
}

impl PreviewCard {
    /// 真实显示比例：**画出来的像素 / 原图像素**。
    ///
    /// 面板里同一行还写着 5120×2880，所以这里必须给真比例（35%），
    /// 不能给「适应窗口 = 100%」那种自说自话的数（评审第 4 条）。
    pub(super) fn real_percent(&self) -> f32 {
        if self.image_size.0 == 0 || self.image_size.1 == 0 {
            return self.zoom * 100.0;
        }
        self.base.0 * self.zoom / self.image_size.0 as f32 * 100.0
    }

    /// 面板里「缩放」这一行显示的文字；适应那一档额外注明，免得和像素尺寸打架。
    pub(super) fn zoom_label(&self, lang: ui_kit::i18n::Lang) -> String {
        let percent = self.real_percent().round() as i32;
        if (self.zoom - 1.0).abs() < f32::EPSILON {
            ui_kit::i18n::t(lang, "overlay.preview.fit_zoom")
                .replace("{percent}", &percent.to_string())
                .replace("{fit}", ui_kit::i18n::t(lang, "overlay.preview.fit_window"))
        } else {
            ui_kit::i18n::t(lang, "overlay.preview.zoom").replace("{percent}", &percent.to_string())
        }
    }

    /// 左上角信息面板：名称在最上面，其余六行跟在后面；「缩放」行带 − / + 两个按钮。
    fn info_panel(
        &mut self,
        lang: ui_kit::i18n::Lang,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |key: &'static str| ui_kit::i18n::t(lang, key).to_string();
        let source = self.source.clone().unwrap_or_else(|| "—".to_string());
        let size = if self.image_size.0 > 0 {
            ui_kit::i18n::t(lang, "overlay.preview.size_with_dimensions")
                .replace("{size}", &human_size(self.file_bytes))
                .replace("{width}", &self.image_size.0.to_string())
                .replace("{height}", &self.image_size.1.to_string())
        } else {
            human_size(self.file_bytes)
        };
        let time = clip_win::timefmt::day_and_time(self.ts);
        let pastes = ui_kit::i18n::t(lang, "overlay.preview.paste_count")
            .replace("{count}", &self.paste_count.to_string());
        let name = self.name.clone();
        let format = self.format.clone();
        let zoom_label = self.zoom_label(lang);
        let zoom_active = (self.zoom - 1.0).abs() > 1e-4;

        let mut panel = div()
            .id(ElementId::Name("preview-panel".into()))
            .absolute()
            .left(px(PANEL_INSET))
            .top(px(PANEL_INSET))
            .w(px(PANEL_W))
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .bg(rgba(PANEL_BG))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .occlude();

        // 第一行：名称（12px + 半粗），值列与其余行对齐。
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(PANEL_LABEL_W))
                        .flex_none()
                        .text_size(fs(10.))
                        .text_color(rgba(PANEL_LABEL_INK))
                        .child(label("overlay.preview.info_name")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(fs(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFFFFFF))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                ),
        );

        // 其余五行：普通行。
        for (key, value) in [
            (label("overlay.preview.info_source"), source),
            (label("overlay.preview.info_format"), format),
            (label("overlay.preview.info_size"), size),
        ] {
            panel = panel.child(info_row(key, value));
        }

        // 缩放行：值可点（回 100%），右侧 − / + 各 20×20。
        let mut zoom_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(PANEL_LABEL_W))
                    .flex_none()
                    .text_size(fs(10.))
                    .text_color(rgba(PANEL_LABEL_INK))
                    .child(label("overlay.preview.info_zoom")),
            )
            .child(
                div()
                    .id(ElementId::Name("preview-zoom-reset".into()))
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(fs(12.))
                    // 放大了才用强调色：一眼看出「现在是放大状态」。
                    .text_color(if zoom_active { palette.accent } else { rgb(0xFFFFFF) })
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .cursor_pointer()
                    .hover(|style| style.text_color(palette.accent))
                    .child(zoom_label)
                    .on_click(cx.listener(|this, _event, _window, cx| this.zoom_reset(cx))),
            );
        for (glyph, dir, step) in [("−", 1, ZOOM_STEP_BUTTON), ("+", -1, ZOOM_STEP_BUTTON)] {
            zoom_row = zoom_row.child(
                div()
                    .id(ElementId::Name(format!("preview-zoom-{glyph}").into()))
                    .w(px(20.))
                    .h(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0xFFFFFF1A))
                    .rounded(rs(6.))
                    .text_size(fs(12.))
                    .text_color(rgb(0xFFFFFFE6))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgba(0xFFFFFF2E)).text_color(palette.accent))
                    .child(glyph)
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.zoom_by(dir, step, "面板按钮", cx)
                    })),
            );
        }
        panel = panel.child(zoom_row);

        for (key, value) in [
            (label("overlay.preview.info_time"), time),
            (label("overlay.preview.info_paste"), pastes),
        ] {
            panel = panel.child(info_row(key, value));
        }
        panel.into_any_element()
    }
}

/// 面板里的一行「标签 值」。
fn info_row(key: String, value: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(PANEL_LABEL_W))
                .flex_none()
                .text_size(fs(10.))
                .text_color(rgba(PANEL_LABEL_INK))
                .child(key),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(fs(11.))
                .text_color(rgb(0xFFFFFF))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value),
        )
        .into_any_element()
}

fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{:.2} MB", value / (KB * KB))
    }
}

// 在 App 借用结束后同步调整 HWND，避免 WM_SIZE 重入导致画面落后一帧。
fn follow(window: &mut Window, view: WeakEntity<PreviewCard>) {
    window.on_next_frame(move |window, cx| {
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let pressed = clip_win::win_frame::left_button_down();
            let Ok(target) = view.update(cx, |card, _| {
                let drag = card.resize.as_mut()?;
                let max = clip_win::floating::for_window(drag.hwnd)
                    .map(|m| (m.work.2 as f32 / m.scale, m.work.3 as f32 / m.scale));
                drag.next_frame((super::MIN_CARD_W, super::MIN_CARD_H), max)
                    .map(|frame| (drag.hwnd, frame))
            }) else { return };
            let ok = target.is_none_or(|(hwnd, frame)| clip_win::win_frame::apply_window_frame_raw(hwnd, frame).is_ok());
            if pressed && ok {
                let _ = handle.update(cx, |_, window, _| follow(window, view));
            } else {
                let _ = view.update(cx, |card, _| {
                    card.resize = None;
                    card.following = false;
                });
            }
        }).detach();
    });
}

impl Render for PreviewCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.images.flush_dropped(window);
        if self.resize.is_some() && !self.following {
            self.following = true;
            follow(window, cx.entity().downgrade());
        }
        let viewport = window.viewport_size();
        self.scale = window.scale_factor();
        self.viewport = (viewport.width.as_f32(), viewport.height.as_f32());
        let (w,h) = (self.image_size.0.max(1) as f32, self.image_size.1.max(1) as f32);
        let fit = (self.viewport.0/w).min(self.viewport.1/h);
        self.base = (w*fit,h*fit);
        self.animate(window, cx);
        self.pan = super::clamp_pan(self.pan, self.image_size(), self.viewport);
        let palette = ui_kit::theme::palette_with_accent(
            ui_kit::theme::ThemeId::from_key(&app_state::read(cx).settings.theme),
            &app_state::read(cx).settings.accent,
        );
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
        let (card_w, card_h) = self.window_size();
        let (image_w, image_h) = self.image_size();
        let (target_w, target_h) = self.decode_target();
        let key: peekimg::Key = (self.path.clone(), target_w, target_h);
        let data = self
            .images
            .render_get(key, |view: &mut Self| &mut view.images, cx);
        let mut root = div()
            .id(ElementId::Name("preview-card".into()))
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(card_w))
            .h(px(card_h))
            .overflow_hidden()
            .bg(rgb(0xF3F0EE))
            .rounded(rs(CARD_RADIUS))
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    // 低级键盘钩子比这扇窗先看到 Esc，会把「关一层」的请求留给界面线程；
                    // 这里既然自己处理了，就把那份请求取走，否则同一个 Esc 会把绳子也收掉。
                    let _ = clip_win::esc_hook::take_escape();
                    this.close(window, cx);
                    return;
                }
                // `=` / `-` / `0`：与滚轮、面板按钮同一套缩放逻辑（评审第 1 条要求三条入口）。
                this.on_zoom_key(key, cx);
            }))
            // 滚轮缩放：根上也挂一份（手势落在子元素上时照样冒泡到这里）。
            // 注：根其实被关闭层 occlude 掉了，这条是冗余保险；真正生效的是关闭层那一份。
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                let fine = event.modifiers.control || event.modifiers.platform;
                let delta_y = match event.delta {
                    ScrollDelta::Lines(point) => point.y,
                    ScrollDelta::Pixels(point) => point.y.as_f32(),
                };
                this.on_wheel(delta_y, fine, cx);
            }));

        // 图片：默认居中，放大后按平移偏移摆；卡片装不下的部分被裁掉。
        root = root.child(
            div()
                .absolute()
                .left(px((card_w - image_w) / 2.0 + self.pan.0))
                .top(px((card_h - image_h) / 2.0 + self.pan.1))
                .w(px(image_w))
                .h(px(image_h))
                .child(match data {
                    Some(data) => img(data)
                        .w(px(image_w))
                        .h(px(image_h))
                        .object_fit(ObjectFit::Fill)
                        .rounded(rs(CARD_RADIUS))
                        .into_any_element(),
                    None if self.image_size.0 == 0 => div()
                        .w(px(image_w))
                        .h(px(image_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(0xF3F0EE))
                        .text_size(fs(13.))
                        .text_color(palette.ink_soft)
                        .child(ui_kit::i18n::t(lang, "overlay.preview.cannot_preview"))
                        .into_any_element(),
                    None => div()
                        .w(px(image_w))
                        .h(px(image_h))
                        .bg(rgb(0xF3F0EE))
                        .rounded(rs(CARD_RADIUS))
                        .into_any_element(),
                }),
        );
        // 关闭层：透明、铺满整张卡，并且**画在图片之后**。
        // 图片元素自己也有 hitbox：如果关闭层画在图片之前，点图会先命中图片、
        // 事件沿元素树往上冒泡（关闭层是兄弟，收不到），拖拽平移就永远不触发。
        // 放在图片之后 + .occlude()，它就是图上唯一的手势层；
        // 面板/✕/胶囊再画在它之上并各自 .occlude()，照样优先。
        root = root.child(
            div()
                .id(ElementId::Name("preview-close-layer".into()))
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w_full()
                .h_full()
                .occlude()
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                    let fine = event.modifiers.control || event.modifiers.platform;
                    let delta_y = match event.delta {
                        ScrollDelta::Lines(point) => point.y,
                        ScrollDelta::Pixels(point) => point.y.as_f32(),
                    };
                    this.on_wheel(delta_y, fine, cx);
                }))


        );
        // 左上角信息面板。
        if self.details { root = root.child(self.info_panel(lang, &palette, cx)); }
        // 右上角 ✕（28×28，125% 下 35 物理 px）。
        root = root.child(
            div()
                .id(ElementId::Name("preview-close".into()))
                .absolute()
                .right(px(PANEL_INSET))
                .top(px(PANEL_INSET))
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x141210A6))
                .rounded(rs(14.))
                .text_size(fs(14.))
                .text_color(rgb(0xFFFFFF))
                .cursor_pointer()
                .hover(|style| style.bg(rgba(0x141210E6)))
                .occlude()
                .child("✕")
                .on_click(cx.listener(|this, _event, window, cx| this.close(window, cx))),
        );
        // 缩放提示：首帧后 1.5s 露出，停 2s 再 0.3s 淡出（纯 opacity，不碰布局）。
        // hint_opacity 的口径是「开窗以来过了多少秒」：1.5s 前是 0，靠定时器把这一帧叫醒。
        let hint = if self.hint_at.is_some() {
            hint_opacity(self.opened_at.elapsed().as_secs_f32())
        } else {
            0.0
        };
        if hint > 0.0 {
            root = root.child(
                div()
                    .absolute()
                    .right(px(PANEL_INSET))
                    .bottom(px(PANEL_INSET + if self.large { 38.0 } else { 0.0 }))
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .bg(rgba(PANEL_BG))
                    .rounded(rs(12.))
                    .text_size(fs(12.))
                    .text_color(rgba(PANEL_LABEL_INK))
                    .opacity(hint)
                    .occlude()
                    .child(ui_kit::i18n::t(lang, "overlay.preview.preview_hint")),
            );
            // 淡出结束后回到静态零重绘。
            self.frames.request(window, cx, clip_win::motion::window_hz);
        }
        // 大图才露的「用系统看图器打开」：应用内最多 3M 像素，要看 1:1 就走外壳。
        if self.large {
            let path = self.path.clone();
            root = root.child(
                div()
                    .id(ElementId::Name("preview-system".into()))
                    .absolute()
                    .right(px(PANEL_INSET))
                    .bottom(px(PANEL_INSET))
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgba(0xFFFFFFF2))
                    .border_1()
                    // 边框跟主题走（原来的 #E4DAD1 在深色主题里发脏）。
                    .border_color(palette.ink.opacity(0.12))
                    .rounded(rs(15.))
                    .shadow_sm()
                    .text_size(fs(12.))
                    .text_color(palette.ink)
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0xFFFFFF)).text_color(palette.accent))
                    .occlude()
                    .child(div().text_size(fs(11.)).text_color(palette.accent).child("⧉"))
                    .child(ui_kit::i18n::t(lang, "overlay.preview.open_in_viewer"))
                    .on_click(cx.listener(move |_this, _event, _window, _cx| {
                        // 看图器立刻抢前台，用户下一步就是点它：这几下不算「点绳子外面」。
                        clip_win::global_click::keep_open_for(1500);
                        if let Err(err) = clip_win::shell_open::open_image(&path) {
                            eprintln!("用系统看图器打开失败：{err}");
                        }
                    })),
            );
        }
        // 1px 自绘边界：白图落在浅桌面上时，这是唯一能看出卡边的线
        // （窗口自身的边影是关掉的；用内描边而不是 BoxShadow spread，避免被窗口边缘裁掉）。
        root = root.child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w_full()
                .h_full()
                .rounded(rs(CARD_RADIUS))
                .border_1()
                .border_color(rgba(CARD_EDGE)),
        );
        root.children(clip_win::resize::grips(cx, viewport, 14., |_, _, _, _| {}))
    }
}

#[cfg(test)]
mod tests {
    use super::{HINT_DELAY, HINT_FADE, HINT_HOLD, hint_opacity, human_size};

    /// 字节数转人话的三档。
    #[test]
    fn human_size_three_ranges() {
        assert_eq!(human_size(900), "900 B");
        assert_eq!(human_size(1024 * 312), "312 KB");
        assert_eq!(human_size(1024 * 1024 * 3 / 2), "1.50 MB");
    }

    /// 缩放提示：1.5s 才露、停 2s、0.3s 淡出后彻底消失。
    #[test]
    fn hint_appears_holds_and_fades() {
        assert_eq!(hint_opacity(0.0), 0.0);
        assert_eq!(hint_opacity(HINT_DELAY - 0.1), 0.0);
        assert_eq!(hint_opacity(HINT_DELAY + 0.1), 1.0);
        assert_eq!(hint_opacity(HINT_DELAY + HINT_HOLD), 1.0);
        let mid = hint_opacity(HINT_DELAY + HINT_HOLD + HINT_FADE / 2.0);
        assert!((mid - 0.5).abs() < 0.02, "淡出中点应约为 0.5：{mid}");
        assert_eq!(hint_opacity(HINT_DELAY + HINT_HOLD + HINT_FADE + 0.1), 0.0);
    }
}
