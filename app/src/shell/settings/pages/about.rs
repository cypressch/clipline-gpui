//! 关于页：纸卡版本签、麻绳频率签与更新操作。

use super::super::widgets::{button, button_ghost};
use crate::{
    platform::{
        shell_open,
        update::{self as net, Frequency},
    },
    shell::{
        i18n::Lang,
        theme::{self, Palette},
        update::{self, State},
    },
    storage, version,
};
use gpui_kit::*;

pub(in crate::shell::settings) fn update_dot() -> Div {
    div().size(px(6.)).rounded_full().bg(rgb(0xd7643e))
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
        .rounded(px(14.))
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
                .rounded_full()
                .bg(p.rope),
        )
        .child(
            div()
                .absolute()
                .left(px(18.))
                .top(px(19.))
                .w(px(24.))
                .h(px(30.))
                .rounded(px(4.))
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
                .rounded(px(3.))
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
        .rounded_full()
        .text_size(px(11.))
        .text_color(p.ink_soft)
        .bg(p.card)
        .border_1()
        .border_color(border(p))
        .children(dot.then(|| div().size(px(5.)).rounded_full().bg(rgb(0xcd923b))))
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
        .rounded(px(8.))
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
        .rounded(px(8.))
        .active(|s| s.opacity(0.75))
}

pub(in crate::shell::settings) fn render(
    content: Div,
    s: &storage::Settings,
    lang: Lang,
    p: Palette,
    cx: &App,
) -> Div {
    let zh = lang == Lang::Zh;
    let tr = |zh_text: &'static str, en_text: &'static str| if zh { zh_text } else { en_text };
    let state = &update::read(cx).state;
    let never = s.update_check == Frequency::Never;
    let busy = matches!(
        state,
        State::Checking | State::Downloading(..) | State::Ready(..) | State::Restarting
    );
    let stamp = if s.update_last_check == 0 {
        tr("尚未检查", "Not checked yet").to_owned()
    } else {
        let minutes = update::now().saturating_sub(s.update_last_check) / 60_000;
        let ago = if minutes < 1 {
            tr("刚刚", "just now").to_owned()
        } else if minutes < 60 {
            format!("{minutes}{}", tr(" 分钟前", " min ago"))
        } else if minutes < 1440 {
            format!("{}{}", minutes / 60, tr(" 小时前", " h ago"))
        } else {
            format!("{}{}", minutes / 1440, tr(" 天前", " d ago"))
        };
        format!("{}{ago}", tr("上次检查：", "Last checked: "))
    };
    let check_label = tr("检查更新", "Check for updates");
    let path = storage::data_dir();
    let version_card = row()
        .gap(px(18.))
        .px(px(20.))
        .py(px(18.))
        .overflow_hidden()
        .rounded(px(14.))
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
                        .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).child("ClipLine"))
                        .child(
                            div().px_2().py(px(2.)).rounded_full()
                                .bg(theme::with_alpha(p.accent, 30)).text_color(p.ink)
                                .text_size(px(12.)).font_weight(FontWeight::SEMIBOLD)
                                .font_family("Consolas").child(format!("v{}", version::VERSION)),
                        )
                        .child(
                            div().px(px(7.)).py(px(1.)).rounded_full().border_1().border_color(border(p))
                                .text_size(px(10.5)).text_color(p.ink_soft)
                                .child(if version::CHANNEL == "portable" { tr("便携版", "Portable") } else { "dev" }),
                        ),
                )
                .child(paragraph(tr(
                    "复制过的文字、图片、文件都会挂到一排晾衣绳上，点一下又复制回剪贴板。",
                    "Copied text, images and files hang on a line. Click a clip to copy it again.",
                ), 12., 19., p).mt(px(5.)))
                .child(
                    row().mt(px(3.)).gap(px(4.))
                        .child(slim(tr("构建", "Build"), p))
                        .child(slim(version::build_stamp(), p).font_family("Consolas"))
                        .child(slim(tr("· 数据只在本机", "· Data stays on this device"), p))
                        .child(slim(path.file_name().unwrap_or_default().to_string_lossy().into_owned(), p).font_family("Consolas")),
                ),
        )
        .child(
            div().flex().flex_col().ml_auto().flex_shrink_0().items_end().gap(px(6.))
                .child(if busy {
                    div().h(px(34.)).px(px(20.)).flex().items_center().rounded(px(8.))
                        .bg(border(p)).text_size(px(13.)).text_color(p.ink_soft).child(check_label).into_any_element()
                } else {
                    primary_button("about-check", check_label, p, |_, _, cx| update::check(cx, true)).into_any_element()
                })
                .child(slim(stamp, p)),
        );

    let intro = section().child(title(tr("软件简介", "About ClipLine")))
        .child(paragraph(tr(
            "ClipLine 是一个 Windows 剪贴板历史工具：复制即记录，按分类归堆、贴备注、全文搜索，用完点一下就复制回去。界面是一条全屏宽的透明晾衣绳，呼出时不抢当前窗口的焦点，收起像没出现过。数据保存在本机，不联网也能用，也不上传任何剪贴板内容。",
            "ClipLine keeps your Windows clipboard history as you copy. Organize clips by category, add notes, search full text and click a clip to copy it again. The transparent line spans the screen and opens without taking focus. Clipboard data stays on your device and is available offline.",
        ), 12.5, 22., p).mt(px(6.)))
        .child(row().gap(px(6.)).mt(px(10.)).children([
            tr("全程本地", "Local"), tr("便携免安装", "Portable"), tr("零上传", "No uploads"), tr("开源 Apache-2.0", "Open source · Apache-2.0"),
        ].map(|label| tag(label, true, p))));

    let mut picks = div().flex().items_center().gap(px(4.)).pt(px(7.)).child(
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(4.))
            .h(px(2.))
            .bg(p.rope),
    );
    for (freq, label) in [
        (Frequency::Daily, tr("每天", "Daily")),
        (Frequency::Three, tr("每三天", "Every 3 days")),
        (Frequency::Weekly, tr("每周", "Weekly")),
        (Frequency::Never, tr("永不更新", "Never")),
    ] {
        let selected = freq == s.update_check;
        picks = picks.child(
            div()
                .id(label)
                .h(px(24.))
                .px(px(9.))
                .rounded(px(4.))
                .border_1()
                .border_color(if selected { p.accent } else { border(p) })
                .flex()
                .items_center()
                .text_size(px(11.5))
                .bg(if selected {
                    theme::with_alpha(p.accent, 26)
                } else {
                    p.card
                })
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .cursor_pointer()
                .hover(move |style| style.border_color(if selected { p.accent } else { p.rope }))
                .active(|style| style.opacity(0.75))
                .child(
                    div()
                        .absolute()
                        .top(px(-6.))
                        .left(px(8.))
                        .w(px(8.))
                        .h(px(7.))
                        .rounded(px(2.))
                        .bg(if selected { p.accent } else { p.rope }),
                )
                .child(label)
                .on_click(move |_, _, cx| update::frequency(cx, freq)),
        );
    }
    let (headline, color) = match state {
        State::Idle if never => (
            tr(
                "自动更新检查已关闭，需要时可手动检查",
                "Automatic checks are off; you can still check manually",
            )
            .into(),
            p.rope,
        ),
        State::Idle => (tr("尚未检查更新", "No update check yet").into(), p.rope),
        State::Checking => (
            tr("正在访问 GitHub 发布页…", "Checking GitHub Releases…").into(),
            rgba(0xe3a147ff),
        ),
        State::Latest => (
            format!("{} · v{}", tr("已是最新", "Up to date"), version::VERSION),
            rgba(0x45945bff),
        ),
        State::Available(r) => (
            format!("{} v{}", tr("发现新版本", "New version"), r.version),
            rgba(0xd7643eff),
        ),
        State::Downloading(r, _) => (
            format!("{} v{}", tr("正在下载", "Downloading"), r.version),
            rgba(0xd7643eff),
        ),
        State::Ready(r, _) => (
            format!(
                "{} v{}",
                tr("校验通过，可重启更新", "Verified and ready to restart"),
                r.version
            ),
            rgba(0x45945bff),
        ),
        State::Restarting => (
            tr("正在准备替换并重启…", "Preparing to replace and restart…").into(),
            p.ink_soft,
        ),
        State::Error(_, _) => (
            tr(
                "更新未完成，可重试或打开发布页",
                "Update failed; retry or open the release page",
            )
            .into(),
            rgba(0xd7643eff),
        ),
    };
    let frequency_hint = match s.update_check {
        Frequency::Daily => tr(
            "每天自动检查一次，只在发现新版本时提醒",
            "Checks daily and only flags new releases",
        ),
        Frequency::Three => tr(
            "每三天自动检查一次，只在发现新版本时提醒",
            "Checks every three days and only flags new releases",
        ),
        Frequency::Weekly => tr(
            "每周自动检查一次，只在发现新版本时提醒",
            "Checks weekly and only flags new releases",
        ),
        Frequency::Never => tr("需要时可手动检查", "You can still check manually"),
    };
    let mut updates = section()
        .child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(title(tr("版本更新", "Updates")))
                .child(
                    row()
                        .justify_end()
                        .child(slim(tr("检查频率", "Check frequency"), p).text_size(px(11.5)))
                        .child(picks),
                ),
        )
        .child(
            row()
                .mt(px(12.))
                .min_h(px(24.))
                .child(div().size(px(8.)).rounded_full().bg(color))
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
        updates = updates.child(slim(details.clone(), p)).child(
            row()
                .children(matches!(state, State::Error(None, _)).then(|| {
                    button_ghost(
                        "about-recheck",
                        tr("重试检查", "Retry check"),
                        p,
                        |_, _, cx| update::check(cx, true),
                    )
                }))
                .child(button_ghost(
                    "about-error-release",
                    tr("打开发布页", "Open release page"),
                    p,
                    |_, _, cx| cx.open_url(net::RELEASES),
                )),
        );
    }
    if let State::Available(r)
    | State::Downloading(r, _)
    | State::Ready(r, _)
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
                                .rounded_full()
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
                                        .rounded_full()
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
                    tr("重启并更新", "Restart and update"),
                    p,
                    |_, _, cx| update::restart(cx),
                ));
            }
            _ => {
                actions = if r.can_download() {
                    let release = r.clone();
                    actions.child(primary_button(
                        "about-download",
                        tr("下载并更新", "Download update"),
                        p,
                        move |_, _, cx| update::download(cx, release.clone()),
                    ))
                } else {
                    actions.child(primary_button(
                        "about-release",
                        tr("打开下载页", "Open downloads"),
                        p,
                        |_, _, cx| cx.open_url(net::RELEASES),
                    ))
                };
                let version = r.version.clone();
                actions = actions
                    .child(secondary_button(
                        "about-later",
                        tr("稍后", "Later"),
                        p,
                        |_, _, cx| update::dismiss(cx, None),
                    ))
                    .child(secondary_button(
                        "about-skip",
                        tr("跳过此版本", "Skip this version"),
                        p,
                        move |_, _, cx| update::dismiss(cx, Some(version.clone())),
                    ));
            }
        }
        if matches!(state, State::Downloading(..) | State::Ready(..)) {
            actions = actions.child(secondary_button(
                "about-cancel",
                tr("取消更新", "Cancel update"),
                p,
                |_, _, cx| update::cancel(cx),
            ));
        }
        let release_card = div()
            .mt(px(12.))
            .px(px(16.))
            .pt(px(14.))
            .pb(px(13.))
            .overflow_hidden()
            .rounded(px(10.))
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
                            .then(|| slim(format!("{}{}", r.date, tr(" 发布", "")), p)),
                    )
                    .children(r.size().map(|bytes| {
                        slim(
                            format!(
                                "{:.1} MB · {}",
                                bytes as f64 / 1_000_000.,
                                tr("便携版 exe", "Portable exe")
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
                .child("•")
                .child(div().min_w(px(0.)).child(note.clone()))
        }));
        updates = updates.child(release_card
            .children((!r.notes.is_empty()).then_some(notes))
            .child(actions.mt(px(12.)))
            .child(paragraph(tr(
                "下载后先校验 SHA-256；替换在重启时完成，旧 exe 留一份 .bak；数据目录、设置与热键都不受影响。",
                "The download is checked with SHA-256. Restarting replaces the executable and keeps a .bak copy. Data, settings and shortcuts stay in place.",
            ), 10.5, 17., p).mt(px(9.))));
    }
    if !s.update_skipped.is_empty() {
        updates = updates.child(
            row()
                .child(slim(
                    format!("{} v{}", tr("已跳过", "Skipped"), s.update_skipped),
                    p,
                ))
                .child(button_ghost(
                    "about-unskip",
                    tr("不再跳过", "Clear skip"),
                    p,
                    |_, _, cx| update::clear_skip(cx),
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
                tr("旧版备份：", "Previous executable: "),
                backup.display()
            ),
            p,
        ));
    }
    updates = updates.child(paragraph(tr(
        "检查更新访问 GitHub 的公开发布接口，不上传剪贴板内容。永不更新仅关闭自动检查。更新只接受官方发布资产，校验不通过时请手动下载。",
        "Update checks use GitHub's public release API without uploading clipboard content. Never disables automatic checks. Updates accept only official release assets. If verification fails, download the release manually.",
    ), 11., 18., p).mt(px(10.)));

    let path_text = path.display().to_string();
    let log = storage::log_dir().join("clipline.log");
    let help = section()
        .child(title(tr("数据与帮助", "Data and help")))
        .child(help_row(
            tr("数据目录", "Data folder"),
            path_text.clone(),
            row()
                .child(help_button(
                    "about-data",
                    tr("打开", "Open"),
                    p,
                    move |_, _, _| {
                        if let Err(e) = shell_open::open_path(&path) {
                            eprintln!("打开数据目录失败：{e}");
                        }
                    },
                ))
                .child(help_button(
                    "about-copy",
                    tr("复制路径", "Copy path"),
                    p,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(path_text.clone()))
                    },
                )),
            true,
            p,
        ))
        .child(help_row(
            tr("日志", "Log"),
            log.display().to_string(),
            row().child(help_button(
                "about-log",
                tr("打开", "Open"),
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
            tr("项目主页与反馈", "Project and feedback"),
            net::HOME.trim_start_matches("https://").to_owned(),
            row()
                .child(help_button(
                    "about-home",
                    tr("打开主页", "Project home"),
                    p,
                    |_, _, cx| cx.open_url(net::HOME),
                ))
                .child(help_button(
                    "about-issues",
                    tr("报告问题", "Report an issue"),
                    p,
                    |_, _, cx| cx.open_url(&format!("{}/issues", net::HOME)),
                )),
            false,
            p,
        ));
    let credits = section().child(title(tr("开源与致谢", "Open source and credits")))
        .child(paragraph(tr(
            "ClipLine 以 Apache-2.0 许可开源，欢迎读源码、改主题、提问题。感谢这些组件：",
            "ClipLine is open source under Apache-2.0. Explore the source, customize themes or report an issue. Thanks to these projects:",
        ), 12., 20., p).mt(px(6.)))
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
