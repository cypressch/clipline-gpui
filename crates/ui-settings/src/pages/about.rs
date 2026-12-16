//! 关于页：纸卡版本签、麻绳频率签与更新操作。

use ui_kit::theme::rs;
use ui_kit::widgets::{ActionTone, button, button_ghost, paper_action, segmented};
use clip_win::shell_open;
use clip_win::update::self as net;
use clip_store::settings::Frequency;
use ui_kit::i18n::Lang;
use ui_kit::theme;
use ui_kit::theme::Palette;
use crate::hooks::{get, update::State};
use clip_core::version;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

fn build_stamp() -> &'static str {
    get().build_stamp
}

pub(in crate::settings) fn update_dot() -> Div {
    div().size(px(6.)).rounded(rs(3.)).bg(rgb(0xd7643e))
}

fn title(text: &'static str) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn section() -> Div {
    div().mt(px(24.)).flex().flex_col()
}

fn border(p: Palette) -> Rgba {
    theme::with_alpha(p.ink_soft, 48)
}

fn paper(p: Palette) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(p.card, 0.),
        linear_color_stop(
            if p.card == rgb(0xffffff) {
                rgb(0xfffdf9)
            } else {
                p.panel
            },
            1.,
        ),
    )
}

fn logo(p: Palette) -> Div {
    div()
        .relative()
        .size(px(62.))
        .flex_shrink_0()
        .rounded(rs(14.))
        .bg(theme::with_alpha(p.accent, 35))
        .border_1()
        .border_color(theme::with_alpha(p.accent, 55))
        .child(
            div()
                .absolute()
                .left(px(7.))
                .right(px(7.))
                .top(px(16.))
                .h(px(2.))
                .rounded(rs(1.))
                .bg(p.rope),
        )
        .child(
            div()
                .absolute()
                .left(px(18.))
                .top(px(19.))
                .w(px(24.))
                .h(px(30.))
                .rounded(rs(4.))
                .bg(p.card)
                .border_1()
                .border_color(border(p))
                .shadow_sm()
                .children([7., 12., 17.].map(|y| {
                    div()
                        .absolute()
                        .left(px(3.))
                        .right(px(3.))
                        .top(px(y))
                        .h(px(1.))
                        .bg(border(p))
                })),
        )
        .child(
            div()
                .absolute()
                .left(px(26.))
                .top(px(11.))
                .w(px(8.))
                .h(px(13.))
                .rounded(rs(3.))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(p.peg_top, 0.),
                    linear_color_stop(p.peg_bottom, 1.),
                )),
        )
}

fn slim(text: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .text_size(px(11.))
        .text_color(p.ink_soft)
        .child(text.into())
}

fn tag(text: &'static str, dot: bool, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(9.))
        .py(px(2.))
        .rounded(rs(9.))
        .text_size(px(11.))
        .text_color(p.ink_soft)
        .bg(p.card)
        .border_1()
        .border_color(border(p))
        .children(dot.then(|| div().size(px(5.)).rounded(rs(2.5)).bg(rgb(0xcd923b))))
        .child(text)
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn paragraph(text: &'static str, size: f32, height: f32, p: Palette) -> Div {
    div()
        .max_w(px(620.))
        .text_size(px(size))
        .line_height(px(height))
        .text_color(p.ink_soft)
        .child(text)
}

fn help_row(label: &'static str, detail: String, actions: Div, divided: bool, p: Palette) -> Div {
    let row = row()
        .justify_between()
        .gap_x(px(14.))
        .py(px(11.))
        .child(
            div()
                .flex_1()
                .min_w(px(150.))
                .child(title(label).text_size(px(12.5)))
                .child(
                    slim(detail, p)
                        .mt(px(2.))
                        .font_family("Consolas")
                        .overflow_hidden(),
                ),
        )
        .child(actions.gap(px(6.)));
    if divided {
        row.border_b_1().border_color(border(p))
    } else {
        row
    }
}

fn help_button(
    id: &'static str,
    label: &'static str,
    p: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_ghost(id, label, p, click)
        .h(px(24.))
        .px(px(10.))
        .text_size(px(11.))
        .bg(p.card)
        .border_1()
        .border_color(border(p))
        .hover(move |s| s.bg(p.panel).border_color(p.rope))
        .active(|s| s.opacity(0.75))
}

fn primary_button(
    id: &'static str,
    label: &'static str,
    p: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button(id, label, p, click)
        .h(px(34.))
        .px(px(20.))
        .text_size(px(13.))
        .rounded(rs(8.))
        .shadow_sm()
        .active(|s| s.opacity(0.75))
}

fn secondary_button(
    id: &'static str,
    label: &'static str,
    p: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_ghost(id, label, p, click)
        .h(px(34.))
        .px(px(20.))
        .text_size(px(13.))
        .rounded(rs(8.))
        .active(|s| s.opacity(0.75))
}

pub(in crate::settings) fn render(
    content: Div,
    s: &clip_store::settings::Settings,
    lang: Lang,
    p: Palette,
    cx: &App,
) -> Div {
    let state = &(get().update.state)(cx);
    let never = s.update_check == Frequency::Never;
    let busy = matches!(
        state,
        State::Checking | State::Downloading(..) | State::Ready(..) | State::Restarting
    );
    let stamp = if s.update_last_check == 0 {
        ui_kit::i18n::t(lang, "settings.about.not_checked_yet").to_owned()
    } else {
        let minutes = (get().update.now)().saturating_sub(s.update_last_check) / 60_000;
        let ago = if minutes < 1 {
            ui_kit::i18n::t(lang, "settings.about.just_now").to_owned()
        } else if minutes < 60 {
            format!("{minutes}{}", ui_kit::i18n::t(lang, "settings.about.min_ago"))
        } else if minutes < 1440 {
            format!("{}{}", minutes / 60, ui_kit::i18n::t(lang, "settings.about.h_ago"))
        } else {
            format!("{}{}", minutes / 1440, ui_kit::i18n::t(lang, "settings.about.d_ago"))
        };
        format!("{}{ago}", ui_kit::i18n::t(lang, "settings.about.last_checked"))
    };
    let check_label = if busy {
        ui_kit::i18n::t(lang, "settings.about.checking")
    } else {
        ui_kit::i18n::t(lang, "settings.about.check_for_updates")
    };
    let check_button = paper_action("about-check", p, ActionTone::Primary, !busy)
        .h(px(34.))
        .px(px(14.))
        .rounded(rs(8.))
        .bg(p.card.blend(theme::with_alpha(p.accent, if busy { 42 } else { 92 })))
        .text_size(px(13.))
        .child(check_label)
        .when(!busy, |d| d.hover(move |s| {
            s.bg(p.card.blend(theme::with_alpha(p.accent, 116)))
        }).on_click(|_, _, cx| (get().update.check)(cx, true)));
    let path = clip_store::paths::data_dir();
    let version_card = row()
        .gap(px(18.))
        .px(px(20.))
        .py(px(18.))
        .overflow_hidden()
        .rounded(rs(14.))
        .bg(paper(p))
        .border_1()
        .border_color(border(p))
        .shadow_sm()
        .child(div().absolute().left_0().right_0().top_0().h(px(1.)).bg(theme::with_alpha(p.rope, 140)))
        .child(logo(p))
        .child(
            div().flex_1().min_w(px(160.)).flex().flex_col()
                .child(
                    row()
                        .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).child(ui_kit::i18n::t(lang, "settings.about.product_name")))
                        .child(
                            div().px_2().py(px(2.)).rounded(rs(9.))
                                .bg(theme::with_alpha(p.accent, 30)).text_color(p.ink)
                                .text_size(px(12.)).font_weight(FontWeight::SEMIBOLD)
                                .font_family("Consolas").child(format!("v{}", version::VERSION)),
                        )
                        .child(
                            div().px(px(7.)).py(px(1.)).rounded(rs(9.)).border_1().border_color(border(p))
                                .text_size(px(10.5)).text_color(p.ink_soft)
                                .child(if version::CHANNEL == "portable" { ui_kit::i18n::t(lang, "settings.about.portable") } else { "dev" }),
                        ),
                )
                .child(paragraph(ui_kit::i18n::t(lang, "settings.about.copied_text_images_and_files_hang"), 12., 19., p).mt(px(5.)))
                .child(
                    row().mt(px(3.)).gap(px(4.))
                        .child(slim(ui_kit::i18n::t(lang, "settings.about.build"), p))
                        .child(slim(build_stamp(), p).font_family("Consolas"))
                        .child(slim(ui_kit::i18n::t(lang, "settings.about.data_stays_on_this_device"), p))
                        .child(slim(path.file_name().unwrap_or_default().to_string_lossy().into_owned(), p).font_family("Consolas")),
                ),
        )
        .child(
            div().flex().flex_col().ml_auto().flex_shrink_0().items_end().gap(px(6.))
                .child(check_button)
                .child(slim(stamp, p)),
        );

    let intro = section().child(title(ui_kit::i18n::t(lang, "settings.about.about_clipline")))
        .child(paragraph(ui_kit::i18n::t(lang, "settings.about.clipline_keeps_your_windows_clipboard_history"), 12.5, 22., p).mt(px(6.)))
        .child(row().gap(px(6.)).mt(px(10.)).children([
            ui_kit::i18n::t(lang, "settings.about.local"), ui_kit::i18n::t(lang, "settings.about.portable_2"), ui_kit::i18n::t(lang, "settings.about.no_uploads"), ui_kit::i18n::t(lang, "settings.about.open_source_apache_2_0"),
        ].map(|label| tag(label, true, p))));

    let picks = segmented(
        "update-frequency",
        [
            (Frequency::Daily, ui_kit::i18n::t(lang, "settings.about.daily")),
            (Frequency::Three, ui_kit::i18n::t(lang, "settings.about.every_3_days")),
            (Frequency::Weekly, ui_kit::i18n::t(lang, "settings.about.weekly")),
            (Frequency::Never, ui_kit::i18n::t(lang, "settings.about.never")),
        ]
        .map(|(value, label)| (value, label.to_owned())),
        s.update_check,
        |freq, _, cx| (get().update.frequency)(cx, freq),
    );
    let (headline, color) = match state {
        State::Idle if never => (
            ui_kit::i18n::t(lang, "settings.about.automatic_checks_are_off_you_can")
            .into(),
            p.rope,
        ),
        State::Idle => (ui_kit::i18n::t(lang, "settings.about.no_update_check_yet").into(), p.rope),
        State::Checking => (
            ui_kit::i18n::t(lang, "settings.about.checking_github_releases").into(),
            rgba(0xe3a147ff),
        ),
        State::Latest => (
            format!("{} · v{}", ui_kit::i18n::t(lang, "settings.about.up_to_date"), version::VERSION),
            rgba(0x45945bff),
        ),
        State::Available(r) => (
            format!("{} v{}", ui_kit::i18n::t(lang, "settings.about.new_version"), r.version),
            rgba(0xd7643eff),
        ),
        State::Downloading(r, _) => (
            format!("{} v{}", ui_kit::i18n::t(lang, "settings.about.downloading"), r.version),
            rgba(0xd7643eff),
        ),
        State::Ready(r) => (
            format!(
                "{} v{}",
                ui_kit::i18n::t(lang, "settings.about.verified_and_ready_to_restart"),
                r.version
            ),
            rgba(0x45945bff),
        ),
        State::Restarting => (
            ui_kit::i18n::t(lang, "settings.about.preparing_to_replace_and_restart").into(),
            p.ink_soft,
        ),
        State::Error(_, _) => (
            ui_kit::i18n::t(lang, "settings.about.update_failed_retry_or_open_the")
            .into(),
            rgba(0xd7643eff),
        ),
    };
    let frequency_hint = match s.update_check {
        Frequency::Daily => ui_kit::i18n::t(lang, "settings.about.checks_daily_and_only_flags_new"),
        Frequency::Three => ui_kit::i18n::t(lang, "settings.about.checks_every_three_days_and_only"),
        Frequency::Weekly => ui_kit::i18n::t(lang, "settings.about.checks_weekly_and_only_flags_new"),
        Frequency::Never => ui_kit::i18n::t(lang, "settings.about.you_can_still_check_manually"),
    };
    let mut updates = section()
        .child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(title(ui_kit::i18n::t(lang, "settings.about.updates")))
                .child(
                    row()
                        .justify_end()
                        .child(slim(ui_kit::i18n::t(lang, "settings.about.check_frequency"), p).text_size(px(11.5)))
                        .child(picks),
                ),
        )
        .child(
            row()
                .mt(px(12.))
                .min_h(px(24.))
                .child(div().size(px(8.)).rounded(rs(4.)).bg(color))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(headline),
                )
                .children(
                    (!never || !matches!(state, State::Idle)).then(|| slim(frequency_hint, p)),
                ),
        );
    if let State::Error(_, details) = state {
        updates = updates.child(slim(*details, p)).child(
            row()
                .children(matches!(state, State::Error(None, _)).then(|| {
                    button_ghost(
                        "about-recheck",
                        ui_kit::i18n::t(lang, "settings.about.retry_check"),
                        p,
                        |_, _, cx| (get().update.check)(cx, true),
                    )
                }))
                .child(button_ghost(
                    "about-error-release",
                    ui_kit::i18n::t(lang, "settings.about.open_release_page"),
                    p,
                    |_, _, cx| cx.open_url(net::RELEASES),
                )),
        );
    }
    if let State::Available(r)
    | State::Downloading(r, _)
    | State::Ready(r)
    | State::Error(Some(r), _) = state
    {
        let size = r.size().unwrap_or(0);
        let mut actions = row();
        match state {
            State::Downloading(_, done) => {
                let percent = (*done as f32 / size.max(1) as f32).clamp(0., 1.);
                updates = updates.child(
                    row()
                        .mt(px(8.))
                        .gap(px(10.))
                        .child(
                            div()
                                .w(px(240.))
                                .max_w_full()
                                .h(px(4.))
                                .rounded(rs(2.))
                                .overflow_hidden()
                                .child(div().size_full().flex().gap(px(4.)).children(
                                    (0..24).map(|_| {
                                        div().w(px(6.)).h_full().flex_shrink_0().bg(p.rope)
                                    }),
                                ))
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .h_full()
                                        .w(relative(percent))
                                        .rounded(rs(2.))
                                        .bg(p.accent),
                                ),
                        )
                        .child(
                            slim(
                                format!(
                                    "{:.0}% · {:.1} / {:.1} MB",
                                    percent * 100.,
                                    *done as f64 / 1_000_000.,
                                    size as f64 / 1_000_000.
                                ),
                                p,
                            )
                            .font_family("Consolas"),
                        ),
                );
            }
            State::Ready(..) => {
                actions = actions.child(primary_button(
                    "about-restart",
                    ui_kit::i18n::t(lang, "settings.about.restart_and_update"),
                    p,
                    |_, _, cx| (get().update.restart)(cx),
                ));
            }
            _ => {
                actions = if r.can_download() {
                    let release = (*r).clone();
                    actions.child(primary_button(
                        "about-download",
                        ui_kit::i18n::t(lang, "settings.about.download_update"),
                        p,
                        move |_, _, cx| (get().update.download)(cx, release.clone()),
                    ))
                } else {
                    actions.child(primary_button(
                        "about-release",
                        ui_kit::i18n::t(lang, "settings.about.open_downloads"),
                        p,
                        |_, _, cx| cx.open_url(net::RELEASES),
                    ))
                };
                let version = r.version.clone();
                actions = actions
                    .child(secondary_button(
                        "about-later",
                        ui_kit::i18n::t(lang, "settings.about.later"),
                        p,
                        |_, _, cx| (get().update.dismiss)(cx, None),
                    ))
                    .child(secondary_button(
                        "about-skip",
                        ui_kit::i18n::t(lang, "settings.about.skip_this_version"),
                        p,
                        move |_, _, cx| (get().update.dismiss)(cx, Some(version.clone())),
                    ));
            }
        }
        if matches!(state, State::Downloading(..) | State::Ready(..)) {
            actions = actions.child(secondary_button(
                "about-cancel",
                ui_kit::i18n::t(lang, "settings.about.cancel_update"),
                p,
                |_, _, cx| (get().update.cancel)(cx),
            ));
        }
        let release_card = div()
            .mt(px(12.))
            .px(px(16.))
            .pt(px(14.))
            .pb(px(13.))
            .overflow_hidden()
            .rounded(rs(10.))
            .bg(paper(p))
            .border_1()
            .border_color(border(p))
            .shadow_sm()
            .child(
                div()
                    .absolute()
                    .left(px(-1.))
                    .top(px(-1.))
                    .bottom(px(-1.))
                    .w(px(3.))
                    .bg(p.accent),
            )
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_size(px(13.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.ink)
                            .child(format!("v{}", r.version)),
                    )
                    .children(
                        (!r.date.is_empty())
                            .then(|| slim(format!("{}{}", r.date, ui_kit::i18n::t(lang, "settings.about.release_date_suffix")), p)),
                    )
                    .children(r.size().map(|bytes| {
                        slim(
                            format!(
                                "{:.1} MB · {}",
                                bytes as f64 / 1_000_000.,
                                ui_kit::i18n::t(lang, "settings.about.portable_exe")
                            ),
                            p,
                        )
                    })),
            );
        let notes = div().mt(px(9.)).children(r.notes.iter().map(|note| {
            div()
                .flex()
                .gap(px(8.))
                .pl(px(4.))
                .text_size(px(12.))
                .line_height(px(20.))
                .text_color(p.ink_soft)
                .child(div().flex_shrink_0().child("•"))
                // 正文按条目剩余宽度换行，长说明沿用设置页的纵向滚动。
                .child(div().flex_1().min_w_0().child(note.clone()))
        }));
        updates = updates.child(release_card
            .children((!r.notes.is_empty()).then_some(notes))
            .child(actions.mt(px(12.)))
            .child(paragraph(ui_kit::i18n::t(lang, "settings.about.the_download_is_checked_with_sha"), 10.5, 17., p).mt(px(9.))));
    }
    if !s.update_skipped.is_empty() {
        updates = updates.child(
            row()
                .child(slim(
                    format!("{} v{}", ui_kit::i18n::t(lang, "settings.about.skipped"), s.update_skipped),
                    p,
                ))
                .child(button_ghost(
                    "about-unskip",
                    ui_kit::i18n::t(lang, "settings.about.clear_skip"),
                    p,
                    |_, _, cx| (get().update.clear_skip)(cx),
                )),
        );
    }
    if let Some(backup) = std::env::current_exe().ok().and_then(|exe| {
        let mut path = exe.into_os_string();
        path.push(".bak");
        let path = std::path::PathBuf::from(path);
        path.is_file().then_some(path)
    }) {
        updates = updates.child(slim(
            format!(
                "{} {}",
                ui_kit::i18n::t(lang, "settings.about.previous_executable"),
                backup.display()
            ),
            p,
        ));
    }
    updates = updates.child(paragraph(ui_kit::i18n::t(lang, "settings.about.update_checks_use_github_s_public"), 11., 18., p).mt(px(10.)));

    let path_text = path.display().to_string();
    let log = clip_store::paths::log_dir().join("clipline.log");
    let help = section()
        .child(title(ui_kit::i18n::t(lang, "settings.about.data_and_help")))
        .child(help_row(
            ui_kit::i18n::t(lang, "settings.about.data_folder"),
            path_text.clone(),
            row()
                .child(help_button(
                    "about-data",
                    ui_kit::i18n::t(lang, "settings.about.open"),
                    p,
                    move |_, _, _| {
                        if let Err(e) = shell_open::open_path(&path) {
                            eprintln!("打开数据目录失败：{e}");
                        }
                    },
                ))
                .child(help_button(
                    "about-copy",
                    ui_kit::i18n::t(lang, "settings.about.copy_path"),
                    p,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(path_text.clone()))
                    },
                )),
            true,
            p,
        ))
        .child(help_row(
            ui_kit::i18n::t(lang, "settings.about.log"),
            log.display().to_string(),
            row().child(help_button(
                "about-log",
                ui_kit::i18n::t(lang, "settings.about.open"),
                p,
                move |_, _, _| {
                    let path = if log.is_file() {
                        &log
                    } else {
                        log.parent().unwrap_or(&log)
                    };
                    if let Err(e) = shell_open::open_path(path) {
                        eprintln!("打开日志失败：{e}");
                    }
                },
            )),
            true,
            p,
        ))
        .child(help_row(
            ui_kit::i18n::t(lang, "settings.about.project_and_feedback"),
            net::HOME.trim_start_matches("https://").to_owned(),
            row()
                .child(help_button(
                    "about-home",
                    ui_kit::i18n::t(lang, "settings.about.project_home"),
                    p,
                    |_, _, cx| cx.open_url(net::HOME),
                ))
                .child(help_button(
                    "about-issues",
                    ui_kit::i18n::t(lang, "settings.about.report_an_issue"),
                    p,
                    |_, _, cx| cx.open_url(&format!("{}/issues", net::HOME)),
                )),
            false,
            p,
        ));
    let credits = section().child(title(ui_kit::i18n::t(lang, "settings.about.open_source_and_credits")))
        .child(paragraph(ui_kit::i18n::t(lang, "settings.about.clipline_is_open_source_under_apache"), 12., 20., p).mt(px(6.)))
        .child(row().gap(px(6.)).mt(px(10.)).children(
            ["GPUI 0.3.15", "gpui-kit 0.12", "SQLite", "libwebp", "rodio", "serde"].map(|label| tag(label, false, p)),
        ));
    content.child(
        div()
            .mt(px(4.))
            .pb(px(8.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(version_card)
            .child(intro)
            .child(updates)
            .child(help)
            .child(credits),
    )
}
