//! 卡片分类标记、管理行与工具栏、卡片拖拽反馈参数。

use super::color_of;
use crate::{fs, rs};
use clip_core::model::Category;
use gpui_kit::*;
use std::time::Duration;
use ui_card::CardStyle;
use ui_kit::theme::{Palette, with_alpha};

/// 分类管理面板里一行的高度与行间距（拖拽折算目标行用）。
pub(crate) const MANAGER_ROW_H: f32 = 32.;
pub(crate) const MANAGER_ROW_GAP: f32 = 2.;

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

const LABEL_H: f32 = 18.;

fn label_top(webdav_available: bool) -> f32 {
    if webdav_available { -LABEL_H - 4. } else { 7. }
}

/// 分类标记。WebDAV 开启时，牛皮标签移到纸外，纸内左上角留给同步状态。
pub(crate) fn card_mark(
    style: CardStyle,
    category: &Category,
    palette: Palette,
    webdav_available: bool,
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
            .overflow_hidden()
            .child(div().absolute().top_0().left_0().right_0().h(rs(10.) * 2.46 + px(3.))
                .child(ui_kit::corners::paper_face(rs(10.), color, None)))
            .into_any_element(),
        CardStyle::Label => {
            use crate::scale::cs;
            let name: String = category.name.chars().take(6).collect();
            // 夹子居中且不随卡片缩放，标签右边始终留在夹子左侧。
            div()
                .absolute()
                .left(cs(8.))
                .top(px(label_top(webdav_available)))
                .max_w(cs(82.) - px(12.))
                .h(px(LABEL_H))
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
                        .flex_shrink_0()
                        // 色点反色：实底上用另一头的色，才看得出是个点。
                        .bg(if luminance(color) >= 0.55 {
                            label_ink(color)
                        } else {
                            rgb(0xFFFFFF)
                        })
                        .rounded(rs(2.5)),
                )
                .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name))
                .into_any_element()
        }
        // 整纸淡染 7% + 同色描边：最深的一套。
        CardStyle::Tint => div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .bottom(px(0.))
            .child(ui_kit::corners::paper_face(
                rs(10.), with_alpha(color, 18), Some(with_alpha(color, 70)),
            ))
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
    // 唯一的起拖入口是实际命中的行，列表滚动时仍拿同一张标签。
    on_drag_start: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    // 这一行正在被拖：变淡，表示「被拎起来了」。
    drag_src: bool,
    // 这一行是落点：上方画一条 2px accent 线。
    drop_line: bool,
) -> impl IntoElement {
    let color = rgb(color_of(category.color));
    let mut row = div()
        .id(ElementId::Name(id.into()))
        .h(px(MANAGER_ROW_H))
        .flex_shrink_0()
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
                .rounded(rs(5.)),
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
                .rounded(rs(9.))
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
    lang: ui_kit::i18n::Lang,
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
        .rounded(rs(13.))
        .text_size(fs(12.));
    save = if save_enabled {
        save.bg(rgb(0xD05E85))
            .text_color(rgb(0xFFFFFF))
            .cursor_pointer()
            .child(ui_kit::i18n::t(lang, "rope.category.save"))
            .on_click(on_save)
    } else {
        save.bg(rgb(0xF4F1EF)).text_color(rgb(0xA79E99)).child(ui_kit::i18n::t(lang, "rope.category.save"))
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
                .rounded(rs(13.))
                .text_size(fs(12.))
                .text_color(rgb(0x2E2A2C))
                .bg(rgb(0xFFFFFF))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0xF4F1EF)))
                .child(ui_kit::i18n::t(lang, "rope.category.cancel"))
                .on_click(on_cancel),
        )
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
pub(super) const DRAG_SLOP: f32 = 6.0;

/// 一次右键按下到此刻，算不算「已经进入拖拽」。
///
/// 判据只有两条：按够时长（长按）或移动够远（甩出去）。两条都不满足就是**点按**，
/// 留给右键菜单——用户 2026-11-26：以前长按不动弹的是菜单，把拖拽顶掉了。
pub(super) fn right_press_is_drag(elapsed: Duration, moved: f32) -> bool {
    elapsed.as_millis() >= RIGHT_HOLD_MS || moved > DRAG_SLOP
}

#[cfg(test)]
mod tests {
    use super::{CardStyle, LABEL_H, RightUp, label_top, right_press_is_drag, right_up_action};
    use crate::category::CATEGORY_COLORS;
    use ui_card::NoteStyle;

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

    /// 设置键往返。
    #[test]
    fn style_keys_roundtrip() {
        assert!(matches!(CardStyle::from_key("band"), CardStyle::Band));
        assert!(matches!(CardStyle::from_key("label"), CardStyle::Label));
        assert!(matches!(CardStyle::from_key("tint"), CardStyle::Tint));
        assert!(matches!(CardStyle::from_key("乱写"), CardStyle::Band));
        assert!(matches!(NoteStyle::from_key("strip"), NoteStyle::Strip));
        assert_eq!(NoteStyle::from_key("ticket").key(), "strip");
        assert!(matches!(NoteStyle::from_key("stub"), NoteStyle::Stub));
        // 已下线的样式一律回落便签，不做数据迁移。
        assert!(matches!(NoteStyle::from_key("bookmark"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("edge"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("topbar"), NoteStyle::Strip));
        assert!(matches!(NoteStyle::from_key("乱写"), NoteStyle::Strip));
    }

    #[test]
    fn kraft_label_clears_paper_when_webdav_is_on() {
        assert!(label_top(true) + LABEL_H < 0.);
        assert_eq!(label_top(false), 7.);
    }
}
