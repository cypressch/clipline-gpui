//! 染色样卡：连续 HSV 取色，或输入不透明的 CSS 色值。
use super::*;
use super::category::{color_of, hsv_rgb};
use crate::shell::i18n::{Lang, t};
use crate::theme::with_alpha;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DyeArea { Hue, Mix }

const PAPER_X: f32 = 12.;
const PAPER_Y: f32 = 32.;
const PAPER_W: f32 = 264.;
const PAPER_H: f32 = 205.;
const INSET: f32 = 12.;
const MIX_Y: f32 = 31.;
const HUE_Y: f32 = 125.;
const W: f32 = PAPER_W - 2. * INSET;
const H: f32 = 86.;
const HUE_H: f32 = 16.;

fn parse_dye(text: &str) -> Option<u32> {
    let text = text.trim().to_ascii_lowercase();
    let color: svgtypes::Color = if matches!(text.len(), 3 | 6) && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{text}").parse().ok()?
    } else {
        text.parse().ok()?
    };
    (color.alpha == 255).then(|| u32::from_be_bytes([0, color.red, color.green, color.blue]))
}

fn to_hsv(value: u32) -> (f32, f32, f32) {
    let c = rgb(value);
    let v = c.r.max(c.g).max(c.b);
    let d = v - c.r.min(c.g).min(c.b);
    let h = if d == 0. { 0. } else if v == c.r { (c.g - c.b) / d }
        else if v == c.g { 2. + (c.b - c.r) / d } else { 4. + (c.r - c.g) / d };
    (60. * h.rem_euclid(6.), if v == 0. { 0. } else { d / v }, v)
}

impl LineView {
    pub(super) fn open_dye(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dye_hsv = to_hsv(color_of(self.cat_color));
        self.cat_picker = true;
        self.dye_input.update(cx, |input, cx| input.set_value(format!("#{:06X}", color_of(self.cat_color)), window, cx));
        cx.notify();
    }

    pub(super) fn close_dye(&mut self, cx: &mut Context<Self>) {
        self.cat_picker = false;
        self.dye_drag = None;
        cx.notify();
    }

    pub(super) fn apply_dye(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(value) = parse_dye(&self.dye_input.read(cx).value()) {
            self.cat_color = i64::from(value | 0x1000000);
            self.close_dye(cx);
        }
    }

    fn sample_dye(&mut self, area: DyeArea, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.cat_manager_bounds else { return; };
        // 样卡固定放在管理面板内，取色区用自己的尺寸与起点归一化。
        let x = ((pos.x - bounds.origin.x).as_f32() - PAPER_X - INSET - 1.) / W;
        let y = (pos.y - bounds.origin.y).as_f32() - PAPER_Y - MIX_Y - 1.;
        let (h, s, v) = self.dye_hsv;
        self.dye_hsv = match area {
            DyeArea::Hue => (x.clamp(0., 1.) * 360., s, v),
            DyeArea::Mix => (h, x.clamp(0., 1.), 1. - (y / H).clamp(0., 1.)),
        };
        let (h, s, v) = self.dye_hsv;
        self.dye_input.update(cx, |input, cx| input.set_value(format!("#{:06X}", hsv_rgb(h, s, v)), window, cx));
        cx.notify();
    }

    pub(super) fn render_dye(&self, lang: Lang, palette: Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.dye_input.read(cx).focus_handle(cx).is_focused(window);
        let (h, s, v) = self.dye_hsv;
        let code = self.dye_input.read(cx).value();
        let valid = parse_dye(&code);
        let fade = |angle, a: Rgba, b: Rgba| linear_gradient(angle, linear_color_stop(a, 0.), linear_color_stop(b, 1.));
        let area = |id: &'static str, top, height, kind: DyeArea| {
            div().id(id).absolute().left(px(INSET)).top(px(top)).w(px(W)).h(px(height))
                .overflow_hidden().rounded(rs(4.)).cursor_crosshair()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.dye_drag = Some(kind);
                    this.sample_dye(kind, e.position, window, cx);
                }))
        };
        let marker = |x: f32, y: f32, color| div().absolute().left(px(x.clamp(5., W - 5.) - 5.))
            .top(px(y - 5.)).size(px(10.)).rounded(rs(5.)).border_2().border_color(rgb(0xFFFFFF))
            .bg(rgb(color)).shadow_sm();
        let mix = area("dye-mix", MIX_Y, H, DyeArea::Mix)
            .bg(fade(90., rgb(0xFFFFFF), rgb(hsv_rgb(h, 1., 1.))))
            .child(div().absolute().inset_0().bg(fade(180., rgba(0), rgb(0))))
            .child(marker(s * W, ((1. - v) * H).clamp(5., H - 5.), hsv_rgb(h,s,v)));
        let hue = area("dye-hue", HUE_Y, HUE_H, DyeArea::Hue).flex()
            .children((0..6).map(|i| div().flex_1().h_full().bg(fade(90.,
                rgb(hsv_rgb(i as f32 * 60., 1., 1.)), rgb(hsv_rgb((i + 1) as f32 * 60., 1., 1.))))))
            .child(marker(h / 360. * W, HUE_H / 2., hsv_rgb(h,1.,1.)));
        div().id("dye-paper").absolute().left(px(PAPER_X)).top(px(PAPER_Y)).w(px(PAPER_W)).h(px(PAPER_H))
            .bg(palette.card).border_1().border_color(with_alpha(palette.ink_soft, 75)).rounded(rs(8.)).shadow_lg().occlude()
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                if let Some(kind) = this.dye_drag {
                    if crate::platform::win_frame::left_button_down() {
                        this.sample_dye(kind, e.position, window, cx);
                    } else { this.dye_drag = None; }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dye_drag = None))
            .child(div().absolute().top(px(5.)).left(px(9.)).w(px(244.)).flex().justify_between().items_center()
                .child(div().flex().items_center().gap(px(6.))
                    .child(div().w(px(13.)).h(px(6.)).rounded(rs(3.)).bg(palette.peg_top))
                    .child(div().text_size(fs(12.)).text_color(palette.ink).child(t(lang, "category_color_picker"))))
                .child(div().id("dye-close").px(px(4.)).cursor_pointer().text_size(fs(12.)).text_color(palette.ink_soft)
                    .child("✕").on_click(cx.listener(|this, _, _, cx| this.close_dye(cx)))))
            .child(mix).child(hue)
            .child(div().absolute().top(px(147.)).left(px(12.)).w(px(W)).flex().gap(px(6.)).items_center()
                .child(div().size(px(20.)).rounded(rs(4.)).border_1().border_color(palette.ink_soft).bg(rgb(valid.unwrap_or_else(|| hsv_rgb(h,s,v)))))
                .child(div().flex_1().min_w(px(0.)).h(px(25.)).flex().items_center()
                    .rounded(rs(4.)).border_1()
                    .border_color(if focused { palette.accent } else { with_alpha(palette.rope, 125) })
                    .bg(palette.panel)
                    .child(Input::new(&self.dye_input).appearance(false).bordered(false)
                        .focus_bordered(false).text_color(palette.ink).font_family("Consolas")
                        .text_size(fs(11.))))
                .child(div().id("dye-apply").px(px(7.)).py(px(4.)).rounded(rs(10.)).text_size(fs(11.))
                    .text_color(palette.ink).bg(with_alpha(palette.accent, if valid.is_some() { 55 } else { 15 }))
                    .cursor_pointer().child(t(lang, "category_color_apply"))
                    .on_click(cx.listener(|this, _, window, cx| this.apply_dye(window, cx)))))
            .child(div().absolute().bottom(px(4.)).left(px(12.)).text_size(fs(10.)).text_color(palette.ink_soft)
                .child(if valid.is_some() || code.trim().is_empty() { "HEX · RGB · HSL" } else { t(lang, "category_color_invalid") }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_common_color_codes_without_discarding_alpha() {
        for input in ["#00F", "0000ff", "rgb(0, 0, 255)", "rgb(0 0 255)", "hsl(240, 100%, 50%)", "blue"] {
            assert_eq!(super::parse_dye(input), Some(0x0000FF), "{input}");
        }
        assert_eq!(super::parse_dye("#000"), Some(0));
        assert_eq!(super::parse_dye("#0000"), None);
        assert_eq!(super::parse_dye("nope"), None);
    }
}
