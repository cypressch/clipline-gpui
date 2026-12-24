//! 备注：纸底便签、卡下票根与添加/编辑弹窗。

use std::ops::Range;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use ui_kit::theme::{Palette, rs};

use crate::{NoteStyle, fs};

/// 便签条单行可用文字宽（px）：卡片 180 − 左右 12×2 = 156，减 px 6×2 = 144，
/// 再减左图标 9 + gap 4 = 131，取 130 留 1px 余量。
const STRIP_TEXT_W: f32 = 130.;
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
pub fn card_note(style: NoteStyle, body: &str, palette: Palette, needle: &str, hovered: bool, active: Option<usize>) -> Div {
    card_note_sized(style, body, palette, needle, hovered, active, crate::scale::cs(180.), crate::scale::cs(204.))
}

pub fn card_note_sized(style: NoteStyle, body: &str, palette: Palette, needle: &str, hovered: bool, active: Option<usize>, width: Pixels, height: Pixels) -> Div {
    use super::{scale::{cs, font}, search};
    let hits = search::ranges(body, needle);
    let searching = !needle.is_empty();
    let has_hits = !hits.is_empty();
    // 保持左右内边距不缩放，按实际卡宽和字号换算单行预算。
    let max_w = match style { NoteStyle::Strip => STRIP_TEXT_W, NoteStyle::Stub => 150. };
    let line_w = (width.as_f32() - (180. - max_w)) * 11. / font(11.).as_f32();
    let max_w = max_w + (width - cs(180.)).as_f32().max(0.);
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
                    .rounded(rs(2.5));
                dot = if left { dot.left(px(4.)) } else { dot.right(px(4.)) };
                dot.into_any_element()
            };
            div()
                .absolute()
                // 左右各收 4：票根比稿子的 164 更宽（172），文字一行能多放 1 个字。
                .left(px(4.))
                .right(px(4.))
                .top(height - cs(6.))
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

pub fn stub_extra_height(body: &str, width: Pixels, searching: bool) -> Pixels {
    let lines = if searching { 1 } else {
        wrap_by_width(body, 150. + (width - crate::scale::cs(180.)).as_f32().max(0.)).1
    };
    crate::scale::cs(5. + lines as f32 * 13.)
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

#[cfg(test)]
mod tests {
    // 不能 use super::*（会把 gpui_kit 的 test 宏带进来，顶掉内建 #[test]）。
    use super::strip_fill;
    use ui_kit::theme::Palette;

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
