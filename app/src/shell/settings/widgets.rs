//! 设置页通用构件：行、木夹纸签、绳扣开关、绳子滑杆与当前调色板。
//!
//! 这里只放「跨页复用」的小控件；单页专用的东西留在各自页面文件里。

use gpui_kit::{prelude::FluentBuilder, *};

use crate::shell::theme::{self, Palette};

/// 绳扣开关：统一外观，各设置项保留自己的点击回调。
pub(crate) fn switch(
    id: &str,
    on: bool,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    switch_track(id, on, palette, true).on_click(on_click)
}

pub(crate) fn row(label: &str, control: impl IntoElement) -> impl IntoElement {
    settings_row(div().text_sm().child(label.to_string()), control)
}

thread_local! {
    static CURRENT_PALETTE: std::cell::RefCell<Option<crate::shell::theme::Palette>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn set_current_palette(palette: crate::shell::theme::Palette) {
    CURRENT_PALETTE.with(|cell| *cell.borrow_mut() = Some(palette));
}

pub(crate) fn current_palette() -> crate::shell::theme::Palette {
    CURRENT_PALETTE.with(|cell| cell.borrow().expect("palette not set"))
}

/// 一行设置：左侧标题 + 说明，右侧控件（Mac 偏好页的节奏）。
/// 行（带可选的小字提示 + 禁用态）：用于「偶发阵风」这类被总闸旁路的子项。
///
/// `hint` 显示在标题后面（10.5px 灰字），`dimmed` 时整行降到 50% 不透明度，
/// 配合调用方把点击回调摘掉，才不会出现「点了没反应」的死控件。
pub(crate) fn row_desc_with_hint(
    label: &str,
    hint: Option<&str>,
    desc: impl Into<String>,
    control: impl IntoElement,
    dimmed: bool,
) -> Div {
    let palette = current_palette();
    let mut title = div().flex().flex_wrap().items_center().child(div().min_w(px(0.)).text_sm().child(label.to_string()));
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
            div().text_size(px(11.5)).text_color(palette.ink_soft).child(desc.into()),
        ),
        control,
    ).opacity(if dimmed { 0.5 } else { 1.0 })
}

pub(crate) fn row_desc(label: &str, desc: impl Into<String>, control: impl IntoElement) -> impl IntoElement {
    row_desc_with_hint(label, None, desc, control, false)
}

/// 说明可换行；控件按实际内容占宽，余量不够就另起一行靠右，不把文字挤出框。
pub(super) fn settings_row(text: Div, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_x_4()
        .gap_y_2()
        .py_3()
        .child(text.flex_basis(px(180.)).flex_grow(1.).min_w(px(0.)).whitespace_normal())
        .child(div().flex().justify_end().min_w(px(0.)).max_w_full().child(control))
}

#[derive(Clone, Copy)]
pub(crate) enum ActionTone {
    Paper,
    Primary,
    Warning,
    Selected,
    Armed,
}

pub(crate) fn action_peg(palette: Palette, dyed: bool) -> Div {
    let color = if dyed { palette.accent } else { palette.peg_top };
    div().flex_shrink_0().w(px(7.)).h(px(12.)).rounded(px(2.))
        .bg(color).border_1().border_color(if dyed { color } else { palette.rope })
        .flex().items_center().child(div().w_full().h(px(1.)).bg(theme::with_alpha(palette.ink, 105)))
}

/// 操作札的木夹在纸面左侧，和顶部带绳的单选纸签区分开。
pub(crate) fn paper_action(
    id: impl Into<ElementId>,
    palette: Palette,
    tone: ActionTone,
    enabled: bool,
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
    div().id(id).h(px(28.)).px(px(9.)).flex().items_center().gap(px(6.))
        .rounded(px(4.)).border_1().border_color(edge).bg(face)
        .text_color(palette.ink).text_size(px(12.))
        .when(matches!(tone, ActionTone::Primary | ActionTone::Selected | ActionTone::Armed), |d| {
            d.font_weight(FontWeight::SEMIBOLD)
        })
        .child(action_peg(palette, !matches!(tone, ActionTone::Paper)))
        .when(enabled, |d| d.cursor_pointer().hover(move |s| {
            s.border_color(palette.accent).bg(theme::with_alpha(palette.accent, hover_alpha))
        }).active(|s| s.opacity(0.75)))
}

/// 强调动作使用染色操作札。
pub(crate) fn button(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Primary, true)
        .on_click(on_click).child(label.to_string())
}

/// 次要动作使用中性纸面。
pub(crate) fn button_ghost(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Paper, true)
        .on_click(on_click).child(label.to_string())
}

/// 危险动作初次点击：强调边，不填色。
pub(crate) fn button_danger(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Warning, true)
        .on_click(on_click).child(label.to_string())
}

/// 危险动作已确认到最后一级，再点击才执行。
pub(crate) fn button_danger_armed(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    paper_action(ElementId::Name(id.into()), palette, ActionTone::Armed, true)
        .on_click(on_click).child(label.to_string())
}

/// 木夹纸签单选组。`key` 区分页面内不同组；绳线跟着纸签换行。
pub(crate) fn segmented<T: Clone + PartialEq + 'static>(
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
        .children(options.into_iter().enumerate().map(|(index, (value, label))| {
            let selected = value == current;
            let pick = on_pick.clone();
            // 每张纸签带一小段绳；相邻绳段无间隔，折行后也不会悬空。
            div()
                .relative()
                .pt(px(7.))
                .px(px(2.))
                .child(div().absolute().left_0().right_0().top(px(4.)).h(px(2.)).bg(palette.rope))
                .child(
                    div()
                        .id(ElementId::Name(format!("seg-{key}-{index}").into()))
                        .relative()
                        .h(px(25.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if selected { palette.accent } else { palette.rope })
                        .bg(if selected { theme::with_alpha(palette.accent, 32) } else { palette.card })
                        .text_color(palette.ink)
                        .text_size(px(12.))
                        .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                        .cursor_pointer()
                        .hover(move |tag| tag.border_color(palette.accent))
                        .active(|tag| tag.opacity(0.8))
                        .child(div().absolute().top(px(-6.)).left(px(9.)).w(px(9.)).h(px(7.))
                            .rounded(px(2.)).bg(if selected { palette.accent } else { palette.peg_top }))
                        .child(label)
                        .on_click(move |_, window, cx| pick(value.clone(), window, cx)),
                )
        }))
}

thread_local! {
    static SLIDER_ORIGIN: std::cell::Cell<Option<(&'static str, f32)>> = const { std::cell::Cell::new(None) };
}

/// 绳子风格滑杆：虚线麻绳轨道 + 木夹把手，拖动改值。
pub(crate) fn rope_slider(
    id: &'static str,
    value: u8,
    min: u8,
    max: u8,
    palette: crate::shell::theme::Palette,
    on_change: std::rc::Rc<dyn Fn(u8, &mut Window, &mut App)>,
) -> impl IntoElement {
    let width = 200.0f32;
    let frac = (value.saturating_sub(min) as f32) / ((max - min).max(1) as f32);
    let peg_left = (frac * width - 6.0).clamp(0.0, width - 12.0);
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
                .relative()
                .w(px(width))
                .h(px(24.))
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
                        .w(px(12.))
                        .h(px(22.))
                        .bg(palette.accent)
                        .rounded_tl(px(6.))
                        .rounded_tr(px(6.))
                        .rounded_bl(px(6.))
                        .rounded_br(px(6.))
                        .border_1()
                        .border_color(theme::with_alpha(palette.card, 220))
                        .shadow_sm(),
                )
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    let x = event.position.x.as_f32();
                    SLIDER_ORIGIN.set(Some((id, x - frac * width)));
                    let v = min as f32 + ((x - (x - frac * width)) / width) * (max - min) as f32;
                    down(v.round().clamp(min as f32, max as f32) as u8, window, cx);
                })
                .on_mouse_move(move |event, window, cx| {
                    let Some((drag_id, origin)) = SLIDER_ORIGIN.get() else {
                        return;
                    };
                    if drag_id != id {
                        return;
                    }
                    let v = min as f32
                        + ((event.position.x.as_f32() - origin) / width) * (max - min) as f32;
                    moved(v.round().clamp(min as f32, max as f32) as u8, window, cx);
                })
                .on_mouse_up(MouseButton::Left, |_, _, _| SLIDER_ORIGIN.set(None)),
        )
        .child(
            div()
                .min_w(px(44.))
                .px(px(8.))
                .py(px(2.))
                .bg(theme::with_alpha(palette.ink_soft, 18))
                .rounded_tl(px(999.))
                .rounded_tr(px(999.))
                .rounded_bl(px(999.))
                .rounded_br(px(999.))
                .text_size(px(11.))
                .text_color(palette.ink_soft)
                .child(format!("{value}%")),
        )
}

/// 48×26 热区内画两端带绳结的细绳。木夹左关右开，夹面用 O / I 辅助辨认。
pub(super) fn switch_track(id: &str, on: bool, p: Palette, enabled: bool) -> Stateful<Div> {
    let mark = if on {
        div().w(px(2.)).h(px(7.)).rounded(px(1.)).bg(p.ink)
    } else {
        div().size(px(7.)).rounded_full().border_1().border_color(p.ink)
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
        .rounded(px(4.))
        .child(div().absolute().left(px(2.)).right(px(2.)).top(px(12.)).h(px(2.)).bg(p.rope))
        .children([1., 43.].map(|left| {
            div().absolute().left(px(left)).top(px(11.)).size(px(4.)).rounded_full().bg(p.rope)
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
                .rounded(px(3.))
                .border_1()
                .border_color(if on { p.accent } else { p.rope })
                .bg(p.card)
                .child(mark)
                .child(div().w(px(10.)).h(px(3.)).rounded(px(1.)).bg(if on { p.accent } else { p.peg_top })),
        )
}
