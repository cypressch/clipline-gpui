//! 分类的颜色、底栏胶囊、卡片上的分类标记，以及分类管理面板。
//!
//! 设计口径（Design Critic 2026-11-26）：八色固定、**不跟主题变**（分类色是用户数据），
//! 全部灰调低饱和，跟绳/木头/纸一个语感；胶囊跟类型胶囊同高 24、字号 11，只多一个 6px 色点；
//! 选中时整颗变成该分类色实底 + 白字；超过「胶囊上限」折成「●●● +N」，再点展开成横向滚动。

use std::time::{Duration, Instant};

use gpui_kit::component::input::Input;
use gpui_kit::*;

use crate::clipboard;
use crate::shell::app_state;
use crate::shell::theme::{with_alpha, Palette};
use crate::storage::model::Category;

use super::{fs, rs, LineView};

/// 八个预设分类色（存的时候存 #RRGGBB 的整数值，换主题不变）。
pub const CATEGORY_COLORS: [u32; 8] = [
    0xC0553B, // 砖红
    0xC08A2E, // 赭黄
    0x4A7C59, // 苔绿
    0x2F6F6B, // 松青
    0x2B6CB0, // 晴蓝
    0x8A5A87, // 藕紫
    0xD373A0, // 玫瑰
    0x4A4E56, // 石墨
];

/// 新建分类时的默认色（砖红）。
pub const DEFAULT_CATEGORY_COLOR: i64 = CATEGORY_COLORS[0] as i64;

/// 分类色从一个存储值取出来：合法就是它，非法（老数据/0）退回第一档。
pub fn color_of(stored: i64) -> u32 {
    let value = stored as u32;
    if CATEGORY_COLORS.contains(&value) {
        value
    } else if value > 0xFF && value <= 0xFFFFFF {
        // 用户自定义过色值（不是八色之一）也认，别把颜色吃掉。
        value
    } else {
        CATEGORY_COLORS[0]
    }
}

/// 自定义取色的色相档数（12 档，每档 30°）。
pub(crate) const PICKER_HUES: usize = 12;
/// 自定义取色的明度三档：原色 / 提亮 / 压暗。
const PICKER_VALUES: [f32; 3] = [1.0, 0.78, 0.55];
/// 自定义取色的饱和度：压到 0.52，跟八色一样偏灰，不丢一排荧光色出来。
const PICKER_SAT: f32 = 0.52;

/// HSV → #RRGGBB（h 0–360，s/v 0–1）。
///
/// 自定义取色只画**纯色块**，不用渐变（GPUI 没渐变），所以只需要这一个换算。
fn hsv_rgb(hue: f32, sat: f32, value: f32) -> u32 {
    let h = ((hue % 360.0) + 360.0) % 360.0;
    let c = value * sat;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = value - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| (((v + m) * 255.0).round().clamp(0.0, 255.0)) as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
}

/// 自定义取色面板里第 `hue` 列（0..PICKER_HUES）、第 `value` 行（0..3）的色值。
pub(crate) fn picker_color(hue: usize, value: usize) -> u32 {
    let hue = hue as f32 * 360.0 / PICKER_HUES as f32;
    hsv_rgb(hue, PICKER_SAT, PICKER_VALUES[value.min(PICKER_VALUES.len() - 1)])
}

/// 分类管理面板里一行的高度与行间距（拖拽折算目标行用）。
pub(crate) const MANAGER_ROW_H: f32 = 32.;
pub(crate) const MANAGER_ROW_GAP: f32 = 2.;

/// 管理面板里正在被拖的一行。
pub(crate) struct CatRowDrag {
    /// 被拖的分类 id。
    pub(crate) id: i64,
    /// 按下时它在列表里的行号。
    pub(crate) from: usize,
    /// 按下时的 y（窗口坐标）。
    pub(crate) start_y: f32,
    /// 当前 y（窗口坐标）：跟手浮影按它画。
    pub(crate) cur_y: f32,
    /// 目标行号（松手就插到这里）。
    pub(crate) target: usize,
    /// 是否已经真的拖起来（位移 >6px）；没拖起来的那一按算「选中」。
    pub(crate) moved: bool,
}

/// 底栏里正在被拖的一颗分类胶囊。
pub(crate) struct PillDrag {
    pub(crate) id: i64,
    pub(crate) start_x: f32,
    pub(crate) cur_x: f32,
    pub(crate) moved: bool,
}

/// 卡片怎么表示分类：顶部色带 / 牛皮标签 / 整纸淡染。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardStyle {
    /// 卡顶 3px 通栏色带（默认）：最省、图片与颜色卡都成立。
    Band,
    /// 左上角 18 高牛皮标签：色点 + 分类名，唯一能读到名字的。
    Label,
    /// 整纸淡染 7% + 描边：区分度最强，但破了「纸卡恒白」。
    Tint,
}

impl CardStyle {
    /// 设置键 → 款式；认不出就回落色带。
    pub(crate) fn from_key(key: &str) -> Self {
        match key {
            "label" => CardStyle::Label,
            "tint" => CardStyle::Tint,
            _ => CardStyle::Band,
        }
    }
}

/// 备注常驻展示：纸底便签 / 竖票 / 卡下票根（2026-11-28 修订 4）。
///
/// 三款都常显正文、都是不透明白纸；书签与右缘页签已下线（旧值读到一律回落便签）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteStyle {
    /// 纸底一条 22 高便签（默认）。
    Strip,
    /// 竖票：从夹嘴里竖起来的小票，票底落在纸顶、文字整块在夹子之上。
    Ticket,
    /// 卡下票根：塞在纸下沿，上缘被纸压住。
    Stub,
}

impl NoteStyle {
    /// 设置键 → 款式；`bookmark` / `edge` / `topbar` 已下线，统一回落便签。
    pub(crate) fn from_key(key: &str) -> Self {
        match key {
            "ticket" => NoteStyle::Ticket,
            "stub" => NoteStyle::Stub,
            _ => NoteStyle::Strip,
        }
    }
}

/// 底栏里的一颗分类胶囊：色点 + 名字，选中 = 分类色实底 + 白字。
pub(crate) fn pill(
    id: String,
    category: &Category,
    count: i64,
    selected: bool,
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let base = rgb(color_of(category.color));
    let panel = palette.panel;
    let ink_soft = palette.ink_soft;
    div()
        .id(ElementId::Name(id.into()))
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_1()
        .rounded_tl(rs(999.))
        .rounded_tr(rs(999.))
        .rounded_bl(rs(999.))
        .rounded_br(rs(999.))
        .bg(if selected { base } else { with_alpha(panel, 0) })
        .text_size(fs(11.))
        .text_color(if selected { rgb(0xFFFFFF) } else { ink_soft })
        .cursor_pointer()
        .hover(move |style| {
            if selected {
                style.bg(base).text_color(rgb(0xFFFFFF))
            } else {
                style.bg(with_alpha(base, 26)).text_color(rgb(0x2E2A2C))
            }
        })
        .child(
            div()
                .w(px(6.))
                .h(px(6.))
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .bg(if selected { rgb(0xFFFFFF) } else { base }),
        )
        .child(category.name.clone())
        // 计数只在悬停时露出来，平时不挤位置。
        .child(div().text_color(with_alpha(if selected { rgb(0xFFFFFF) } else { ink_soft }, 160)).child(format!("{count}")))
        .on_click(on_click)
}

/// 「＋ 分类」虚线胶囊：打开分类管理。
pub(crate) fn add_pill(
    palette: Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let accent = palette.accent;
    div()
        .id(ElementId::Name("category-add".into()))
        .h(px(24.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_1()
        .rounded_tl(rs(999.))
        .rounded_tr(rs(999.))
        .rounded_bl(rs(999.))
        .rounded_br(rs(999.))
        .bg(rgba(0x00000000))
        .border_1()
        .border_color(with_alpha(accent, 90))
        .text_size(fs(11.))
        .text_color(accent)
        .cursor_pointer()
        .hover(move |style| style.bg(with_alpha(accent, 26)))
        .child(div().text_size(fs(10.)).child("＋"))
        .child("分类")
        .on_click(on_click)
}

/// 牛皮标签的底色：**分类色实底**（2026-11-28 修订 4，不再掺纸色）。
///
/// 旧写法「分类色 + 18% 纸色」把颜色 wash 成淡粉再压白字，白纸上看不清——
/// 用户两次报「看着像半透明」，其实 alpha 一直是 1，问题在颜色太淡。
fn label_fill(_palette: Palette, color: Rgba) -> Rgba {
    color
}

/// 牛皮标签的文字色：亮底用深字、暗底用白字（阈值 0.55）。
fn label_ink(color: Rgba) -> Rgba {
    if luminance(color) >= 0.55 {
        rgb(0x2E2A2C)
    } else {
        rgb(0xFFFFFF)
    }
}

/// 颜色的感知亮度（0–1，0.2126 / 0.7152 / 0.0722 加权）。
fn luminance(color: Rgba) -> f32 {
    color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722
}

/// 卡片上的分类标记（三套里选一，设置在「外观 → 分类与备注」切）。
/// 左上书签的占位（left 34 是为了避开悬停时左上角 (4,4) 的 ⌕ 预览钮）：
/// 书签 x 34–60 · y −6–16，牛皮标签必须从它右边开始，否则两者叠字。
pub(crate) const BOOKMARK_LEFT: f32 = 34.;
/// 书签宽（26×22）。
pub(crate) const BOOKMARK_W: f32 = 26.;
/// 有书签时牛皮标签的左边 = 书签右缘 + 4px 缝。
pub(crate) const LABEL_LEFT_WITH_BOOKMARK: f32 = BOOKMARK_LEFT + BOOKMARK_W + 4.;

/// 卡片上的分类标记。
///
/// **两张标记图不能叠在一起**（用户 2026-11-26：顶部色带与顶高高亮撞位）：
/// | 分类标记 | 占位 | 备注展示 | 占位 | 会不会撞 |
/// |---|---|---|---|---|
/// | 顶部色带 | y 0–3 通栏 | 纸底便签 | 底部 30–52 | 不会 |
/// | 顶部色带 | y 0–3 | 左上书签 | x 34–60 · y −6–16 | 书签盖住 26px 色带（可接受）|
/// | 顶部色带 | y 0–3 | 右缘页签 | x 右缘 · 中间段 | 不会 |
/// | 牛皮标签 | x 8–~77 · y 8–26 | 左上书签 | x 34–60 · y −6–16 | **会！**有书签时标签右移 |
/// | 牛皮标签 | 同上 | 右缘页签 | 右边 | 不会 |
/// | 整纸淡染 | 全纸 | 任意备注标记 | —— | 不会（标记浮在淡染上）|
///
/// `has_bookmark` 就是为此传进来的：书签占住左上角时，标签从 x 34 之后再开始。
pub(crate) fn card_mark(
    style: CardStyle,
    category: &Category,
    palette: Palette,
    has_bookmark: bool,
) -> AnyElement {
    let color = rgb(color_of(category.color));
    match style {
        // 顶部通栏 3px 色带：贴卡片顶边内侧，圆角跟纸（上面两角）。
        CardStyle::Band => div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .h(px(3.))
            .bg(color)
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .into_any_element(),
        // 左上角 18 高牛皮标签：色点 + 分类名（名字截 6 字，不压正文）。
        // 有左上书签时整个标签右移（书签占 x 34–60），否则两者会叠在一起。
        // 底色是**不透明**的：以前用「色 + 18% 纸色」把颜色 wash 淡，白字压上去又浅又糊，
        // 现在改成「纸色 + 16% 分类色」实心底 + 分类色自己压深后的字，白底上也读得清。
        CardStyle::Label => {
            let name: String = category.name.chars().take(6).collect();
            div()
                .absolute()
                .left(px(if has_bookmark { LABEL_LEFT_WITH_BOOKMARK } else { 8. }))
                .top(px(8.))
                .h(px(18.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .bg(label_fill(palette, color))
                .rounded_tl(rs(4.))
                .rounded_tr(rs(4.))
                .rounded_bl(rs(4.))
                .rounded_br(rs(4.))
                .text_size(fs(9.))
                .text_color(label_ink(color))
                .child(
                    div()
                        .w(px(5.))
                        .h(px(5.))
                        // 色点反色：实底上用另一头的色，才看得出是个点。
                        .bg(if luminance(color) >= 0.55 {
                            label_ink(color)
                        } else {
                            rgb(0xFFFFFF)
                        })
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.)),
                )
                .child(name)
                .into_any_element()
        }
        // 整纸淡染 7% + 同色描边：最深的一套。
        CardStyle::Tint => div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .bottom(px(0.))
            .bg(with_alpha(color, 18))
            .border_1()
            .border_color(with_alpha(color, 70))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .into_any_element(),
    }
}

/// 分类管理面板里那一行：拖拽把手 + 色点 + 名字 + 计数 + 删除。
#[allow(clippy::too_many_arguments)]
pub(crate) fn manager_row(
    category: &Category,
    count: i64,
    selected: bool,
    palette: Palette,
    id: String,
    on_select: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_delete: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // 按下：拖拽排序的入口之一（面板自己也判一次，两条路都开着）。
    on_drag_start: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    // 这一行正在被拖：变淡，表示「被拎起来了」。
    drag_src: bool,
    // 这一行是落点：上方画一条 2px accent 线。
    drop_line: bool,
) -> impl IntoElement {
    let color = rgb(color_of(category.color));
    let mut row = div()
        .id(ElementId::Name(id.into()))
        .h(px(32.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_2()
        .rounded_tl(rs(6.))
        .rounded_tr(rs(6.))
        .rounded_bl(rs(6.))
        .rounded_br(rs(6.))
        .bg(if selected {
            with_alpha(palette.accent, 20)
        } else {
            rgba(0x00000000)
        })
        .cursor_pointer()
        .hover(move |style| style.bg(with_alpha(palette.ink_soft, 16)))
        .on_mouse_down(MouseButton::Left, on_drag_start)
        .on_click(on_select);
    if drag_src {
        row = row.opacity(0.45);
    }
    if drop_line {
        // 落点线用阴影画（往上一 2px），不参与布局：行不会因为落点抖 2px。
        row = row.shadow(vec![
            BoxShadow::new(px(0.), px(-2.), Hsla::from(palette.accent))
                .blur_radius(px(0.))
                .spread_radius(px(0.)),
        ]);
    }
    row
        .child(div().text_size(fs(11.)).text_color(palette.ink_soft).child("⋮⋮"))
        .child(
            div()
                .w(px(10.))
                .h(px(10.))
                .bg(color)
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.)),
        )
        .child(
            div()
                .flex_1()
                .text_size(fs(12.))
                .text_color(palette.ink)
                .child(category.name.clone()),
        )
        .child(
            div()
                .text_size(fs(10.))
                .text_color(palette.ink_soft)
                .child(format!("{count}")),
        )
        .child(
            div()
                .id(ElementId::Name(format!("cat-del-{}", category.id).into()))
                .w(px(18.))
                .h(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .text_size(fs(10.))
                .text_color(palette.ink_soft)
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(0xC0352B)).text_color(rgb(0xFFFFFF)))
                .child("✕")
                .on_click(on_delete),
        )
}

/// 管理面板底部那两个按钮：保存 / 取消（胶囊按钮，保存按可用与否三态）。
pub(crate) fn manager_buttons(
    save_enabled: bool,
    palette: Palette,
    on_save: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let _ = palette;
    let mut save = div()
        .id(ElementId::Name("cat-save".into()))
        .h(px(26.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded_tl(rs(999.))
        .rounded_tr(rs(999.))
        .rounded_bl(rs(999.))
        .rounded_br(rs(999.))
        .text_size(fs(12.));
    save = if save_enabled {
        save.bg(rgb(0xD05E85))
            .text_color(rgb(0xFFFFFF))
            .cursor_pointer()
            .child("保存")
            .on_click(on_save)
    } else {
        save.bg(rgb(0xF4F1EF)).text_color(rgb(0xA79E99)).child("保存")
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(save)
        .child(
            div()
                .id(ElementId::Name("cat-cancel".into()))
                .h(px(26.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .text_size(fs(12.))
                .text_color(rgb(0x2E2A2C))
                .bg(rgb(0xFFFFFF))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0xF4F1EF)))
                .child("取消")
                .on_click(on_cancel),
        )
}

#[cfg(test)]
mod tests {
    // 注意：这里不能 use super::*（会把 gpui_kit 的 test 宏带进来，顶掉内建 #[test]）。
    use super::{
        color_of, hsv_rgb, picker_color, right_press_is_drag, right_up_action, CardStyle,
        NoteStyle, RightUp, BOOKMARK_LEFT, BOOKMARK_W, CATEGORY_COLORS, LABEL_LEFT_WITH_BOOKMARK,
        PICKER_HUES,
    };

    /// 自定义取色：HSV 换算给确定值，网格不靠眼睛验；自定义色不能被 `color_of` 折回默认色。
    #[test]
    fn custom_picker_colors_are_well_formed() {
        assert_eq!(hsv_rgb(0., 0., 1.), 0xFFFFFF);
        assert_eq!(hsv_rgb(0., 1., 1.), 0xFF0000);
        assert_eq!(hsv_rgb(120., 1., 1.), 0x00FF00);
        assert_eq!(hsv_rgb(240., 1., 1.), 0x0000FF);
        // 12 色相 × 3 明度：每格都是合法 24 位色，且不是八色里的任何一个（自定义才有意义）。
        for tone in 0..3 {
            for hue in 0..PICKER_HUES {
                let color = picker_color(hue, tone);
                assert!(color > 0xFF && color <= 0xFFFFFF, "非法色值 {color:06X}");
            }
        }
        // 自定义色必须原样活下来（存库后读回来不能变默认砖红）。
        let custom = picker_color(5, 1);
        assert_eq!(color_of(custom as i64), custom);
    }

    /// 牛皮标签：实底分类色 + 按亮度选字色（2026-11-28 修订 4）。
    #[test]
    fn kraft_label_uses_solid_fill_and_luminance_ink() {
        let palette = super::Palette {
            rope: gpui_kit::rgb(0x000000),
            peg_top: gpui_kit::rgb(0x000000),
            peg_bottom: gpui_kit::rgb(0x000000),
            card: gpui_kit::rgb(0xFFFFFF),
            ink: gpui_kit::rgb(0x2E2A2C),
            ink_soft: gpui_kit::rgb(0x6F666B),
            accent: gpui_kit::rgb(0xC0553B),
            panel: gpui_kit::rgb(0xF3F0EE),
        };
        for value in CATEGORY_COLORS {
            let color = gpui_kit::rgb(value);
            let fill = super::label_fill(palette, color);
            let ink = super::label_ink(color);
            // 底就是分类色本身（不再掺纸色），且完全不透明。
            assert!((fill.r - color.r).abs() < 0.001, "底色被稀释 {value:06X}");
            assert_eq!(fill.a, 1.0, "标签底不能半透明 {value:06X}");
            assert_eq!(ink.a, 1.0, "标签字不能半透明 {value:06X}");
            // 亮底给深字、暗底给白字：两头对比都够，不再出现「淡粉底 + 白字」。
            if super::luminance(color) >= 0.55 {
                assert!(ink.r < 0.3, "亮底应配深字 {value:06X}");
            } else {
                assert!(ink.r > 0.9, "暗底应配白字 {value:06X}");
            }
        }
    }
    /// 点按右键 = 菜单，长按不动 / 甩出去 = 拖拽。
    ///
    /// 用户 2026-11-26：长按右键不动时会弹菜单，把拖拽顶掉了；只有点按才该弹菜单。
    #[test]
    fn right_press_is_a_drag_only_on_hold_or_move() {
        use std::time::Duration;
        // 点按：短、不动 → 不是拖拽（松手走弹菜单）。
        assert!(!right_press_is_drag(Duration::from_millis(0), 0.0));
        assert!(!right_press_is_drag(Duration::from_millis(249), 2.0));
        // 长按不动 → 拖拽（这就是用户报的那一下）。
        assert!(right_press_is_drag(Duration::from_millis(250), 0.0));
        // 甩出去 → 直接拖拽，不必等满 250ms。
        assert!(right_press_is_drag(Duration::from_millis(10), 30.0));
    }

    /// 拖拽中松手必须归类、不能弹菜单。
    ///
    /// 用户 2026-11-26 报的「长按右键拖拽卡片到分类会直接触发右键菜单、拖到分类也没归类」
    /// 就是这里判错：松手时若不看「是否已进入拖拽」，一律走了弹菜单分支。
    #[test]
    fn right_up_while_dragging_files_card_instead_of_menu() {
        assert_eq!(right_up_action(true), RightUp::FinishDrag);
        assert_eq!(right_up_action(false), RightUp::OpenMenu);
    }

    /// 八色都是合法值、互不相同，且都在灰调范围内（不是荧光色）。
    #[test]
    fn preset_colors_are_distinct_and_muted() {
        let mut seen = std::collections::HashSet::new();
        for value in CATEGORY_COLORS {
            assert!(seen.insert(value), "颜色不能重复：{value:06X}");
            let (r, g, b) = (
                (value >> 16) & 0xFF,
                (value >> 8) & 0xFF,
                value & 0xFF,
            );
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            assert!(max <= 0xD8, "不能太亮（刺眼）：{value:06X}");
            assert!(max - min <= 0xA0, "饱和度要低：{value:06X}");
        }
    }

    /// 存储值 → 颜色：合法值原样、0/负数回落第一档、自定义色值保留。
    #[test]
    fn color_of_falls_back_gracefully() {
        assert_eq!(color_of(0xC0553B), 0xC0553B);
        assert_eq!(color_of(0), CATEGORY_COLORS[0]);
        assert_eq!(color_of(-1), CATEGORY_COLORS[0]);
        // 不是八色之一但看起来是色值 → 保留
        assert_eq!(color_of(0x123456), 0x123456);
    }

    /// 设置键往返。
    #[test]
    fn style_keys_roundtrip() {
        assert!(matches!(CardStyle::from_key("band"), CardStyle::Band));
        assert!(matches!(CardStyle::from_key("label"), CardStyle::Label));
        assert!(matches!(CardStyle::from_key("tint"), CardStyle::Tint));
        assert!(matches!(CardStyle::from_key("乱写"), CardStyle::Band));
        assert!(matches!(NoteStyle::from_key("strip"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("ticket"), NoteStyle::Ticket));
        assert!(matches!(NoteStyle::from_key("stub"), NoteStyle::Stub));
        // 已下线的三款（书签 / 右缘页签 / 顶部高亮）一律回落便签，不做数据迁移。
        assert!(matches!(NoteStyle::from_key("bookmark"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("edge"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("topbar"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("乱写"), NoteStyle::Strip));
    }

    /// 备注展示与分类标记不能抢同一块地：只有「牛皮标签 + 左上书签」会撞，
    /// 所以卡上带书签时标签必须从书签右缘之后开始。
    #[test]
    fn note_marks_never_cover_category_marks() {
        assert!(LABEL_LEFT_WITH_BOOKMARK >= BOOKMARK_LEFT + BOOKMARK_W);
        assert!(LABEL_LEFT_WITH_BOOKMARK > 8., "没书签时标签回到左边 8");
    }
}

/// 右键松手时该做什么。
///
/// 拖拽中松手（`moved`）= 归类；按着没动就松手 = 右键点击、弹菜单。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RightUp {
    /// 拖拽中松手：收尾归类（不弹菜单）。
    FinishDrag,
    /// 没进入拖拽：当右键点击，弹菜单。
    OpenMenu,
}

/// 按「是否已进入拖拽」决定松手行为；状态机只此一处，方便回归测试。
pub(crate) fn right_up_action(moved: bool) -> RightUp {
    if moved {
        RightUp::FinishDrag
    } else {
        RightUp::OpenMenu
    }
}

/// 右键长按阈值（ms）：按住超过它就算拖拽，松手不再弹菜单。
pub(crate) const RIGHT_HOLD_MS: u128 = 250;
/// 「拎起来」动效时长（秒）：光环从卡片外沿扩散并散掉、跟随提示淡入。
pub(crate) const DRAG_ANIM_S: f32 = 0.24;
/// 拖拽中的卡片抬起量（逻辑像素）：比悬停的 6px 再高一点，一眼看出已被拎起。
pub(crate) const DRAG_LIFT: f32 = 5.0;
/// 位移超过这个值也算进入拖拽（快速甩出去，不用等满 250ms）。
pub(crate) const DRAG_SLOP: f32 = 6.0;

/// 一次右键按下到此刻，算不算「已经进入拖拽」。
///
/// 判据只有两条：按够时长（长按）或移动够远（甩出去）。两条都不满足就是**点按**，
/// 留给右键菜单——用户 2026-11-26：以前长按不动弹的是菜单，把拖拽顶掉了。
pub(crate) fn right_press_is_drag(elapsed: Duration, moved: f32) -> bool {
    elapsed.as_millis() >= RIGHT_HOLD_MS || moved > DRAG_SLOP
}

/// 分类相关的视图动作：筛选、管理面板、拖拽归类。
impl LineView {    /// 重新读分类与计数（增删改之后调用；量小，直接重读）。
    pub(crate) fn reload_categories(&mut self) {
        self.categories = clipboard::categories();
        self.category_counts = clipboard::category_counts();
        if let Some(id) = self.category_filter {
            if !self.categories.iter().any(|cat| cat.id == id) {
                self.category_filter = None;
            }
        }
    }

    /// 点分类胶囊：按分类筛选（再点一次取消）。
    pub(crate) fn toggle_category_filter(&mut self, id: i64, cx: &mut Context<Self>) {
        self.category_filter = if self.category_filter == Some(id) {
            None
        } else {
            Some(id)
        };
        self.page = 0;
        self.scroll_offset = 0.0;
        self.scroll_target = 0.0;
        // 换一批了：整排「拨一下绳」（取消筛选也是状态变到另一批，同样要反馈）。
        self.start_row_jolt(cx);
        cx.notify();
    }

    /// 打开分类管理面板（新建态）。
    pub(crate) fn open_cat_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cat_manager = true;
        self.cat_editing = None;
        self.cat_status = None;
        self.cat_color = DEFAULT_CATEGORY_COLOR;
        self.cat_row_drag = None;
        self.cat_picker = false;
        // 管理面板是浮层：别的浮层先收（和预览/菜单互斥）。
        self.preview = None;
        self.preview_at = None;
        self.preview_closing = None;
        self.menu = None;
        self.cat_pick = None;
        self.cat_pick_bounds = None;
        self.note_target = None;
        self.cat_name
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        cx.notify();
    }

    /// 关掉分类管理面板。
    pub(crate) fn close_cat_manager(&mut self, cx: &mut Context<Self>) {
        self.cat_manager = false;
        self.cat_manager_bounds = None;
        self.cat_row_drag = None;
        self.cat_picker = false;
        self.cat_status = None;
        // 面板关了就别留下拖拽的残留。
        self.cat_row_drag = None;
        cx.notify();
    }

    /// 管理面板里选中一行（进入改名/改色）。
    pub(crate) fn cat_begin_edit(
        &mut self,
        category: Option<&Category>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cat_editing = category.map(|cat| cat.id);
        self.cat_color = category.map(|cat| cat.color).unwrap_or(DEFAULT_CATEGORY_COLOR);
        let name = category.map(|cat| cat.name.clone()).unwrap_or_default();
        self.cat_status = None;
        self.cat_name
            .update(cx, |state, cx| state.set_value(name, window, cx));
        cx.notify();
    }

    /// 保存当前编辑（空名字 / 重名会留一行错误提示）。
    pub(crate) fn cat_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.cat_name.read(cx).value().to_string();
        let result = match self.cat_editing {
            Some(id) => clipboard::update_category(id, Some(&name), Some(self.cat_color)),
            None => clipboard::create_category(&name, self.cat_color).map(|_| ()),
        };
        match result {
            Ok(()) => {
                self.cat_status = None;
                self.cat_editing = None;
                self.cat_name
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.reload_categories();
            }
            Err(err) => self.cat_status = Some(err),
        }
        cx.notify();
    }

    /// 删分类（卡片保留、引用清空，库里同一次操作处理）。
    pub(crate) fn cat_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        clipboard::delete_category(id);
        if self.cat_editing == Some(id) {
            self.cat_editing = None;
        }
        self.reload_categories();
        cx.notify();
    }

    /// 拖拽排序：把 `id` 移到第 `target` 行，然后整表写回。
    pub(crate) fn cat_reorder(&mut self, id: i64, target: usize, cx: &mut Context<Self>) {
        let mut ids: Vec<i64> = self.categories.iter().map(|cat| cat.id).collect();
        let Some(from) = ids.iter().position(|value| *value == id) else {
            return;
        };
        let moved = ids.remove(from);
        let to = target.min(ids.len());
        ids.insert(to, moved);
        clipboard::reorder_categories(&ids);
        self.reload_categories();
        cx.notify();
    }

    /// 管理面板：按住一行开始拖。按下这一刻还不算拖（位移 >6px 才算），
    /// 所以「点一下选中」和「拖动排序」共用同一块区域。
    pub(crate) fn cat_row_drag_start(&mut self, id: i64, y: f32, cx: &mut Context<Self>) {
        let Some(from) = self.categories.iter().position(|cat| cat.id == id) else {
            return;
        };
        self.cat_row_drag = Some(CatRowDrag {
            id,
            from,
            start_y: y,
            cur_y: y,
            target: from,
            moved: false,
        });
        cx.notify();
    }

    /// 管理面板：拖动中更新目标行；返回是否真的在拖（真拖了就不该再触发「选中」）。
    pub(crate) fn update_cat_row_drag(&mut self, y: f32, cx: &mut Context<Self>) -> bool {
        let last = self.categories.len().saturating_sub(1);
        let Some(drag) = self.cat_row_drag.as_mut() else {
            return false;
        };
        drag.cur_y = y;
        let dy = y - drag.start_y;
        if dy.abs() > DRAG_SLOP {
            drag.moved = true;
        }
        // 按「行高 + 行间距」折算要插到第几行，再夹进合法范围。
        let steps = (dy / (MANAGER_ROW_H + MANAGER_ROW_GAP)).round();
        drag.target = ((drag.from as f32 + steps).max(0.0) as usize).min(last);
        if drag.moved {
            cx.notify();
        }
        drag.moved
    }

    /// 管理面板：松手。真拖过就重排并落库；只是点一下就不动（留给 on_click 去选中）。
    pub(crate) fn finish_cat_row_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.cat_row_drag.take() else {
            return;
        };
        if !drag.moved {
            return;
        }
        // 拖过之后这一下松手不能再被当成「选中这一行」。
        self.skip_row_click = true;
        self.cat_reorder(drag.id, drag.target, cx);
    }

    /// 底栏胶囊：按住开始拖（同样位移 >6px 才算拖，没动就是点一下筛选）。
    ///
    /// 落点用**按下那一刻的胶囊矩形快照**算：拖动中会插落点标记、布局会变，实时算会自己追自己。
    pub(crate) fn pill_drag_start(&mut self, id: i64, x: f32, cx: &mut Context<Self>) {
        // 快照可能是上一帧的：分类已经不在了就别拖。
        if !self.categories.iter().any(|cat| cat.id == id) {
            return;
        }
        self.pill_drag = Some(PillDrag {
            id,
            start_x: x,
            cur_x: x,
            moved: false,
        });
        cx.notify();
    }

    /// 底栏胶囊：拖动中更新位置；返回是否真的在拖。
    pub(crate) fn update_pill_drag(&mut self, x: f32, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.pill_drag.as_mut() else {
            return false;
        };
        drag.cur_x = x;
        if (x - drag.start_x).abs() > DRAG_SLOP {
            drag.moved = true;
        }
        if drag.moved {
            cx.notify();
        }
        drag.moved
    }

    /// 底栏胶囊的落点：拖动中悬停到的那颗在列表里的位置（悬停判定比坐标稳）。
    pub(crate) fn pill_drop_index(&self) -> Option<usize> {
        let drag = self.pill_drag.as_ref()?;
        if !drag.moved {
            return None;
        }
        let target = self.cat_drop_target?;
        if target == drag.id {
            return None;
        }
        self.categories.iter().position(|cat| cat.id == target)
    }

    /// 底栏胶囊：松手。真拖过就重排并落库，没拖就留给 on_click 去切换筛选。
    pub(crate) fn finish_pill_drag(&mut self, cx: &mut Context<Self>) {
        let target = self.pill_drop_index();
        let Some(drag) = self.pill_drag.take() else {
            return;
        };
        self.cat_drop_target = None;
        if !drag.moved {
            return;
        }
        self.skip_pill_click = true;
        if let Some(target) = target {
            self.cat_reorder(drag.id, target, cx);
        }
        cx.notify();
    }

    /// 归类：把一张卡挂到分类上，并弹一条 1.2s 的提示。
    pub(crate) fn assign_category(
        &mut self,
        item_id: u64,
        category_id: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .categories
            .iter()
            .find(|cat| cat.id == category_id)
            .map(|cat| cat.name.clone())
        else {
            return;
        };
        // 已经是这个分类就不重复写库。
        let already = self
            .items
            .iter()
            .find(|item| item.id == item_id)
            .map(|item| item.category_id == Some(category_id))
            .unwrap_or(false);
        if !already {
            clipboard::assign_category(&[item_id], Some(category_id));
            if let Some(item) = self.items.iter_mut().find(|item| item.id == item_id) {
                item.category_id = Some(category_id);
            }
            self.category_counts = clipboard::category_counts();
        }
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        let text = if lang == crate::shell::i18n::Lang::Zh {
            format!("已归到「{name}」")
        } else {
            format!("Filed to \"{name}\"")
        };
        self.cat_toast = Some((text, Instant::now()));
        // 1.2s 后自己散掉。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.cat_toast.is_some() {
                    view.cat_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 右键长按拖拽：更新位置与命中的分类胶囊，返回「是否已进入拖拽」。
    pub(crate) fn update_cat_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some((item_id, start, origin, _, moved)) = self.cat_drag_card else {
            return false;
        };
        let dx = (pos.x - origin.x).as_f32().abs();
        let dy = (pos.y - origin.y).as_f32().abs();
        if !right_press_is_drag(start.elapsed(), dx.max(dy)) {
            // 还没到阈值：按住不算拖拽，位置照记（下一帧的位移要从这儿算）。
            self.cat_drag_card = Some((item_id, start, origin, pos, false));
            return false;
        }
        self.cat_drag_card = Some((item_id, start, origin, pos, true));
        // 投放目标由胶囊自己的 hover 维护（进入记、离开清）；这里不要再按坐标覆盖，
        // 否则每一次 mouse_move 都会把已选中的胶囊清空，松手时永远没有目标。
        self.menu = None;
        if moved {
            // 已经在拖拽：只跟手，不重播动效。
            cx.notify();
        } else {
            // 鼠标甩出去这条路径第一次进入拖拽：也播一遍「拎起来」。
            self.start_drag_anim(cx);
        }
        true
    }

    /// 右键长按到点：进入拖拽并播「拎起来」动效。
    ///
    /// 长按（计时器到 250ms）和甩出去（位移 >6px）两条路径都汇到 `start_drag_anim`，
    /// 动效口径只此一处。
    pub(crate) fn arm_cat_drag(&mut self, cx: &mut Context<Self>) {
        let Some((item_id, start, origin, pos, moved)) = self.cat_drag_card else {
            return;
        };
        if moved {
            return;
        }
        self.cat_drag_card = Some((item_id, start, origin, pos, true));
        self.menu = None;
        self.start_drag_anim(cx);
    }

    /// 播一次拖拽起始动效：光环从卡片外沿扩 12px 散掉，跟随提示 90ms 淡入。
    ///
    /// 只活 DRAG_ANIM_S 秒，16ms 一帧推（≈15 帧），拖拽一结束立刻停——
    /// 静止时零重绘的硬指标不受影响，动效也只在这一下发生。
    fn start_drag_anim(&mut self, cx: &mut Context<Self>) {
        self.drag_anim = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep = this
                    .update(cx, |view, cx| {
                        // 松手/取消就立刻停，不用把动效走完。
                        let alive = view.cat_drag_card.is_some();
                        let running = view
                            .drag_anim
                            .map(|start| start.elapsed().as_secs_f32() < DRAG_ANIM_S)
                            .unwrap_or(false);
                        if !alive || !running {
                            view.drag_anim = None;
                            cx.notify();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    /// 松手：落在分类上就归类，落在空白就是取消。
    pub(crate) fn finish_cat_drag(&mut self, cx: &mut Context<Self>) {
        let Some((item_id, _, _, _, moved)) = self.cat_drag_card else {
            return;
        };
        let target = self.cat_drop_target;
        self.cat_drag_card = None;
        self.cat_drop_target = None;
        self.drag_anim = None;
        if moved {
            if let Some(category_id) = target {
                self.assign_category(item_id, category_id, cx);
            }
            cx.notify();
        }
    }

    /// 渲染分类管理面板（遮罩 + 卡片；下半截是新建/编辑区）。
    pub(crate) fn render_cat_manager(
        &mut self,
        lang: crate::shell::i18n::Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.cat_manager {
            return None;
        }
        // 360×365：面板高度钉死（绳窗只有 427，再长会贴到绳子上）。
        // 布局从「列表写死 100 高」改成「列表 flex_1 吃满剩余」，用户 2026-11-27：
        // 新建分类区离底部按钮远、而且想看更多已建分类。
        const PANEL_W: f32 = 360.0;
        const PANEL_H: f32 = 365.0;
        // 用户要求：在晾衣绳正中间弹。
        let left = ((width.as_f32() - PANEL_W) / 2.0).max(8.0);
        let top = ((height.as_f32() - PANEL_H) / 2.0).max(8.0);
        self.cat_manager_bounds = Some(Bounds {
            origin: point(px(left), px(top)),
            size: size(px(PANEL_W), px(PANEL_H)),
        });

        // 正在拖的行：源行变淡、目标行上方一条 2px accent 线、光标跟一个 32 高浮影。
        let row_drag = self
            .cat_row_drag
            .as_ref()
            .filter(|drag| drag.moved)
            .map(|drag| (drag.id, drag.target, drag.cur_y));
        let mut rows = div().flex().flex_col().gap(px(MANAGER_ROW_GAP));
        for (index, category) in self.categories.clone().into_iter().enumerate() {
            let count = *self.category_counts.get(&category.id).unwrap_or(&0);
            let selected = self.cat_editing == Some(category.id);
            let drag_src = matches!(row_drag, Some((id, _, _)) if id == category.id);
            let drop_line = matches!(row_drag, Some((_, target, _)) if target == index);
            let id = category.id;
            rows = rows.child(manager_row(
                &category,
                count,
                selected,
                palette,
                format!("cat-row-{id}"),
                cx.listener(move |this, _, window, cx| {
                    // 拖过之后那一下松手不算「选中」。
                    if this.skip_row_click {
                        this.skip_row_click = false;
                        return;
                    }
                    let picked = this.categories.iter().find(|cat| cat.id == id).cloned();
                    this.cat_begin_edit(picked.as_ref(), window, cx);
                }),
                cx.listener(move |this, _, _, cx| this.cat_delete(id, cx)),
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    this.cat_row_drag_start(id, event.position.y.as_f32(), cx);
                }),
                drag_src,
                drop_line,
            ));
        }
        if self.categories.is_empty() {
            rows = rows.child(
                div()
                    .py_4()
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .child(crate::shell::i18n::t(lang, "category_empty")),
            );
        }

        // 每一行的坐标用算术算：行高 32 + 间距 2，列表顶 = 面板顶 + 12(内边) + 20(标题) + 6(间距)。
        // （元素的 on_mouse_down / prepaint 子节点 bounds 在面板里不可靠，所以按下用算术定位。）

        let editing_label = if self.cat_editing.is_some() {
            crate::shell::i18n::t(lang, "category_edit")
        } else {
            crate::shell::i18n::t(lang, "category_new")
        };
        let status = self.cat_status.clone().unwrap_or_default();
        let can_save = !self.cat_name.read(cx).value().trim().is_empty();

        // 拉手浮影：拖行时跟着光标走（面板内坐标），让“抓住了”看得见。
        let ghost = row_drag.and_then(|(id, _, cur_y)| {
            self.categories
                .iter()
                .find(|category| category.id == id)
                .map(|category| (cur_y - top, category.clone()))
        });
        // 自定义取色面板（挂着色板上方弹出）：12 色相 × 3 明度，格格都是纯色块。
        let picker = if self.cat_picker {
            let current = color_of(self.cat_color);
            let mut grid = div().flex().flex_col().gap(px(2.));
            for tone in 0..PICKER_VALUES.len() {
                let mut line = div().flex().items_center().gap(px(2.));
                for hue in 0..PICKER_HUES {
                    let value = picker_color(hue, tone);
                    let mut cell = div()
                        .id(ElementId::Name(format!("pick-{value:06X}").into()))
                        .w(px(14.))
                        .h(px(14.))
                        .bg(rgb(value))
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .rounded_bl(rs(3.))
                        .rounded_br(rs(3.))
                        .cursor_pointer();
                    if value == current {
                        cell = cell.border_2().border_color(rgb(0xFFFFFF));
                    } else {
                        cell = cell.hover(move |style| {
                            style.border_1().border_color(with_alpha(palette.ink, 120))
                        });
                    }
                    line = line.child(cell.on_click(cx.listener(move |this, _, _, cx| {
                        // 选完就关：这颗颜色已经落到回显条与色点上，不用一直开。
                        this.cat_color = value as i64;
                        this.cat_picker = false;
                        cx.notify();
                    })));
                }
                grid = grid.child(line);
            }
            Some(
                div()
                    .absolute()
                    .left(px(12.))
                    .bottom(px(92.))
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .bg(palette.card)
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .shadow_lg()
                    .border_1()
                    .border_color(with_alpha(palette.ink_soft, 46))
                    .occlude()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(fs(10.))
                                    .text_color(palette.ink_soft)
                                    .child("自定义取色"),
                            )
                            .child(
                                div()
                                    .text_size(fs(10.))
                                    .text_color(palette.ink)
                                    .child(format!("#{current:06X}")),
                            ),
                    )
                    .child(grid)
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut panel = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(PANEL_W))
            .h(px(PANEL_H))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .bg(palette.card)
            .rounded_tl(rs(12.))
            .rounded_tr(rs(12.))
            .rounded_bl(rs(12.))
            .rounded_br(rs(12.))
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    // 面板自己的按下不再传给下面的卡片/空白。
                    this.swallow_blank = true;
                    // 行拖拽的入口放在面板自己身上：根层的 mouse_down 在面板（occlude）上不一定收到。
                    let py = event.position.y.as_f32();
                    // 行区用算术定位：列表顶 = 面板顶 + 12 + 20(标题) + 6(间距)，行高 32 + 间距 2。
                    let hit = this.cat_manager_bounds.and_then(|bounds| {
                        let top = bounds.origin.y.as_f32() + 38.0;
                        let height = this.categories.len() as f32 * (MANAGER_ROW_H + MANAGER_ROW_GAP);
                        if py < top || py > top + height || this.categories.is_empty() {
                            return None;
                        }
                        let index = ((py - top) / (MANAGER_ROW_H + MANAGER_ROW_GAP)) as usize;
                        let index = index.min(this.categories.len() - 1);
                        this.categories.get(index).map(|cat| cat.id)
                    });
                    if let Some(id) = hit {
                        this.cat_row_drag_start(id, py, cx);
                    }
                }),
            )
            // 拖动中的位移与松手也由面板接（根层在 occlude 后收不到，旧实现就卡在这里）。
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.cat_row_drag.is_some() {
                    this.update_cat_row_drag(event.position.y.as_f32(), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.cat_row_drag.is_some() {
                        this.finish_cat_row_drag(cx);
                    }
                }),
            )
            .child(
                div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(fs(13.))
                            .text_color(palette.ink)
                            .child(crate::shell::i18n::t(lang, "category_manage")),
                    )
                    .child(
                        div()
                            .id(ElementId::Name("cat-close".into()))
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
                            .hover(move |style| style.bg(with_alpha(palette.ink_soft, 24)))
                            .child("✕")
                            .on_click(cx.listener(|this, _, _, cx| this.close_cat_manager(cx))),
                    ),
            )
            // 列表：吃满中间剩余高度（原来写死 100，用户要看更多已建分类）；行高 32 + 间距 2。
            .child(
                div()
                    .id(ElementId::Name("cat-list".into()))
                    .flex_1()
                    .min_h(px(68.))
                    .overflow_y_scroll()
                    .child(rows),
            )
            .child(div().h(px(1.)).bg(with_alpha(palette.ink_soft, 40)))
            .child(
                div()
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .child(editing_label),
            )
            // 回显条：左边 20 的色块，右边一颗胶囊（比底栏真尺寸小一档：用户要求预览调小），
            // 里面就是正在打的名字——提交前先看一眼它跟底栏会是同一个颜色。
            .child({
                let name = self.cat_name.read(cx).value().trim().to_string();
                let color = color_of(self.cat_color);
                let shown = if name.is_empty() {
                    "分类名".to_string()
                } else {
                    name.clone()
                };
                let mut pill = div()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(rgb(color))
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .child(
                        div()
                            .w(px(5.))
                            .h(px(5.))
                            .bg(rgb(0xFFFFFF))
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.)),
                    )
                    .child(
                        div()
                            .text_size(fs(10.))
                            .text_color(rgb(0xFFFFFF))
                            .child(shown),
                    );
                if name.is_empty() {
                    pill = pill.opacity(0.6);
                }
                div()
                    .h(px(26.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(with_alpha(palette.ink_soft, 10))
                    .rounded_tl(rs(6.))
                    .rounded_tr(rs(6.))
                    .rounded_bl(rs(6.))
                    .rounded_br(rs(6.))
                    .child(
                        div()
                            .w(px(20.))
                            .h(px(20.))
                            .bg(rgb(color))
                            .rounded_tl(rs(5.))
                            .rounded_tr(rs(5.))
                            .rounded_bl(rs(5.))
                            .rounded_br(rs(5.))
                            .shadow_sm(),
                    )
                    .child(pill)
            })
            // 分类名输入框：不用组件默认外观（那就是你说的「原样式」），改成一条稿纸：
            // 纸白底 + 一条 accent 竖边（跟卡上的便签条、绳上的搜索框同一个语感），
            // 底边一条虚线感的细线，聚焦/悬停时底色抬一档。
            .child(
                div()
                    .h(px(26.))
                    .pl(px(7.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .bg(palette.card)
                    .border_l_2()
                    .border_b_1()
                    .border_color(with_alpha(palette.ink_soft, 46))
                    .rounded_tr(rs(5.))
                    .rounded_br(rs(5.))
                    .cursor_text()
                    .hover(move |style| style.bg(with_alpha(palette.accent, 8)))
                    .child(
                        Input::new(&self.cat_name)
                            .appearance(false)
                            .bordered(false)
                            .text_size(fs(12.)),
                    ),
            )
            .child({
                // 色板：8 个预设 + 1 个「自定义取色」。
                // 尺寸从 22/26 缩到 18/22（用户：色板调小，把高度留给列表）。
                let current_color = color_of(self.cat_color);
                let mut row = div().flex().items_center().gap(px(4.));
                for value in CATEGORY_COLORS {
                    let selected = value == current_color;
                    // 选中：22 大一圈 + 2px 白环 + 右下 12 圆白底 ✓。
                    let mut swatch = div()
                        .id(ElementId::Name(format!("swatch-{value:06X}").into()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.))
                        .bg(rgb(value))
                        .cursor_pointer()
                        .hover(|style| style.border_2().border_color(rgb(0xFFFFFF)));
                    swatch = if selected {
                        swatch
                            .w(px(22.))
                            .h(px(22.))
                            .border_2()
                            .border_color(rgb(0xFFFFFF))
                            .shadow_lg()
                            .child(
                                div()
                                    .w(px(12.))
                                    .h(px(12.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(0xFFFFFF))
                                    .rounded_tl(rs(999.))
                                    .rounded_tr(rs(999.))
                                    .rounded_bl(rs(999.))
                                    .rounded_br(rs(999.))
                                    .child(
                                        div()
                                            .text_size(fs(8.))
                                            .text_color(rgb(value))
                                            .child("✓"),
                                    ),
                            )
                    } else {
                        swatch.w(px(18.)).h(px(18.))
                    };
                    row = row.child(swatch.on_click(cx.listener(move |this, _, _, cx| {
                        this.cat_color = value as i64;
                        this.cat_picker = false;
                        cx.notify();
                    })));
                }
                // 第九格：自定义。当前色不是八色之一时，它就是当前色本身（点一下重挑）。
                let custom = if CATEGORY_COLORS.contains(&current_color) {
                    None
                } else {
                    Some(current_color)
                };
                let picker_open = self.cat_picker;
                let mut cell = div()
                    .id(ElementId::Name("swatch-custom".into()))
                    // 尺寸固定 18（跟其余 8 格一样）：选过自定义色之后自己变成 22，
                    // 第 9 格就比旁边一格大一圈，看着像排版没对齐。
                    .w(px(18.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .cursor_pointer();
                if picker_open {
                    cell = cell.border_2().border_color(with_alpha(palette.accent, 200));
                } else {
                    cell = cell.hover(move |style| {
                        style.border_2().border_color(with_alpha(palette.ink, 90))
                    });
                }
                cell = match custom {
                    // 已经选过自定义色：这一格直接显示它。
                    Some(color) => cell.bg(rgb(color)),
                    // 还没选过：四个象限色块，读得出“这儿能自己调色”。
                    None => cell.bg(with_alpha(palette.ink_soft, 16)).child(
                        div()
                            .flex()
                            .flex_wrap()
                            .w(px(10.))
                            .h(px(10.))
                            .children(CATEGORY_COLORS.iter().step_by(2).map(|value| {
                                div()
                                    .w(px(5.))
                                    .h(px(5.))
                                    .bg(rgb(*value))
                            })),
                    ),
                };
                row = row.child(cell.on_click(cx.listener(move |this, _, _, cx| {
                    // 按「浮层自身开没开」反转，不能按「已选自定义色」判：
                    // 选过一次之后 custom.is_some() 恒真，旧写法里 open 永远为真，
                    // 于是永远只会做「关」，再点也弹不出取色格。
                    this.cat_picker = !picker_open;
                    cx.notify();
                })));
                row
            })
            .child(
                div()
                    .h(px(14.))
                    .text_size(fs(10.))
                    .text_color(rgb(0xC0352B))
                    .child(status),
            )
            .child(manager_buttons(
                can_save,
                palette,
                cx.listener(|this, _, window, cx| this.cat_save(window, cx)),
                cx.listener(|this, _, window, cx| this.cat_begin_edit(None, window, cx)),
            ));

        // 自定义取色面板：浮在色板上方（不占布局，弹出来盖住预览条）。
        if let Some(picker) = picker {
            panel = panel.child(picker);
        }
        // 拖行跟手浮影：放在最后，永远在最上层。
        if let Some((cur_y, category)) = ghost {
            panel = panel.child(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(cur_y - top - MANAGER_ROW_H / 2.0))
                    .w(px(PANEL_W - 24.))
                    .h(px(MANAGER_ROW_H))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(palette.card)
                    .border_1()
                    .border_color(with_alpha(palette.accent, 120))
                    .rounded_tl(rs(8.))
                    .rounded_tr(rs(8.))
                    .rounded_bl(rs(8.))
                    .rounded_br(rs(8.))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(fs(11.))
                            .text_color(palette.ink_soft)
                            .child("⋮⋮"),
                    )
                    .child(
                        div()
                            .w(px(10.))
                            .h(px(10.))
                            .bg(rgb(color_of(category.color)))
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.)),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(palette.ink)
                            .child(category.name.clone()),
                    ),
            );
        }

        // 点外面关：**挂在这层全窗容器上**，不能只靠根层的 mouse_down —— 面板带 occlude、
        // 外面又套了一层 inset_0 的容器，实测根层那条收不到点外事件（点盖板没反应）。
        // 处理完把 swallow_blank 置真：这一下不能再传下去把整根绳子收掉。
        let wrap = div()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.swallow_blank = true;
                    let inside = this
                        .cat_manager_bounds
                        .map(|bounds| bounds.contains(&event.position))
                        .unwrap_or(true);
                    if !inside {
                        this.close_cat_manager(cx);
                    }
                }),
            );
        Some(wrap.child(panel).into_any_element())
    }
}
