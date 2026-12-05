//! 备注：纸底便签、卡下票根与添加/编辑弹窗。

use std::ops::Range;

use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::clipboard;
use crate::shell::theme::{with_alpha, Palette};

use super::category::NoteStyle;
use super::{fs, rs, LineView};

/// 便签条单行可用文字宽（px）：卡片 180 − 左右 12×2 = 156，减 px 6×2 = 144，
/// 再减左图标 9 + gap 4 = 131，取 130 留 1px 余量。
const STRIP_TEXT_W: f32 = 130.;
/// 备注输入上限：备注是短文本，但不拦人（超了只变色）。
pub(crate) const NOTE_LIMIT: usize = 200;

/// 备注用不透明白纸，避免卡片正文透出。
const NOTE_PAPER: u32 = 0xFFFFFF;
/// 纸边：便签用 #E8DFD8、票据用 #E4DAD1（稿子里就是两档）。
const STRIP_EDGE: u32 = 0xE8DFD8;
const STUB_EDGE: u32 = 0xE4DAD1;

/// 纸底便签的底：纯白纸（旧版是 accent@7% 透明底，卡面正文会透上来）。
fn strip_fill(_palette: Palette) -> Rgba {
    rgb(NOTE_PAPER)
}

/// 卡片上的备注常驻展示，调用方过滤空备注。
pub(super) fn card_note(style: NoteStyle, body: &str, palette: Palette, needle: &str, hovered: bool, active: Option<usize>) -> Div {
    use super::{scale::{cs, font}, search};
    let hits = search::ranges(body, needle);
    let searching = !needle.is_empty();
    let has_hits = !hits.is_empty();
    // 保持左右内边距不缩放，按实际卡宽和字号换算单行预算。
    let max_w = match style { NoteStyle::Strip => STRIP_TEXT_W, NoteStyle::Stub => 150. };
    let line_w = (cs(180.).as_f32() - (180. - max_w)) * 11. / font(11.).as_f32();
    let target = active.or_else(|| hovered.then_some(0)).and_then(|i| hits.get(i));
    let amber = rgb(0xC08A2E);
    let one_line = || {
        let (text, visible) = note_line(body, line_w, target);
        let prefix = if visible.start > 0 { '…'.len_utf8() } else { 0 };
        let spans = hits.iter().enumerate().filter_map(|(i, hit)| {
            let start = hit.start.max(visible.start);
            let end = hit.end.min(visible.end);
            (start < end).then(|| {
                let span = start - visible.start + prefix..end - visible.start + prefix;
                (span, active == Some(i))
            })
        }).collect::<Vec<_>>();
        search::marked_spans(text, spans, amber)
    };
    let accent = if hits.is_empty() { palette.accent } else { amber };
    let ink = palette.ink;
    match style {
        // 纸底便签在 22px 高的区域内只画一行，按像素宽度截断。
        NoteStyle::Strip => {
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                .bottom(px(30.))
                .h(cs(22.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .bg(strip_fill(palette))
                .border_1()
                .border_color(rgb(STRIP_EDGE))
                .rounded_tl(rs(4.))
                .rounded_tr(rs(4.))
                .rounded_bl(rs(4.))
                .rounded_br(rs(4.))
                // 左 2px accent：gpui 没有「只染左边」的 API，用一条绝对定位的竖条画，
                // 否则 border_color 会把四边都染成 accent。
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .bottom(px(0.))
                        .w(px(2.))
                        .bg(accent),
                )
                // 图标不能再跟「编辑内容」的 ✎ 撞（用户报的）：改成引号，读作「这里是一段备注文字」。
                .child(div().text_size(fs(9.)).text_color(accent).child("❝"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .h(font(11.) * 1.35)
                        .whitespace_nowrap()
                        .line_height(cs(13.))
                        .text_size(font(11.))
                        .text_color(ink)
                        .child(one_line()),
                )
                .children(has_hits.then(hit_fold))
        }
        // 卡下票根先于卡片绘制，上缘被卡片压住。
        NoteStyle::Stub => {
            let (stub_text, lines) = if searching {
                (one_line().into_any_element(), 1)
            } else {
                let (text, lines) = wrap_by_width(body, max_w);
                (div().child(text).into_any_element(), lines)
            };
            // 票根挂在纸下沿：卡片压住它上面 6px（top 198 / 卡片到 204），所以文字要从 8 开始，
            // 不然第一行会被卡片切掉 —— 之前只露一条细边、看着「极不明显」就是这个原因。
            // 厚度 = 8 + 行数×13 + 3：1 行 24、2 行 37（比稿的 30 厚，用户要更明显）。
            let stub_h = 8. + lines as f32 * 13. + 3.;
            // 左右两颗 5px 绳结（稿里 .stub .knot：left/right 4、top 9）——
            // 之前漏了这两颗，看上去不像「一张挂着的票」。
            // 绳结落在卡片压不到的那一段里（text 区中线），1 行/2 行都贴得住。
            let knot_top = 8. + (lines as f32 * 13.) / 2. - 2.5;
            let knot = |left: bool| -> AnyElement {
                let mut dot = div()
                    .absolute()
                    .top(px(knot_top))
                    .w(px(5.))
                    .h(px(5.))
                    .bg(accent)
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.));
                dot = if left { dot.left(px(4.)) } else { dot.right(px(4.)) };
                dot.into_any_element()
            };
            div()
                .absolute()
                // 左右各收 4：票根比稿子的 164 更宽（172），文字一行能多放 1 个字。
                .left(px(4.))
                .right(px(4.))
                .top(cs(198.))
                .h(cs(stub_h))
                .pt(cs(8.))
                .pl(px(10.))
                .pr(px(if searching { 10. } else { 8. }))
                .bg(rgb(NOTE_PAPER))
                .border_1()
                .border_color(rgb(STUB_EDGE))
                .border_t_0()
                .rounded_bl(rs(4.))
                .rounded_br(rs(4.))
                // 左 2px accent：gpui 没有「只染左边」的 API，用一条绝对定位的竖条画，
                // 否则 border_color 会把四边都染成 accent。
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .bottom(px(0.))
                        .w(px(2.))
                        .bg(accent),
                )
                .text_size(fs(11.))
                .line_height(px(13.))
                .text_color(ink)
                .shadow(vec![BoxShadow::new(px(0.), px(6.), hsla(0., 0., 0., 0.10))
                    .blur_radius(px(12.))])
                .child(knot(true))
                .children((!has_hits).then(|| knot(false)))
                .child(div().overflow_hidden().when(searching, |row| {
                    row.whitespace_nowrap().text_size(font(11.)).line_height(cs(13.))
                }).child(stub_text))
                .children(has_hits.then(hit_fold))
        }
    }
}

/// 按「像素宽度」折行，最多两行（票据要 2 行，不能靠 clamp——会露出半行）。
///
/// 为什么要算宽度而不是数字数：`DataGrip配置文件` 只有 12 个字，但 8 个 ASCII 只占 48px，
/// 中文 11px/字，整串 92px 塞得进 112px 的内宽 —— 按字数切会白拆成两行（用户报的就是这个）。
fn wrap_by_width(text: &str, max_w: f32) -> (String, usize) {
    let mut out = String::new();
    let mut line = 1;
    let mut used = 0.;
    let mut clipped = false;
    for ch in text.chars() {
        let w = if ch.is_ascii() { 6. } else { 11. };
        if used + w > max_w {
            if line == 2 {
                clipped = true;
                break;
            }
            out.push('\n');
            line = 2;
            used = 0.;
        }
        out.push(ch);
        used += w;
    }
    if clipped {
        out.push('…');
    }
    (out, line)
}

/// 两层三角形画折痕，留空对角线外侧，不用方块盖纸。
fn hit_fold() -> AnyElement {
    canvas(
        |bounds, _, _| {
            let top_right = bounds.top_right();
            let bottom_left = bounds.bottom_left();
            let bottom_right = bounds.bottom_right();
            let triangle = |tip| {
                let mut path = PathBuilder::fill();
                path.move_to(top_right);
                path.line_to(tip);
                path.line_to(bottom_left);
                path.close();
                path.build().ok()
            };
            let crease = point(bottom_right.x - px(2.), bottom_right.y - px(2.));
            (triangle(bottom_right), triangle(crease))
        },
        |_, (edge, flap), window, _| {
            if let Some(edge) = edge {
                window.paint_path(edge, rgb(0xC08A2E));
            }
            if let Some(flap) = flap {
                window.paint_path(flap, rgb(0xF6E2B8));
            }
        },
    ).absolute().right(px(1.)).bottom(px(1.)).w(px(9.)).h(px(9.)).into_any_element()
}

const ELLIPSIS_W: f32 = 11.;

/// 用原文区间保留 UTF-8 命中位置；控制空白替换成单字节空格，区间无需重算。
fn note_line(text: &str, max_w: f32, hit: Option<&Range<usize>>) -> (String, Range<usize>) {
    let width = |ch: char| if ch.is_ascii() { 6. } else { 11. };
    let fit_end = |start: usize, mut used: f32| {
        for (i, ch) in text[start..].char_indices() {
            let w = width(ch);
            if used + w > max_w {
                let mut end = start + i;
                for (j, last) in text[start..end].char_indices().rev() {
                    if used + ELLIPSIS_W <= max_w {
                        break;
                    }
                    used -= width(last);
                    end = start + j;
                }
                return end;
            }
            used += w;
        }
        text.len()
    };
    let mut start = 0;
    let mut end = fit_end(0, 0.);
    if let Some(hit) = hit.filter(|hit| hit.end > end) {
        // 只剪掉够露出命中末字的前文；如果关键词本身超宽，从关键词开头显示。
        start = hit.start;
        let mut used = text[hit.clone()].chars().map(width).sum::<f32>()
            + if hit.end < text.len() { ELLIPSIS_W } else { 0. };
        for (i, ch) in text[..hit.start].char_indices().rev() {
            used += width(ch);
            if used + if i > 0 { ELLIPSIS_W } else { 0. } > max_w {
                break;
            }
            start = i;
        }
        end = fit_end(start, if start > 0 { ELLIPSIS_W } else { 0. });
    }
    let line = text[start..end].replace(['\r', '\n', '\t'], " ");
    let left = if start > 0 { "…" } else { "" };
    let right = if end < text.len() { "…" } else { "" };
    (format!("{left}{line}{right}"), start..end)
}

/// 备注输入条：贴在「被点的那张卡片」下沿（208×34），唯一的输入形态。
///
/// 这里三件事：打开时载入原文、Enter 存盘（`clipboard::set_note`）、渲染那条输入条。
/// 三款常驻展示在 `card_note` 里，互不依赖。
impl LineView {
    /// 打开备注输入条（已有备注就带出来）。
    pub(crate) fn open_note(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.items.iter().find(|item| item.id == id)
            .and_then(|item| item.note.clone()).unwrap_or_default();
        self.note_target = Some(id);
        self.note_bounds = None;
        self.note_closing = None;
        self.note_saved = None;
        self.note_original = body.clone();
        // 备注条和别的浮层互斥（菜单 / 预览 / 稿纸同屏会打架）。
        self.menu = None;
        self.preview = None;
        self.preview_at = None;
        self.preview_closing = None;
        self.preview_bounds = None;
        self.editing = None;
        self.editor_at = None;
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
        clipboard::set_note(id, &body);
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
        lang: crate::shell::i18n::Lang,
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
        let bar = div()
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
                        crate::shell::i18n::t(lang, "note_saved").to_string()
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
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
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
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .cursor_pointer()
                    .hover(|style| style.bg(with_alpha(palette.ink_soft, 24)))
                    .child("✕")
                    .on_click(cx.listener(|this, _, _, cx| this.close_note(cx))),
            );
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    // 不能 use super::*（会把 gpui_kit 的 test 宏带进来，顶掉内建 #[test]）。
    use super::strip_fill;
    use crate::shell::theme::Palette;

    /// 便签条底色必须不透明：旧的 accent@7% 会让卡片正文透上来，糊成一片。
    #[test]
    fn strip_is_opaque() {
        let palette = Palette {
            rope: gpui_kit::rgb(0x000000),
            peg_top: gpui_kit::rgb(0x000000),
            peg_bottom: gpui_kit::rgb(0x000000),
            card: gpui_kit::rgb(0xFFFFFF),
            ink: gpui_kit::rgb(0x2E2A2C),
            ink_soft: gpui_kit::rgb(0x6F666B),
            accent: gpui_kit::rgb(0xC0553B),
            panel: gpui_kit::rgb(0xF3F0EE),
        };
        assert_eq!(strip_fill(palette).a, 1.0);
        // 而且要真的“偏纸色”：比纸只暗一点点，不然就成了色块。
        let fill = strip_fill(palette);
        assert!(fill.r > 0.85, "便签底太深：{}", fill.r);
    }
}

#[cfg(test)]
mod line_tests {
    // 只测纯函数：按**像素宽度**折行（不是按字数）。
    use super::wrap_by_width;
    use super::note_line;

    fn truncate_one_line(text: &str, max_w: f32) -> String {
        note_line(text, max_w, None).0
    }

    #[test]
    fn visible_hit_keeps_the_same_text_and_ellipsis() {
        let text = "甲乙丙丁戊己庚辛壬癸备注结尾";
        let hit = text.find("庚辛").unwrap();
        assert_eq!(note_line(text, 130., Some(&(hit..hit + "庚辛".len()))), note_line(text, 130., None));
    }

    #[test]
    fn hidden_tail_hit_keeps_as_much_left_context_as_fits() {
        let text = "甲乙丙丁戊己庚辛壬癸备注结尾";
        let hit = text.find("结尾").unwrap();
        assert_eq!(note_line(text, 130., Some(&(hit..text.len()))).0, "…戊己庚辛壬癸备注结尾");
    }

    #[test]
    fn single_line_note_flattens_line_breaks() {
        assert_eq!(truncate_one_line("前\r\n命中\t后", 130.), "前  命中 后");
    }

    #[test]
    fn wraps_by_pixel_width_not_char_count() {
        // 一行放得下就原样、1 行。
        let (text, lines) = wrap_by_width("短备注", 110.);
        assert_eq!(text, "短备注");
        assert_eq!(lines, 1);

        // 用户报的那条：`DataGrip配置文件` = 8 个 ASCII(6px) + 4 个中文(11px) = 92px，
        // 塞得进 110px —— 旧实现按字数（12 > 10）拆成两行，这才是「右边有空位却换行」的原因。
        let (text, lines) = wrap_by_width("DataGrip配置文件", 110.);
        assert_eq!(lines, 1, "ASCII 占宽不到一半，不该折行");
        assert!(!text.contains('\n'));

        // 纯中文超过一行宽度才会折：10 个中文 = 110px 刚好，11 个就折到第二行。
        let (_, lines) = wrap_by_width("一二三四五六七八九十", 110.);
        assert_eq!(lines, 1);
        let (text, lines) = wrap_by_width("一二三四五六七八九十甲", 110.);
        assert_eq!(lines, 2);
        assert_eq!(text.lines().count(), 2);

        // 超过两行的部分丢掉并补「…」（卡片上只画两行）。
        let (text, lines) = wrap_by_width("一二三四五六七八九十一二三四五六七八九十一二三", 110.);
        assert_eq!(lines, 2);
        assert!(text.ends_with('…'), "截断要补省略号：{text}");
        assert_eq!(text.lines().count(), 2);
    }

    /// 便签条：只画一行，超宽按像素宽度截断 + 「…」，绝不折行。
    #[test]
    fn strip_truncates_one_line_by_pixel_width() {
        // 用户截图那条：8 个 ASCII(6px) + 10 个中文(11px) = 158px，比 18 个字短，但塞不进 130px。
        let s = truncate_one_line("FluxDown自定义资源管理器命令", 130.);
        assert!(s.ends_with('…'), "超宽要截断：{s}");
        assert!(!s.contains('\n'), "便签条只许一行");
        let used: f32 = s.chars().map(|c| if c.is_ascii() { 6. } else { 11. }).sum();
        assert!(used <= 130., "截断后仍超宽：{used}");

        // 放得下就原样、不加省略号。
        assert_eq!(truncate_one_line("DataGrip配置文件", 130.), "DataGrip配置文件");
        assert_eq!(truncate_one_line("密码", 130.), "密码");
        assert_eq!(truncate_one_line("abcdef", 36.), "abcdef");
        // 短文本本来就不截。
        assert!(!truncate_one_line("一二三", 130.).contains('…'));
    }
}
