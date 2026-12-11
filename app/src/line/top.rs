//! 置顶区交互与封套，不把封套当成剪贴板记录。
use super::*;
use crate::shell::{
    i18n::{Lang, t},
    theme::Palette,
};
use gpui_kit::prelude::FluentBuilder;

pub(super) const STACK_ID: u64 = u64::MAX;
pub(super) const AMBER: u32 = 0xC08A2E;

impl LineView {
    pub(super) fn toggle_top_collapse(&mut self, cx: &mut Context<Self>) {
        self.set_top_collapsed(!self.top_collapsed, cx);
        let collapsed = self.top_collapsed;
        let updated = app_state::update(cx, |settings| settings.top_collapsed = collapsed);
        if let Err(err) = clip_store::settings::save_settings(&updated) {
            eprintln!("保存置顶展开状态失败：{err}");
        }
    }

    /// 临时展开也走同一段动效，但不覆盖明确选择的偏好。
    fn set_top_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.top_collapsed = collapsed;
        self.top_transition = Some(Instant::now());
        self.page = 0;
        self.scroll_offset = 0.;
        self.scroll_target = 0.;
        self.scroll_anim_start = None;
        self.scroll_animating = false;
        self.wind.stop();
        self.hovered = None;
        cx.notify();
    }

    pub(super) fn change_top(
        &mut self,
        ids: &[u64],
        topped: bool,
        all: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::notify::{self, Class};
        match clip_win::set_topped_many(ids, topped) {
            Some(0) => return,
            Some(n) => {
                self.items = clip_store::history::store().lock().unwrap().clone();
                self.front_id = self
                    .items
                    .iter()
                    .find(|item| item.topped_at.is_none())
                    .map(|item| item.id);
                if topped {
                    notify::count(Class::Result, "nt_topped", n);
                    if !self.top_collapsed {
                        let now = Instant::now();
                        let start = if app_state::read(cx).settings.reduced_motion {
                            now
                        } else {
                            self.drop_in = Some((ids[0], now));
                            now + std::time::Duration::from_millis(220)
                        };
                        self.top_flash = Some((ids[0], start, false));
                    } else {
                        // 卡片被收进封套后，让置顶计数接续反馈。
                        self.top_flash = Some((ids[0], Instant::now(), false));
                    }
                } else if all {
                    notify::count(Class::Result, "nt_top_all_off", n);
                } else {
                    self.top_flash = Some((ids[0], Instant::now(), false));
                    notify::notice(Class::Result, "nt_untopped", "");
                }
            }
            None => notify::notice(Class::Error, "nt_top_error", ""),
        }
        cx.notify();
    }

    pub(super) fn record_card_copy(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        let prefs = &app_state::read(cx).settings;
        let (promote, jump) = (prefs.copy_to_front, prefs.copy_to_front && prefs.copy_jump);
        clip_win::record_copy(ids, promote);
        self.items = clip_store::history::store().lock().unwrap().clone();
        if promote {
            self.front_id = self
                .items
                .iter()
                .find(|item| item.topped_at.is_none())
                .map(|item| item.id);
        }
        if jump {
            self.jump_pending = ids.first().copied();
            if let Some(item) = self
                .items
                .iter()
                .find(|item| Some(item.id) == self.jump_pending && self.card_passes_filters(item))
            {
                if item.topped_at.is_some() && self.top_collapsed {
                    self.set_top_collapsed(false, cx);
                } else if item.topped_at.is_none() && self.date_fold {
                    // 更新过时间的普通卡已归入今日。
                    let range = super::range_of(item.ts);
                    if self.selected_date != range {
                        self.selected_date = range;
                    }
                }
            }
        }
        cx.notify();
    }
}

pub(super) fn pin_glyph(size: f32, color: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let p = |x, y| bounds.origin + point(px(x * size / 12.), px(y * size / 12.));
            let mut path = PathBuilder::stroke(px(1.15));
            for (i, (x, y)) in [
                (5., 1.5),
                (10.5, 7.),
                (8.5, 7.5),
                (7., 9.),
                (2.8, 4.8),
                (4.4, 3.2),
                (5., 1.5),
            ]
            .into_iter()
            .enumerate()
            {
                if i == 0 {
                    path.move_to(p(x, y));
                } else {
                    path.line_to(p(x, y));
                }
            }
            path.move_to(p(4.8, 7.));
            path.line_to(p(1.6, 10.4));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
}

pub(super) fn stripe() -> Div {
    use super::scale::cs;
    div()
        .absolute()
        .left(px(0.))
        .top(cs(12.))
        .bottom(cs(12.))
        .w(cs(3.))
        .rounded(rs(1.5))
        .bg(rgb(AMBER))
}

fn count_text(lang: Lang, key: &'static str, n: usize) -> String {
    t(lang, key).replace("{n}", &n.to_string())
}

pub(super) fn capsule(
    n: usize,
    compact: bool,
    collapsed: bool,
    push: Pixels,
    visible: bool,
    pulse: f32,
    lang: Lang,
    palette: Palette,
    cx: &mut Context<LineView>,
) -> impl IntoElement {
    div()
        .id("top-fold")
        .absolute()
        .left(px(12.))
        .opacity((push.as_f32() / super::slide::TOOLBAR_PUSH).clamp(0., 1.))
        .max_w(push - px(4.))
        .overflow_hidden()
        .top(px(14.))
        .h(px(24.))
        .px(px(8.).min((push - px(4.)) / 2.))
        .rounded(rs(12.))
        .bg(palette.card)
        .shadow_sm()
        .when(pulse > 0., |d| d.shadow(vec![BoxShadow::new(px(0.), px(0.), crate::shell::theme::with_alpha(rgb(AMBER), (pulse * 175.) as u8).into())
            .spread_radius(px(2.))]))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0xFDF3E3)).text_color(rgb(0x8A6118)))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(11.))
        .text_color(palette.ink)
        .child(pin_glyph(12., rgb(AMBER)))
        .child(if compact {
            n.to_string()
        } else {
            count_text(lang, "topped_count", n)
        })
        .when(!compact, |d| {
            d.child(div().w(px(1.)).h(px(12.)).bg(rgba(0xC08A2E55)))
                .child(format!(
                    "{} {}",
                    t(
                        lang,
                        if collapsed {
                            "top_expand"
                        } else {
                            "top_collapse"
                        }
                    ),
                    if collapsed { "▾" } else { "▴" }
                ))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, _, _| view.swallow_blank = true),
        )
        .tooltip(move |_, cx| {
            cx.new(|_| {
                TopTip(t(
                    lang,
                    if collapsed {
                        "top_tip_expand"
                    } else {
                        "top_tip_collapse"
                    },
                ))
            })
            .into()
        })
        .on_click(cx.listener(move |view, _, _, cx| {
            if visible {
                view.toggle_top_collapse(cx);
            }
        }))
}

struct TopTip(&'static str);
impl Render for TopTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(rs(6.))
            .bg(rgb(0x292423))
            .text_color(rgb(0xFFFFFF))
            .child(self.0)
    }
}

pub(super) fn envelope(
    items: &[&clip_core::model::ClipItem],
    origin: Point<Pixels>,
    opacity: f32,
    lang: Lang,
    palette: Palette,
    clip_style: super::clip::ClipStyle,
    cx: &mut Context<LineView>,
) -> Div {
    let n = items.len();
    use super::scale::cs;
    let top_radius = rs(cs(16.).as_f32());
    let sheet = |delta, color| {
        div()
            .absolute()
            .left(cs(delta))
            .top(cs(delta))
            .w(cs(180.))
            .h(cs(204.))
            .rounded(rs(cs(10.).as_f32()))
            .rounded_tl(top_radius)
            .rounded_tr(top_radius)
            .bg(color)
            .shadow_sm()
    };
    let mut paper = sheet(0., palette.card)
        .id("top-envelope")
        .cursor_pointer()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, _, _| view.swallow_blank = true),
        )
        .on_click(cx.listener(|view, _, _, cx| {
            cx.stop_propagation();
            view.toggle_top_collapse(cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|view, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if view.menu.is_some_and(|menu| menu.id == STACK_ID) {
                    view.close_menu(cx);
                } else {
                    view.menu = Some(super::menu::CardMenu::new(STACK_ID, event.position));
                }
                cx.notify();
            }),
        )
        .child(stripe())
        .child(
            div()
                // 标题留出夹子压在纸面上的位置，宽字体也不会被遮住。
                .h(px(36.))
                .pt(px(16.))
                .px(px(8.))
                .bg(rgb(0xFDF3E3))
                .rounded_tl(top_radius)
                .rounded_tr(top_radius)
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.))
                .text_color(rgb(0x8A6118))
                .child(pin_glyph(12., rgb(AMBER)))
                .child(count_text(lang, "top_stack_title", n)),
        )
        .child(
            div()
                .absolute()
                .right(px(6.))
                .top(px(6.))
                .h(px(18.))
                .px(px(6.))
                .rounded(rs(9.))
                .flex()
                .items_center()
                .bg(rgb(AMBER))
                .text_color(rgb(0xFFFFFF))
                .text_size(px(11.))
                .child(n.to_string()),
        );
    for item in items.iter().take(4) {
        use clip_core::model::Kind::*;
        let (symbol, text) = match item.kind {
            Text => ("≡", item.text.clone()),
            Link => ("↗", super::render::link_host(&item.text)),
            Color => ("◈", item.text.clone()),
            Image => ("▧", t(lang, "top_image").to_string()),
            File => (
                if item.first_is_dir() { "▰" } else { "▤" },
                item.files
                    .first()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.text.clone()),
            ),
        };
        paper = paper.child(
            div()
                .h(px(30.))
                .mx(px(10.))
                .border_b_1()
                .border_color(rgba(0xC08A2E38))
                .flex()
                .items_center()
                .gap(px(8.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(palette.ink)
                .text_size(px(10.5))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(rgb(AMBER))
                        .child(symbol),
                )
                .child(text.chars().take(16).collect::<String>()),
        );
    }
    paper = paper
        .when(n > 4, |d| {
            d.child(
                div()
                    .h(px(22.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(palette.ink_soft)
                    .child(count_text(lang, "top_stack_more", n - 4)),
            )
        })
        .child(
            div()
                .absolute()
                .left(px(10.))
                .bottom(px(4.))
                .h(px(22.))
                .flex()
                .items_center()
                .text_size(px(11.))
                .text_color(rgb(AMBER))
                .child(format!("{} ⌄", t(lang, "top_expand_all"))),
        )
        .child(
            div()
                .absolute()
                .right(px(4.))
                .bottom(px(4.))
                .size(px(24.))
                .rounded(rs(12.))
                .bg(rgb(0xFDF3E3))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0x8A6118))
                .child("▾"),
        );
    div()
        .absolute()
        .left(origin.x)
        .top(origin.y)
        .w(cs(186.))
        .h(cs(210.))
        .opacity(opacity)
        .child(sheet(6., rgb(0xEAD7B4)))
        .child(sheet(3., rgb(0xF5E8CE)))
        .child(paper)
        // 夹子挂在裁切纸面之外，才能露出伸过纸顶的部分。
        .child(super::clip::peg(palette, clip_style))
}
