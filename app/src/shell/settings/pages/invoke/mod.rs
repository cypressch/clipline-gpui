//! 呼出与快捷键页：绳上挂键帽，改键时绳上留一个空夹位。
//!
//! 页面结构、状态与动效编排都在这里；键帽/木夹见 keycap.rs，绳与动效见 rope.rs。
//! 视觉规范：design/clipline-rope/invoke-spec.md。

mod keycap;
mod rope;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;

use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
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
        cx: &mut Context<Self>,
    ) -> Div {
        let current_hotkey = settings.hotkey_clip.clone();
        // 失败后的 2.4s 内先把被拒的组合键挂在绳上，之后回落生效值。
        let hotkey = self
            .rejected
            .clone()
            .unwrap_or_else(|| current_hotkey.clone());
        let capturing = self.capturing;
        let status = self.status.clone().or_else(|| {
            crate::platform::hotkey::startup_error()
                .map(|_| i18n::t(lang, "hotkey_taken").to_string())
        });
        let status_ok = self.status_ok;
        let rejecting = self.rejected.is_some();
        let button_label = if capturing {
            i18n::t(lang, "capturing")
        } else {
            i18n::t(lang, "rebind")
        };
        let rebind_button = Button::new("rebind")
            .label(button_label)
            .secondary()
            .on_click(cx.listener(|this, _, _, cx| {
                this.begin_capture(cx);
            }));
        content.child(page(
            palette,
            lang,
            &hotkey,
            capturing,
            status.as_deref(),
            status_ok,
            rejecting,
            rebind_button,
        ))
    }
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
    let paper = rgb(0xFFFDFB);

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
        Tone::Ok => dropping(caps, hotkey),
        _ => caps.into_any_element(),
    };

    let line = div().absolute().inset_0().child(rope(palette)).child(caps);
    let line: AnyElement = match tone {
        Tone::Capturing => breathing(line),
        Tone::Bad if rejecting => shaking(line, status.unwrap_or_default()),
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
