//! 设置页通用构件：行、分段按钮、绳子滑杆与当前调色板。
//!
//! 这里只放「跨页复用」的小控件；单页专用的东西留在各自页面文件里。

use gpui_kit::*;

use crate::shell::theme::{self, Palette};

/// Mac 风格开关（42×24 胶囊 + 20 圆点）：外观 + 点击回调都收在这里。
///
/// 抽出来是因为「剪贴板页的来源开关」和「常规页的自启开关」要一模一样，
/// 两处各写一份样式迟早会走形。
pub(crate) fn switch(
    id: &str,
    on: bool,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .id(ElementId::Name(id.into()))
        .w(px(42.))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_end()
        .bg(if on {
            palette.accent
        } else {
            theme::with_alpha(palette.ink_soft, 40)
        })
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .p(px(2.))
        .cursor_pointer()
        .hover(|style| style.opacity(0.9))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(
            div()
                .w(px(20.))
                .h(px(20.))
                .bg(rgb(0xFFFFFF))
                .rounded_tl(px(999.))
                .rounded_tr(px(999.))
                .rounded_bl(px(999.))
                .rounded_br(px(999.)),
        )
}

pub(crate) fn row(label: &str, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .py_3()
        .child(div().text_sm().child(label.to_string()))
        .child(control)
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
    desc: &str,
    control: impl IntoElement,
    dimmed: bool,
) -> impl IntoElement {
    let palette = current_palette();
    let mut title = div().flex().items_center().child(div().text_sm().child(label.to_string()));
    if let Some(hint) = hint {
        title = title.child(
            div()
                .ml(px(6.))
                .text_size(px(10.5))
                .text_color(palette.ink_soft)
                .child(hint.to_string()),
        );
    }
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_3()
        .opacity(if dimmed { 0.5 } else { 1.0 })
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(title)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.ink_soft)
                        .child(desc.to_string()),
                ),
        )
        .child(control)
}

pub(crate) fn row_desc(label: &str, desc: impl Into<String>, control: impl IntoElement) -> impl IntoElement {
    let palette = current_palette();
    let desc: String = desc.into();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().child(label.to_string()))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.ink_soft)
                        .child(desc),
                ),
        )
        .child(control)
}

/// 设置页的小按钮：强调色实底胶囊，用在「重压」这类一次性动作上。
pub(crate) fn button(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .bg(palette.accent)
        .text_color(rgb(0xFFFFFF))
        .text_size(px(12.))
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(label.to_string())
}

/// 设置页的次要按钮：灰底胶囊（「扫描」「重新检测」这类只读动作）。
pub(crate) fn button_ghost(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .bg(theme::with_alpha(palette.ink_soft, 22))
        .text_color(palette.ink)
        .text_size(px(12.))
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::with_alpha(palette.ink_soft, 32)))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(label.to_string())
}

/// 危险动作的「常态」按钮：描边强调色 + 文字强调色，比实底收敛。
pub(crate) fn button_danger(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .border_1()
        .border_color(palette.accent)
        .text_color(palette.accent)
        .text_size(px(12.))
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::with_alpha(palette.accent, 24)))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(label.to_string())
}

/// 危险动作的「已上膛」按钮：实底强调色，点下去就真删。
pub(crate) fn button_danger_armed(
    id: &str,
    label: &str,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .h(px(26.))
        .px(px(12.))
        .flex()
        .items_center()
        .bg(palette.accent)
        .text_color(rgb(0xFFFFFF))
        .text_size(px(12.))
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(label.to_string())
}

/// 简单的分段按钮组：选中项高亮。
/// `key` 是这一组分段在页面里的唯一前缀：多组分段有同名选项（比如两处都有 `0`），
/// 只用 `seg-{value}` 会撞 id，点了格子却派发到别的一组去。
pub(crate) fn segmented(
    key: &str,
    options: Vec<(String, String)>,
    current: String,
    on_pick: impl Fn(String, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let palette = current_palette();
    let on_pick = std::rc::Rc::new(on_pick);
    let mut group = div()
        .flex()
        .gap_1()
        .p(px(2.))
        .bg(rgb(0xEDE9E5))
        .rounded_tl(px(8.))
        .rounded_tr(px(8.))
        .rounded_bl(px(8.))
        .rounded_br(px(8.));
    for (value, label) in options {
        let selected = value == current;
        let pick = on_pick.clone();
        let value_for_click = value.clone();
        let id = format!("seg-{key}-{value}");
        group = group.child(
            div()
                .id(ElementId::Name(id.into()))
                .h(px(26.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_tl(px(6.))
                .rounded_tr(px(6.))
                .rounded_bl(px(6.))
                .rounded_br(px(6.))
                .text_size(px(12.))
                .bg(if selected {
                    palette.accent
                } else {
                    rgba(0xFFFFFF00)
                })
                .text_color(if selected {
                    rgb(0xFFFFFF)
                } else {
                    rgb(0x4C4844)
                })
                .cursor_pointer()
                .hover(move |s| {
                    if selected {
                        s.bg(palette.accent)
                    } else {
                        s.bg(rgb(0xFFFFFFBF))
                    }
                })
                .child(label)
                .on_click(move |_, window, cx| {
                    pick(value_for_click.clone(), window, cx);
                }),
        );
    }
    group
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

/// 设置页的小开关：42×24 药丸 + 20 白圆点，开时靠右并染强调色。
///
/// 只画外观，点击回调由调用方挂（不同行的持久化方式不一样）。
pub(super) fn switch_track(id: &'static str, on: bool, palette: Palette) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .w(px(42.))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_end()
        .bg(if on {
            palette.accent
        } else {
            theme::with_alpha(palette.ink_soft, 40)
        })
        .rounded_tl(px(999.))
        .rounded_tr(px(999.))
        .rounded_bl(px(999.))
        .rounded_br(px(999.))
        .px(px(2.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(
            div()
                .w(px(20.))
                .h(px(20.))
                .bg(rgb(0xFFFFFF))
                .rounded_tl(px(999.))
                .rounded_tr(px(999.))
                .rounded_bl(px(999.))
                .rounded_br(px(999.))
                // 关的时候圆点靠左：给右边留出 18px 把圆点顶回去。
                .mr(if on { px(0.) } else { px(18.) }),
        )
}
