//! 备注：卡片上的常驻展示（三套）+ 添加/编辑弹窗（两种皮肤）。
//!
//! 设计口径（Design Critic 2026-11-26）：
//! - 常驻展示 A 纸底便签条 22 高（纯白纸 + 左 2px accent、9px ❝ + 11px 单行、按像素宽度截断），
//!   B 右上角书签角（只表示「有备注」），C 顶部 4px 高亮条（最显眼、正文少一行）；
//! - 弹窗 A 小纸条 420×300（与稿纸同族、横格 22、Ctrl+Enter/Esc、清除备注在左下），
//!   B 小票 320 宽（同尺寸、无横格、底部「贴上」）；
//! - 预览卡里也有一条（正文后、页脚前，最多 3 行）。

use gpui_kit::component::input::Input;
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

/// 三款的纸面色：全部纯白（2026-11-28 修订 4：禁 alpha 底垫字）。
const NOTE_PAPER: u32 = 0xFFFFFF;
/// 纸边：便签用 #E8DFD8、票据用 #E4DAD1（稿子里就是两档）。
const STRIP_EDGE: u32 = 0xE8DFD8;
const TICKET_EDGE: u32 = 0xE4DAD1;

/// 纸底便签的底：纯白纸（旧版是 accent@7% 透明底，卡面正文会透上来）。
fn strip_fill(_palette: Palette) -> Rgba {
    rgb(NOTE_PAPER)
}

/// 卡片上的备注常驻展示（没有备注返回 None）。
///
/// 三款（2026-11-28 修订 4）：A 纸底便签（纸内底部）/ B 竖票（从夹嘴里竖起来，票底落在纸顶、
/// 文字整块在夹子之上）/ C 卡下票根（纸下沿，上缘被纸压住）。三款都是纯白纸 + 实色边 +
/// 左 2px accent，禁半透明底垫字。
pub(crate) fn card_note(
    style: NoteStyle,
    body: &str,
    palette: Palette,
    space_above: f32,
) -> Option<Div> {
    // 便签条只画一行：按**像素宽度**截断（不是按字数），超出补「…」。
    // 旧实现按 18 个字硬截，「8 个 ASCII + 10 个中文」这种组合 18 字照样塞不进 131px →
    // 文字在 22px 的条里折成两行、上下各溢出一截，就是用户截图红箭头指的那处错位。
    let strip_text = truncate_one_line(body, STRIP_TEXT_W);
    let accent = palette.accent;
    let ink = palette.ink;
    // 三款先按像素宽度折行：票宽 132（内宽 112）、票根 172（内宽 152）、便签单行。
    // 折行结果自带行数，高度就按它算，不会出现「1 行却占 2 行」或「2 行被夹子切掉一截」。
    let (ticket_text, ticket_lines) = wrap_by_width(body, 110.);
    let (stub_text, stub_lines) = wrap_by_width(body, 150.);
    let lines = match style {
        NoteStyle::Ticket => ticket_lines,
        NoteStyle::Stub => stub_lines,
        NoteStyle::Strip => 1,
    };
    // 竖票要往纸顶上方伸（票顶 = 纸顶 − 票高），稿子要求卡片上方至少留 50px；
    // 不够（窗口被拉高/卡片贴着绳顶）就退化成便签，宁可变款也不让票被裁掉。
    let style = if style == NoteStyle::Ticket && space_above < 50. {
        NoteStyle::Strip
    } else {
        style
    };    match style {
        // A 纸底便签：卡片内底，左 12 右 12、底 30、22 高；1 行 18 字。
        NoteStyle::Strip => Some(
            div()
                .absolute()
                .left(px(12.))
                .right(px(12.))
                .bottom(px(30.))
                .h(px(22.))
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
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(fs(11.))
                        .text_color(ink)
                        .child(strip_text.clone()),
                ),
        ),
        // B 竖票：132×46、left 24（180 宽卡片上水平居中）、top −46（票底 = 纸顶 y0）。
        // 文字区 −41…−11 整块在夹子之上，下方 11px 留白专门给夹子咬住 → 一个字都不会被横穿。
        // 卡片上方要 ≥50px 空白（纸顶 y86 → 票顶 y40），不够时由 cards.rs 退化成便签。
        NoteStyle::Ticket => {
            // 高度 = 行数×15 + 18：上面 3px 内边距、下面 15px 留给夹子咬（夹子只压 -15…0，
            // 所以文字一行都不会被挡）。1 行 33、2 行 48，比稿子的 46 略高一点点是给咬合区留的。
            let ticket_h = lines as f32 * 15. + 18.;
            Some(div()
                .absolute()
                .left(px(24.))
                .top(px(-ticket_h))
                .w(px(132.))
                .h(px(ticket_h))
                .pt(px(3.))
                .pl(px(10.))
                .pr(px(8.))
                .bg(rgb(NOTE_PAPER))
                .border_1()
                .border_color(rgb(TICKET_EDGE))
                .rounded_tl(rs(3.))
                .rounded_tr(rs(3.))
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
                .line_height(px(15.))
                .text_color(ink)
                .shadow(vec![BoxShadow::new(px(0.), px(2.), hsla(0., 0., 0., 0.10))
                    .blur_radius(px(6.))])
                .child(
                    div()
                        .overflow_hidden()
                        .child(ticket_text.clone()),
                ),
            )
        }
        // C 卡下票根：left 8 right 8（164 宽）、top 198、30 高；2 行 24 字（12/行）。
        // 稿里票是卡片的兄弟层（卡 z 更高、票上缘被纸压 6px）；gpui 子元素总在上层，
        // 这里画在纸下沿，视觉上同样读作「一张压在纸下的票根」。
        NoteStyle::Stub => {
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
            Some(div()
                .absolute()
                // 左右各收 4：票根比稿子的 164 更宽（172），文字一行能多放 1 个字。
                .left(px(4.))
                .right(px(4.))
                .top(px(198.))
                .h(px(stub_h))
                .pt(px(8.))
                .pl(px(10.))
                .pr(px(8.))
                .bg(rgb(NOTE_PAPER))
                .border_1()
                .border_color(rgb(TICKET_EDGE))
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
                .child(knot(false))
                .child(
                    div()
                        .overflow_hidden()
                        .child(stub_text.clone()),
                ),
            )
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

/// 单行截断：按像素宽度累加，放不下就补「…」（便签条用）。
///
/// 与 `wrap_by_width` 同一套字宽口径（中文 11、ASCII 6），区别是这里绝不折行：
/// 便签条只有 22px 高，一折行就会上下溢出错位。
fn truncate_one_line(text: &str, max_w: f32) -> String {
    let width = |c: char| if c.is_ascii() { 6. } else { 11. };
    let mut out = String::new();
    let mut used = 0.;
    for ch in text.chars() {
        let w = width(ch);
        if used + w > max_w {
            // 省略号本身也占地：放不下就先把尾部字删掉，保证整行不越界。
            while let Some(last) = out.chars().next_back() {
                if used + 11. <= max_w {
                    break;
                }
                out.pop();
                used -= width(last);
            }
            out.push('…');
            return out;
        }
        out.push(ch);
        used += w;
    }
    out
}

/// 备注输入条：贴在「被点的那张卡片」下沿（208×34），唯一的输入形态。
///
/// 这里三件事：打开时载入原文、Enter 存盘（`clipboard::set_note`）、渲染那条输入条。
/// 三款常驻展示在 `card_note` 里，互不依赖。
impl LineView {
    /// 打开备注输入条（已有备注就带出来）。
    pub(crate) fn open_note(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let body = clipboard::note_of(id).unwrap_or_default();
        self.note_target = Some(id);
        self.note_bounds = None;
        self.note_at = Some(std::time::Instant::now());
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
        } else if let Some(start) = self.note_at {
            (start.elapsed().as_secs_f32() / 0.12).clamp(0., 1.)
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
        // 卡片 180 宽、条 208 宽：按卡左缘居中后再夹进窗口，左右各留 8。
        let left = (card_left - (BAR_W - 180.) / 2.)
            .clamp(8., (width.as_f32() - BAR_W - 8.).max(8.));
        // 下方空间不够（条高 + 间距 + 24）就翻到卡片上方。
        let below = card_bottom + GAP;
        let flip = below + BAR_H > height.as_f32() - 24.;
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
    use super::truncate_one_line;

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
        // 短文本本来就不截。
        assert!(!truncate_one_line("一二三", 130.).contains('…'));
    }
}
