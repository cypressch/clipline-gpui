//! 通知偏好与音效设置；目录扫描不在界面线程执行。
use crate::shell::theme::rs;
use crate::notify;
use crate::notify::sound;
use crate::notify::sound::Cue;
use crate::shell::app_state;
use crate::shell::i18n;
use crate::shell::i18n::Lang;
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::*;
use crate::shell::theme;
use crate::shell::theme::Palette;
use clip_store::settings::Settings;
use component::{
    button::{Button, ButtonCustomVariant, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{prelude::FluentBuilder, *};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc};

type Flag = fn(&mut Settings) -> &mut bool;
#[derive(Default)]
pub(crate) struct SoundFiles {
    files: BTreeMap<String, PathBuf>,
    invalid: Vec<String>,
    ready: bool,
    scanning: bool,
    error: Option<String>,
}

/// 写盘成功后再应用，同一入口处理总闸变化。
fn save(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut next = app_state::read(cx).settings.clone();
    let enabled = next.notify_enabled;
    change(&mut next);
    match clip_store::settings::save_settings(&next) {
        Ok(()) => {
            if enabled != next.notify_enabled {
                notify::set_enabled(next.notify_enabled, cx);
            }
            app_state::install(cx, next);
        }
        Err(err) => notify::notice(notify::Class::Error, "nt_settings_error", err),
    }
}

/// 同一设置键的行和开关只绑定一次。
fn toggle(key: &'static str, on: bool, field: Flag, lang: Lang, p: Palette) -> impl IntoElement {
    row(
        i18n::t(lang, key),
        switch(key, on, p, move |_, _, cx| save(cx, |s| *field(s) = !on)),
    )
}

/// 灰态使用纯文本控件，不注册鼠标、滚轮或键盘操作。
fn inactive(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).child(text.into())
}

/// 用标题区分总闸、偏好、音效与文件来源。
fn heading(key: &'static str, lang: Lang) -> Div {
    div()
        .pt_3()
        .pb_1()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(i18n::t(lang, key))
}

impl SettingsView {
    /// 页面首次进入或点重扫时异步查目录。
    fn scan_sounds(&mut self, cx: &mut Context<Self>) {
        if self.sound_files.scanning {
            return;
        }
        self.sound_files.scanning = true;
        let settings = &app_state::read(cx).settings;
        let selected = [
            settings.sound_startup_file.clone(),
            settings.sound_copy_file.clone(),
            settings.sound_paste_file.clone(),
        ];
        cx.spawn(async move |this, cx| {
            let (files, invalid) = cx
                .background_executor()
                .spawn(async move {
                    let files = sound::scan();
                    let invalid = selected
                        .into_iter()
                        .filter(|key| files.get(key).is_some_and(|path| !sound::readable(path)))
                        .collect();
                    (files, invalid)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.sound_files.files = files;
                view.sound_files.invalid = invalid;
                view.sound_files.scanning = false;
                view.sound_files.ready = true;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 渲染九宫格、独立提示开关、音效行及本地文件清单。
    pub(crate) fn page_notify(
        &mut self,
        content: Div,
        s: &Settings,
        lang: Lang,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        if !self.sound_files.ready && !self.sound_files.scanning && s.notify_enabled {
            self.scan_sounds(cx);
        }
        let enabled = s.notify_enabled;
        let t = move |key| i18n::t(lang, key);
        let options = [
            "top-left",
            "top",
            "top-right",
            "left",
            "screen",
            "right",
            "bottom-left",
            "bottom",
            "bottom-right",
        ];
        let position = options
            .into_iter()
            .position(|pos| pos != "screen" && pos == s.notify_position)
            .unwrap_or(2);
        let mut grid = div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(5.))
            .rounded(rs(9.))
            .bg(p.panel)
            .shadow_sm();
        for (r, line) in options.chunks(3).enumerate() {
            let mut cells = div().flex().gap(px(5.));
            for (c, &key) in line.iter().enumerate() {
                let current = position == r * 3 + c;
                let cell = div()
                    .w(px(34.))
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(rs(5.))
                    .border_1()
                    .border_color(if current { p.accent } else { p.rope })
                    .when(!current && key != "screen", |cell| cell.border_dashed())
                    .text_size(px(9.5))
                    .bg(if current {
                        crate::shell::theme::with_alpha(p.accent, 45)
                    } else {
                        p.card
                    })
                    .text_color(p.ink_soft)
                    .child(if key == "screen" {
                        div().child(t(key))
                    } else {
                        div().size(px(5.)).rounded(rs(2.)).bg(if current {
                            p.accent
                        } else {
                            p.rope
                        })
                    });
                cells = if enabled && key != "screen" {
                    cells.child(
                        cell.id(key)
                            .cursor_pointer()
                            .hover(move |x| x.border_color(p.accent))
                            .tooltip(move |_, cx| cx.new(|_| PositionTip(t(key))).into())
                            .on_click(move |_, _, cx| save(cx, |s| s.notify_position = key.into())),
                    )
                } else {
                    cells.child(cell)
                };
            }
            grid = grid.child(cells);
        }
        let durations = [(2000, "nt_2s"), (3000, "nt_3s"), (5000, "nt_5s"), (0, "nt_until_close")];
        let (duration_ms, duration_key) = durations
            .into_iter()
            .find(|&(ms, _)| ms == s.notify_duration_ms)
            .unwrap_or((3000, "nt_3s"));
        let duration = if enabled {
            segmented(
                "notify-duration",
                durations.map(|(ms, key)| (ms, t(key).to_owned())),
                duration_ms,
                |ms, _, cx| save(cx, |s| s.notify_duration_ms = ms),
            )
            .into_any_element()
        } else {
            inactive(t(duration_key)).into_any_element()
        };
        let mut preferences = div()
            .opacity(if enabled { 1. } else { 0.45 })
            .child(heading("nt_preferences", lang))
            .child(row(t("nt_position"), grid))
            .child(row(t("nt_duration"), duration))
            .child(heading("nt_daily", lang));
        let flags: [(&str, bool, Flag); 5] = [
            ("nt_startup", s.notify_startup, |s| &mut s.notify_startup),
            ("nt_copy_preview", s.notify_copy_preview, |s| {
                &mut s.notify_copy_preview
            }),
            ("nt_status", s.notify_status, |s| &mut s.notify_status),
            ("nt_result", s.notify_result, |s| &mut s.notify_result),
            ("nt_error", s.notify_error, |s| &mut s.notify_error),
        ];
        for (i, (key, on, field)) in flags.into_iter().enumerate() {
            if i == 3 {
                preferences = preferences.child(heading("nt_feedback", lang));
            }
            preferences = if enabled {
                preferences.child(toggle(key, on, field, lang, p))
            } else {
                preferences.child(row(
                    t(key),
                    inactive(t(if on { "nt_on" } else { "nt_off" })),
                ))
            };
        }
        let mut sounds = div()
            .opacity(if enabled { 1. } else { 0.45 })
            .child(heading("nt_sound", lang));
        for (key, cue, flag, file) in [
            (
                "nt_sound_startup",
                Cue::Startup,
                (|s: &mut Settings| &mut s.sound_startup) as Flag,
                (|s: &mut Settings| &mut s.sound_startup_file) as FileField,
            ),
            (
                "nt_sound_copy",
                Cue::Copy,
                |s: &mut Settings| &mut s.sound_copy,
                |s: &mut Settings| &mut s.sound_copy_file,
            ),
            (
                "nt_sound_paste",
                Cue::Paste,
                |s: &mut Settings| &mut s.sound_paste,
                |s: &mut Settings| &mut s.sound_paste_file,
            ),
        ] {
            sounds = sounds.child(sound_row(
                key,
                cue,
                flag,
                file,
                s,
                &self.sound_files,
                lang,
                p,
                cx,
            ));
            let (volume_key, volume_field): (&str, fn(&mut Settings) -> &mut u8) = match cue {
                Cue::Startup => continue,
                Cue::Copy => ("nt_copy_volume", |s| &mut s.sound_copy_volume),
                Cue::Paste => ("nt_paste_volume", |s| &mut s.sound_paste_volume),
            };
            let volume = cue.prefs(s).2.min(100);
            let control = if enabled {
                rope_slider(
                    volume_key,
                    volume,
                    0,
                    100,
                    p,
                    Rc::new(move |value, _, cx| {
                        let stepped = ((value + 2) / 5 * 5).min(100);
                        if cue.prefs(&app_state::read(cx).settings).2 != stepped {
                            save(cx, |s| *volume_field(s) = stepped);
                        }
                    }),
                )
                .into_any_element()
            } else {
                inactive(format!("{volume}%")).into_any_element()
            };
            sounds = sounds.child(row(t(volume_key), control));
        }
        let mut files = div().opacity(if enabled { 1. } else { 0.45 });
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(heading("nt_external", lang));
        if enabled && !self.sound_files.scanning {
            header = header.child(button_ghost(
                "sound-rescan",
                t("nt_rescan"),
                p,
                cx.listener(|view, _, _, cx| view.scan_sounds(cx)),
            ));
        }
        let dir = clip_store::paths::data_dir().join("sound");
        files = files.child(header).child(row_desc(
            t("nt_folder"),
            dir.display().to_string(),
            if enabled {
                button_ghost(
                    "sound-folder",
                    t("nt_open_folder"),
                    p,
                    cx.listener(move |view, _, _, cx| {
                        view.sound_files.error = std::fs::create_dir_all(&dir)
                            .map_err(|err| err.to_string())
                            .and_then(|_| crate::platform::shell_open::open_path(&dir))
                            .err();
                        cx.notify();
                    }),
                )
                .into_any_element()
            } else {
                div().into_any_element()
            },
        ));
        let scan_state = if self.sound_files.scanning {
            t("nt_scanning").into()
        } else {
            t("nt_sound_count").replace("{n}", &self.sound_files.files.len().to_string())
        };
        let chips = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(self.sound_files.files.values().map(|path| {
                inactive(sound_name(path))
                    .px_2()
                    .py_1()
                    .rounded(rs(14.))
                    .bg(p.card)
            }));
        content
            .child(heading("nt_page", lang))
            .child(toggle(
                "nt_enabled",
                enabled,
                |s| &mut s.notify_enabled,
                lang,
                p,
            ))
            .child(preferences)
            .child(sounds)
            .child(
                files.child(inactive(scan_state)).child(chips).children(
                    self.sound_files
                        .error
                        .as_ref()
                        .map(|err| inactive(err.clone())),
                ),
            )
    }
}

struct PositionTip(&'static str);
impl Render for PositionTip {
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

type FileField = fn(&mut Settings) -> &mut String;

/// 外部音效名不显示扩展名；设置键仍保存原文件名以避免冲突。
fn sound_name(path: &std::path::Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// 音效的启用、下拉、试听相互独立；缺失文件回落为无。
fn sound_row(
    key: &'static str,
    cue: Cue,
    flag: Flag,
    file: FileField,
    s: &Settings,
    files: &SoundFiles,
    lang: Lang,
    p: Palette,
    cx: &App,
) -> impl IntoElement {
    let (on, value, _) = cue.prefs(s);
    let selected = cue.selection(value);
    let t = |key| i18n::t(lang, key);
    let mut options = vec![
        (sound::PEG.into(), t("nt_peg").into()),
        (sound::PAPER.into(), t("nt_paper").into()),
        (sound::SILENT.into(), t("nt_none").into()),
    ];
    options.extend(
        files
            .files
            .iter()
            .map(|(k, path)| (k.clone(), sound_name(path))),
    );
    let missing = files.ready
        && (!options.iter().any(|(k, _)| k == selected)
            || files.invalid.iter().any(|k| k == selected));
    let selected = if missing { sound::SILENT } else { selected }.to_owned();
    let label = options
        .iter()
        .find(|(k, _)| *k == selected)
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| t("nt_none").into());
    let control = if s.notify_enabled {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(switch(key, on, p, move |_, _, cx| {
                save(cx, |s| *flag(s) = !on)
            }))
            .child(
                // 保留菜单原有的键盘导航、焦点恢复和当前项勾选。
                Button::new(format!("{key}-file"))
                    .custom(ButtonCustomVariant::new(cx)
                        .color(p.rope.into()).foreground(p.ink.into())
                        .hover(theme::with_alpha(p.accent, 46).into())
                        .active(theme::with_alpha(p.accent, 72).into()))
                    .rounded(rs(4.))
                    .h(px(28.))
                    .outline()
                    .accessibility_label(label.clone())
                    .child(action_peg(p, false))
                    .child(div().min_w_0().truncate().child(label))
                    .dropdown_caret(true)
                    .max_w(px(180.))
                    .dropdown_menu(move |menu, _, _| {
                        options.iter().fold(
                            menu.scrollable(true).max_h(px(260.)).max_w(px(280.)),
                            |menu, (value, name)| {
                                let chosen = value.clone();
                                menu.item(
                                    PopupMenuItem::new(name.clone())
                                        .checked(*value == selected)
                                        .on_click(move |_, _, cx| {
                                            save(cx, |s| *file(s) = chosen.clone())
                                        }),
                                )
                            },
                        )
                    }),
            )
            .child(button_ghost(
                &format!("{key}-preview"),
                t("nt_preview"),
                p,
                move |_, _, cx| notify::play(cue, &app_state::read(cx).settings, true),
            ))
            .into_any_element()
    } else {
        inactive(format!(
            "{} · {label}",
            t(if on { "nt_on" } else { "nt_off" })
        ))
        .into_any_element()
    };
    div()
        .child(row(t(key), control))
        .children(missing.then(|| inactive(t("nt_missing")).text_color(p.ink_soft)))
}
