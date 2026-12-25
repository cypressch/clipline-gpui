//! 设置页通用构件：行、木夹纸签、绳扣开关、绳子滑杆与当前调色板。
//!
//! 这里只放「跨页复用」的小控件；单页专用的东西留在各自页面文件里。

use crate::theme::rs;
use gpui_kit::{prelude::FluentBuilder, *};

use crate::theme::{self, Palette};

/// 绳扣开关：统一外观，各设置项保留自己的点击回调。
pub fn switch(
    id: &str,
    on: bool,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    switch_track(id, on, palette, true).on_click(on_click)
}

pub fn row(label: &str, control: impl IntoElement) -> impl IntoElement {
    settings_row(div().text_sm().child(label.to_string()), control)
}

thread_local! {
    static CURRENT_PALETTE: std::cell::RefCell<Option<crate::theme::Palette>> =
        const { std::cell::RefCell::new(None) };
}

pub fn set_current_palette(palette: crate::theme::Palette) {
    CURRENT_PALETTE.with(|cell| *cell.borrow_mut() = Some(palette));
}

pub fn current_palette() -> crate::theme::Palette {
    CURRENT_PALETTE.with(|cell| cell.borrow().expect("palette not set"))
}

/// 一行设置：左侧标题 + 说明，右侧控件（Mac 偏好页的节奏）。
/// 行（带可选的小字提示 + 禁用态）：用于「偶发阵风」这类被总闸旁路的子项。
///
/// `hint` 显示在标题后面（10.5px 灰字），`dimmed` 时整行降到 50% 不透明度，
/// 配合调用方把点击回调摘掉，才不会出现「点了没反应」的死控件。
pub fn row_desc_with_hint(
    label: &str,
    hint: Option<&str>,
    desc: impl Into<String>,
    control: impl IntoElement,
    dimmed: bool,
) -> Div {
    let palette = current_palette();
    let mut title = div()
        .flex()
        .flex_wrap()
        .items_center()
        .child(div().min_w(px(0.)).text_sm().child(label.to_string()));
    if let Some(hint) = hint {
        title = title.child(
            div()
                .ml(px(6.))
                .text_size(px(10.5))
                .text_color(palette.ink_soft)
                .child(hint.to_string()),
        );
    }
    settings_row(
        div().flex().flex_col().gap_1().child(title).child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(desc.into()),
        ),
        control,
    )
    .opacity(if dimmed { 0.5 } else { 1.0 })
}

pub fn row_desc(
    label: &str,
    desc: impl Into<String>,
    control: impl IntoElement,
) -> impl IntoElement {
    row_desc_with_hint(label, None, desc, control, false)
}

/// 说明可换行；控件按实际内容占宽，余量不够就另起一行靠右，不把文字挤出框。
pub fn settings_row(text: Div, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x_4()
        .gap_y_2()
        .py_3()
        .child(
            text.flex_basis(px(180.))
                .flex_grow(1.)
                .min_w(px(0.))
                .whitespace_normal(),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .min_w(px(0.))
                .max_w_full()
                .child(control),
        )
}

#[derive(Clone, Copy)]
pub enum ActionTone {
    Paper,
    Primary,
    Warning,
    Selected,
    Armed,
}

pub fn action_peg(palette: Palette, dyed: bool) -> Div {
    let color = if dyed {
        palette.accent
    } else {
        palette.peg_top
    };
    div()
        .flex_shrink_0()
        .w(px(7.))
        .h(px(12.))
        .rounded(rs(2.))
        .bg(color)
        .border_1()
        .border_color(if dyed { color } else { palette.rope })
        .flex()
        .items_center()
        .child(
            div()
                .w_full()
                .h(px(1.))
                .bg(theme::with_alpha(palette.ink, 105)),
        )
}

/// 操作札的木夹在纸面左侧，和顶部带绳的单选纸签区分开。
pub fn paper_action(
    id: impl Into<ElementId>,
    palette: Palette,
    tone: ActionTone,
    enabled: bool,
) -> Stateful<Div> {
    paper_action_with_icon(
        id, palette, tone, enabled,
        action_peg(palette, !matches!(tone, ActionTone::Paper)),
    )
}

pub fn paper_action_with_icon(
    id: impl Into<ElementId>,
    palette: Palette,
    tone: ActionTone,
    enabled: bool,
    icon: impl IntoElement,
) -> Stateful<Div> {
    let (face, edge) = match tone {
        ActionTone::Paper => (palette.card, palette.rope),
        ActionTone::Primary => (theme::with_alpha(palette.accent, 64), palette.accent),
        ActionTone::Warning => (palette.card, palette.accent),
        ActionTone::Selected => (theme::with_alpha(palette.accent, 32), palette.accent),
        ActionTone::Armed => (theme::with_alpha(palette.accent, 102), palette.accent),
    };
    let hover_alpha = match tone {
        ActionTone::Primary => 82,
        ActionTone::Armed => 122,
        _ => 46,
    };
    div()
        .id(id)
        .h(px(28.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(rs(4.))
        .border_1()
        .border_color(edge)
        .bg(face)
        .text_color(palette.ink)
        .text_size(px(12.))
        .when(
            matches!(
                tone,
                ActionTone::Primary | ActionTone::Selected | ActionTone::Armed
            ),
            |d| d.font_weight(FontWeight::SEMIBOLD),
        )
        .child(icon)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| {
                    s.border_color(palette.accent)
                        .bg(theme::with_alpha(palette.accent, hover_alpha))
                })
                .active(|s| s.opacity(0.75))
        })
}

/// 强调动作使用染色操作札。
pub fn button(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(
        ElementId::Name(id.into()),
        palette,
        ActionTone::Primary,
        true,
    )
    .on_click(on_click)
    .child(label.to_string())
}

/// 次要动作使用中性纸面。
pub fn button_ghost(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Paper, true)
        .on_click(on_click)
        .child(label.to_string())
}

/// 危险动作初次点击：强调边，不填色。
pub fn button_danger(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(
        ElementId::Name(id.into()),
        palette,
        ActionTone::Warning,
        true,
    )
    .on_click(on_click)
    .child(label.to_string())
}

/// 危险动作已确认到最后一级，再点击才执行。
pub fn button_danger_armed(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Armed, true)
        .on_click(on_click)
        .child(label.to_string())
}

/// 木夹纸签单选组。`key` 区分页面内不同组；绳线跟着纸签换行。
pub fn segmented<T: Clone + PartialEq + 'static>(
    key: &str,
    options: impl IntoIterator<Item = (T, String)>,
    current: T,
    on_pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Div {
    let palette = current_palette();
    let on_pick = std::rc::Rc::new(on_pick);
    div()
        .flex()
        .flex_wrap()
        .min_w(px(0.))
        .max_w_full()
        .gap_y(px(4.))
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let selected = value == current;
                    let pick = on_pick.clone();
                    // 每张纸签带一小段绳；相邻绳段无间隔，折行后也不会悬空。
                    div()
                        .relative()
                        .pt(px(7.))
                        .px(px(2.))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(px(4.))
                                .h(px(2.))
                                .bg(palette.rope),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(format!("seg-{key}-{index}").into()))
                                .relative()
                                .h(px(25.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .rounded(rs(4.))
                                .border_1()
                                .border_color(if selected {
                                    palette.accent
                                } else {
                                    palette.rope
                                })
                                .bg(if selected {
                                    theme::with_alpha(palette.accent, 32)
                                } else {
                                    palette.card
                                })
                                .text_color(palette.ink)
                                .text_size(px(12.))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .cursor_pointer()
                                .hover(move |tag| tag.border_color(palette.accent))
                                .active(|tag| tag.opacity(0.8))
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(-6.))
                                        .left(px(9.))
                                        .w(px(9.))
                                        .h(px(7.))
                                        .rounded(rs(2.))
                                        .bg(if selected {
                                            palette.accent
                                        } else {
                                            palette.peg_top
                                        }),
                                )
                                .child(label)
                                .on_click(move |_, window, cx| pick(value.clone(), window, cx)),
                        )
                }),
        )
}

thread_local! {
    static ACTIVE_SLIDER: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

const SLIDER_INSET: f32 = 6.;

fn slider_value(x: f32, width: f32, min: u16, max: u16) -> u16 {
    let fraction = ((x - SLIDER_INSET) / (width - 2. * SLIDER_INSET).max(1.)).clamp(0., 1.);
    min + (fraction * f32::from(max - min)).round() as u16
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn slider_reaches_both_ends_inside_the_hit_area() {
    for x in [0., 1., 6.] {
        assert_eq!(slider_value(x, 200., 50, 200), 50);
    }
    assert_eq!(slider_value(100., 200., 50, 200), 125);
    for x in [194., 198., 199.] {
        assert_eq!(slider_value(x, 200., 50, 200), 200);
    }
}

/// 绳子风格滑杆：端点按木夹中心计算，松手或离开热区就结束拖动。
pub fn rope_slider(
    id: &'static str,
    value: u8,
    min: u8,
    max: u8,
    palette: crate::theme::Palette,
    on_change: std::rc::Rc<dyn Fn(u8, &mut Window, &mut App)>,
) -> impl IntoElement {
    rope_slider_labeled(
        id,
        value.into(),
        u16::from(min)..=u16::from(max),
        format!("{value}%"),
        palette,
        std::rc::Rc::new(move |next, window, cx| on_change(next as u8, window, cx)),
    )
}

pub fn rope_slider_labeled(
    id: &'static str,
    value: u16,
    range: std::ops::RangeInclusive<u16>,
    label: String,
    palette: Palette,
    on_change: std::rc::Rc<dyn Fn(u16, &mut Window, &mut App)>,
) -> impl IntoElement {
    let (min, max) = (*range.start(), *range.end());
    let width = 200.0f32;
    let frac = (value.saturating_sub(min) as f32) / ((max - min).max(1) as f32);
    let peg_left = frac * (width - 2. * SLIDER_INSET);
    let origin = std::rc::Rc::new(std::cell::Cell::new(0.));
    let layout_origin = origin.clone();
    let down_origin = origin.clone();
    let stop = move || {
        if ACTIVE_SLIDER.get() == Some(id) {
            ACTIVE_SLIDER.set(None);
        }
    };
    let mut track = div().flex().items_center().gap_1().h(px(2.));
    for _ in 0..22 {
        track = track.child(div().w(px(6.)).h(px(2.)).bg(palette.rope));
    }
    let down = on_change.clone();
    let moved = on_change.clone();
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(track) = bounds.first() {
                        layout_origin.set(track.origin.x.as_f32());
                    }
                })
                .id(id)
                .relative()
                .w(px(width))
                .flex_shrink_0()
                .h(px(24.))
                .cursor_pointer()
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(11.))
                        .child(track),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(peg_left))
                        .top(px(1.))
                        .w(px(2. * SLIDER_INSET))
                        .h(px(22.))
                        .bg(palette.accent)
                        .rounded_tl(rs(6.))
                        .rounded_tr(rs(6.))
                        .rounded_bl(rs(6.))
                        .rounded_br(rs(6.))
                        .border_1()
                        .border_color(theme::with_alpha(palette.card, 220))
                        .shadow_sm(),
                )
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    ACTIVE_SLIDER.set(Some(id));
                    let next = slider_value(
                        event.position.x.as_f32() - down_origin.get(),
                        width,
                        min,
                        max,
                    );
                    if next != value {
                        down(next, window, cx);
                    }
                })
                .on_mouse_move(move |event, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        stop();
                    } else if ACTIVE_SLIDER.get() == Some(id) {
                        let next =
                            slider_value(event.position.x.as_f32() - origin.get(), width, min, max);
                        if next != value {
                            moved(next, window, cx);
                        }
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, _, _| stop())
                .on_mouse_up_out(MouseButton::Left, move |_, _, _| stop())
                .on_hover(move |hovered, _, _| {
                    if !hovered {
                        stop();
                    }
                }),
        )
        .child(
            div()
                .min_w(px(44.))
                .px(px(8.))
                .py(px(2.))
                .bg(theme::with_alpha(palette.ink_soft, 18))
                .rounded(rs(9.))
                .text_size(px(11.))
                .text_color(palette.ink_soft)
                .child(label),
        )
}

/// 48×26 热区内画两端带绳结的细绳。木夹左关右开，夹面用 O / I 辅助辨认。
pub fn switch_track(id: &str, on: bool, p: Palette, enabled: bool) -> Stateful<Div> {
    let mark = if on {
        div().w(px(2.)).h(px(7.)).rounded(rs(1.)).bg(p.ink)
    } else {
        div()
            .size(px(7.))
            .rounded(rs(3.5))
            .border_1()
            .border_color(p.ink)
    };
    div()
        .id(ElementId::Name(id.into()))
        .relative()
        .w(px(48.))
        .h(px(26.))
        .flex_shrink_0()
        .when(enabled, |s| {
            s.cursor_pointer()
                .hover(move |s| s.bg(theme::with_alpha(p.ink_soft, 22)))
                .active(|s| s.opacity(0.75))
        })
        .rounded(rs(4.))
        .child(
            div()
                .absolute()
                .left(px(2.))
                .right(px(2.))
                .top(px(12.))
                .h(px(2.))
                .bg(p.rope),
        )
        .children([1., 43.].map(|left| {
            div()
                .absolute()
                .left(px(left))
                .top(px(11.))
                .size(px(4.))
                .rounded(rs(2.))
                .bg(p.rope)
        }))
        .child(
            div()
                .absolute()
                .left(px(if on { 25. } else { 7. }))
                .top(px(3.))
                .w(px(16.))
                .h(px(20.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .rounded(rs(3.))
                .border_1()
                .border_color(if on { p.accent } else { p.rope })
                .bg(p.card)
                .child(mark)
                .child(div().w(px(10.)).h(px(3.)).rounded(rs(1.)).bg(if on {
                    p.accent
                } else {
                    p.peg_top
                })),
        )
}
