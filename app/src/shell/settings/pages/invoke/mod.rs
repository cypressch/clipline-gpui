//! 呼出与快捷键页：绳上挂键帽，改键时绳上留一个空夹位。
//!
//! 页面结构、状态与动效编排都在这里；键帽/木夹见 keycap.rs，绳与动效见 rope.rs。
//! 视觉规范：docs/design/invoke-spec.md。

mod keycap;
mod rope;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::shell::i18n::{self, Lang};
use crate::shell::settings::{SettingsView, widgets};
use crate::shell::theme::{self, Palette};
use crate::storage::Settings;

use keycap::caps_row;
use rope::{breathing, dropping, rope, shaking};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// 常态。
    Idle,
    /// 捕获中。
    Capturing,
    /// 改键成功。
    Ok,
    /// 注册失败。
    Bad,
}

/// 键帽高度（设计规范 §3.2）。
const CAP_H: f32 = 28.0;
/// 键帽上沿 y = 绳平段的 y。
const CAP_TOP: f32 = 64.0;

/// 四角同一个圆角值（gpui 没有单值圆角，这里收个口）。
fn round(el: Div, r: f32) -> Div {
    el.rounded_tl(px(r))
        .rounded_tr(px(r))
        .rounded_bl(px(r))
        .rounded_br(px(r))
}

fn pill(color: Rgba, size: f32) -> Div {
    round(div().w(px(size)).h(px(size)).bg(color), 999.)
}

/// 粗细两笔绳子：中段平、两端收上去，键帽挂在平段上。
impl SettingsView {
    /// 呼出与快捷键页：接状态、生成改键按钮，再把整页交给 page()。
    pub(crate) fn page_invoke(
        &mut self,
        content: Div,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let current_hotkey = settings.hotkey_clip.clone();
        // 失败后的 2.4s 内先把被拒的组合键挂在绳上，之后回落生效值。
        let hotkey = self
            .rejected
            .clone()
            .unwrap_or_else(|| current_hotkey.clone());
        let capturing = self.capturing && self.quick_capture.is_none();
        let status = self.status.clone().or_else(|| {
            crate::platform::hotkey::startup_error()
                .map(|_| i18n::t(lang, "hotkey_taken").to_string())
        });
        let status_ok = self.status_ok;
        let rejecting = self.rejected.is_some();
        let elapsed = self.key_motion.map_or(0.26, |at| at.elapsed().as_secs_f32());
        let motion = if settings.reduced_motion { None } else { Some(elapsed) };
        if motion.is_some_and(|t| capturing || ((status_ok || rejecting) && t < 0.26)) {
            self.frames.request(window, cx);
        }
        let button_label = if capturing {
            i18n::t(lang, "capturing")
        } else {
            i18n::t(lang, "rebind")
        };
        let border = theme::with_alpha(palette.ink_soft, 65);
        let rebind_button = div()
            .id("rebind")
            .h(px(32.))
            .min_w(px(76.))
            .flex_shrink_0()
            .px(px(14.))
            .flex()
            .gap(px(6.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(palette.card)
            .text_color(palette.ink)
            .text_size(px(12.))
            .shadow_sm()
            .when(capturing, |d| {
                d.bg(theme::with_alpha(palette.accent, 20))
                    .border_color(palette.accent)
                    .text_color(palette.accent)
                    .child(pill(palette.accent, 6.))
            })
            .when(!self.capturing, |d| {
                d.cursor_pointer()
                    .hover(move |d| d.border_color(palette.rope))
                    .active(|d| d.opacity(0.8))
                    .on_click(cx.listener(|this, _, _, cx| this.begin_capture(cx)))
            })
            .child(button_label);
        content
            .child(page(
                palette,
                lang,
                &hotkey,
                capturing,
                status.as_deref(),
                status_ok,
                rejecting,
                motion,
                rebind_button,
            ))
            .child(self.quick_section(settings, lang, palette, cx))
    }
}

impl SettingsView {
    fn quick_section(
        &self,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |key| i18n::t(lang, key);
        let custom = settings.quick_paste_mode == "custom";
        let enabled = settings.quick_paste;
        let bindings = settings.quick_bindings();
        let registered = crate::platform::hotkey::quick_status();
        let editable = enabled && !self.capturing;
        let border = theme::with_alpha(palette.ink_soft, 55);
        let small = |label: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(palette.ink_soft)
                .child(label)
        };
        let row = |label: &'static str| {
            div().flex().items_center().flex_wrap().gap(px(14.)).child(
                div()
                    .min_w(px(92.))
                    .text_size(px(12.))
                    .text_color(palette.ink)
                    .child(label),
            )
        };
        let modes = widgets::segmented(
            "quick-mode",
            vec![
                ("uniform".into(), t("quick_uniform").into()),
                ("custom".into(), t("quick_custom").into()),
            ],
            settings.quick_paste_mode.clone(),
            {
                let view = cx.entity().downgrade();
                move |mode, _, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if editable && !view.capturing {
                            view.change_quick(cx, |s| s.quick_paste_mode = mode);
                        }
                    });
                }
            },
        );
        let mut options = div()
            .mt(px(10.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .opacity(if enabled { 1. } else { 0.5 })
            .child(
                row(t("quick_mode"))
                    .child(modes)
                    .child(small(t("quick_mode_hint"))),
            );
        if custom {
            for first in [0, 3, 6] {
                let mut cells = div().flex().gap(px(8.));
                for slot in first..first + 3 {
                    let waiting = self.capturing && self.quick_capture == Some(slot);
                    let bad = enabled && !waiting && !registered[slot];
                    let mut keys = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap(px(3.));
                    if waiting || bad {
                        keys = keys.child(
                            div()
                                .text_size(px(10.))
                                .text_color(palette.accent)
                                .child(t(if waiting { "capturing" } else { "quick_failed" })),
                        );
                    } else {
                        for key in bindings[slot].split('+') {
                            keys = keys.child(quick_cap(key, palette, true, false));
                        }
                    }
                    let cell = div()
                        .id(("quick-slot", slot))
                        .flex_1()
                        .min_w_0()
                        .min_h(px(54.))
                        .px(px(10.))
                        .py(px(4.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(border)
                        .bg(palette.card)
                        .when(bad || waiting, |d| {
                            d.border_color(palette.accent)
                                .bg(theme::with_alpha(palette.accent, 16))
                        })
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(palette.ink_soft)
                                .child(t("quick_slot").replace("{n}", &(slot + 1).to_string())),
                        )
                        .child(keys.when(!waiting, |d| {
                            d.child(quick_cap(t("quick_pick"), palette, true, true))
                        }))
                        .when(editable, |d| {
                            d.cursor_pointer()
                                .hover(move |d| d.border_color(palette.rope))
                                .active(|d| d.opacity(0.8))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.capture_for(Some(slot), cx)
                                }))
                        });
                    cells = cells.child(cell);
                }
                options = options.child(cells);
            }
            options = options.child(small(t("quick_hint")));
        } else {
            let mut mods = div().flex().gap(px(6.));
            let mut caps = div()
                .relative()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.));
            for (bit, label) in [(1, "Ctrl"), (2, "Alt"), (4, "Shift")] {
                let selected = settings.quick_mods & bit != 0;
                mods = mods.child(
                    div()
                        .id(("quick-mod", bit as usize))
                        .h(px(28.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .border_1()
                        .border_color(border)
                        .bg(palette.card)
                        .text_size(px(12.))
                        .font_family("Consolas")
                        .text_color(palette.ink)
                        .child(label)
                        .when(selected, |d| {
                            d.bg(palette.accent)
                                .border_color(palette.accent)
                                .text_color(rgb(0xFFFFFF))
                        })
                        .when(editable && settings.quick_mods != bit, |d| {
                            d.cursor_pointer()
                                .hover(move |d| d.border_color(palette.rope))
                                .active(|d| d.opacity(0.8))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.change_quick(cx, |s| s.quick_mods ^= bit)
                                }))
                        }),
                );
                if selected {
                    caps = caps
                        .child(quick_cap(label, palette, false, false))
                        .child(small("+"));
                }
            }
            for (slot, registered) in registered.into_iter().enumerate() {
                if slot > 0 {
                    caps = caps.child(small("/"));
                }
                caps = caps.child(quick_cap(
                    &(slot + 1).to_string(),
                    palette,
                    false,
                    enabled && !registered,
                ));
            }
            options = options
                .child(
                    row(t("quick_modifiers"))
                        .child(mods)
                        .child(small(t("quick_modifiers_hint"))),
                )
                .child(
                    div()
                        .relative()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(border)
                        .bg(palette.card)
                        .px(px(14.))
                        .pt(px(20.))
                        .pb(px(12.))
                        .child(
                            div()
                                .absolute()
                                .left(px(18.))
                                .right(px(18.))
                                .top(px(24.))
                                .h(px(1.))
                                .bg(palette.rope),
                        )
                        .child(caps),
                )
                .when(enabled && registered.contains(&false), |d| {
                    d.child(small(t("quick_failed")))
                });
        }
        div()
            .mt(px(22.))
            .pt(px(18.))
            .border_t_1()
            .border_dashed()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_start()
                    .gap(px(24.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t("quick_paste")),
                            )
                            .child(small(t("quick_desc"))),
                    )
                    .child(
                        widgets::switch_track("quick-toggle", enabled, palette)
                            .flex_shrink_0()
                            .when(!self.capturing, |d| {
                                d.on_click(cx.listener(|view, _, _, cx| {
                                    view.change_quick(cx, |s| s.quick_paste = !s.quick_paste);
                                }))
                            }),
                    ),
            )
            .child(options)
    }
}

fn quick_cap(label: &str, palette: Palette, compact: bool, marked: bool) -> Div {
    let edge = theme::with_alpha(palette.ink_soft, 65);
    div()
        .h(px(if compact { 24. } else { 28. }))
        .min_w(px(if compact { 26. } else { 30. }))
        .px(px(if compact { 5. } else { 8. }))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(edge)
        .bg(palette.card)
        .text_color(palette.ink)
        .font_family("Consolas")
        .text_size(px(if compact { 10.5 } else { 11. }))
        .font_weight(FontWeight::SEMIBOLD)
        .shadow(vec![BoxShadow::new(
            px(0.),
            px(if compact { 1. } else { 2. }),
            edge.into(),
        )])
        .when(marked, |d| {
            d.bg(theme::with_alpha(palette.accent, 22))
                .border_color(palette.accent)
                .text_color(palette.accent)
        })
        .child(label.to_string())
}

/// 整页：行头 + 绳段卡 + 状态行。
fn page(
    palette: Palette,
    lang: Lang,
    hotkey: &str,
    capturing: bool,
    status: Option<&str>,
    status_ok: bool,
    rejecting: bool,
    motion: Option<f32>,
    rebind_button: impl IntoElement,
) -> Div {
    let tone = if capturing {
        Tone::Capturing
    } else if status.is_some() {
        if status_ok { Tone::Ok } else { Tone::Bad }
    } else {
        Tone::Idle
    };

    let soft = palette.ink_soft;
    let accent = palette.accent;
    let green = rgb(0x4A7C59);
    let paper = palette.card;

    // 失败态只在「被拒组合还挂在绳上」时标红；2.4s 后回落旧值，
    // 键帽与边框恢复常态，只留红色小标和状态行。
    let bad_now = tone == Tone::Bad && rejecting;

    let (tag, tag_color) = match (tone, lang) {
        (Tone::Capturing, Lang::Zh) => ("等待输入", accent),
        (Tone::Capturing, Lang::En) => ("Waiting", accent),
        (Tone::Ok, Lang::Zh) => ("已生效", green),
        (Tone::Ok, Lang::En) => ("Updated", green),
        (Tone::Bad, Lang::Zh) => ("注册失败", accent),
        (Tone::Bad, Lang::En) => ("Failed", accent),
        (_, Lang::Zh) => ("当前组合", soft),
        (_, Lang::En) => ("Current", soft),
    };

    let border = if bad_now {
        theme::with_alpha(accent, 120)
    } else {
        theme::with_alpha(soft, 40)
    };

    let head = div()
        .flex()
        .items_start()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.ink)
                        .child(i18n::t(lang, "hotkey")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(soft)
                        .child(i18n::t(lang, "rebind_hint")),
                ),
        )
        .child(rebind_button);

    // 键帽层：捕获时旧键帽淡出；成功时从上方落位。
    let caps = div()
        .absolute()
        .top(px(CAP_TOP))
        .left(px(0.))
        .right(px(0.))
        .flex()
        .justify_center()
        .child(caps_row(
            palette,
            lang,
            hotkey,
            if bad_now {
                Tone::Bad
            } else if tone == Tone::Bad {
                Tone::Idle
            } else {
                tone
            },
        ));
    let caps: AnyElement = match tone {
        Tone::Capturing => caps.opacity(0.38).into_any_element(),
        Tone::Ok => dropping(caps, motion.unwrap_or(0.26)),
        _ => caps.into_any_element(),
    };

    let line = div().absolute().inset_0().child(rope(palette)).child(caps);
    let line: AnyElement = match tone {
        Tone::Capturing if motion.is_some() => breathing(line, motion.unwrap_or_default()),
        Tone::Bad if rejecting => shaking(line, motion.unwrap_or(0.26)),
        _ => line.into_any_element(),
    };

    let tag_pill = round(
        div()
            .absolute()
            .top(px(10.))
            .left(px(16.))
            .h(px(20.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .bg(paper)
            .border_1()
            .border_dashed()
            .border_color(theme::with_alpha(soft, 46))
            .text_size(px(11.))
            .text_color(tag_color),
        999.,
    )
    .child(pill(tag_color, 5.0))
    .child(tag);

    let tray = round(
        div()
            .relative()
            .mt(px(14.))
            .h(px(132.))
            .w_full()
            .bg(paper)
            .border_1()
            .border_color(border)
            .shadow_sm()
            .overflow_hidden(),
        14.,
    )
    .child(line)
    .child(tag_pill);

    // 状态行固定 18 高，出现/消失不让页面跳动。
    let mut status_row = div()
        .mt(px(10.))
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(11.5));
    match (tone, status) {
        (Tone::Capturing, _) => {
            status_row = status_row.text_color(soft).child(match lang {
                Lang::Zh => "按 Esc 取消",
                Lang::En => "Esc cancels",
            });
        }
        (_, Some(text)) => {
            let color = if tone == Tone::Ok { green } else { accent };
            status_row = status_row
                .text_color(color)
                .child(pill(color, 6.0))
                .child(text.to_string());
        }
        _ => {}
    }

    div()
        .flex()
        .flex_col()
        .child(head)
        .child(tray)
        .child(status_row)
}
