//! 隐私设置的纸签、应用双栏与正则规则。
use super::sync::paper_input;
use crate::settings::SettingsView;
use clip_store::{
    privacy::{self, AppRule, Mode, Preferences},
    settings::Settings,
};
use clip_win::open_apps::App as OpenApp;
use gpui_kit::{
    base::{Scrollbar, ScrollbarMode},
    component::input::{InputEvent, InputState},
    prelude::FluentBuilder,
    *,
};
use ui_kit::{
    app_state,
    i18n::{self, Lang},
    theme::{Palette, rs, with_alpha},
    widgets::{ActionTone, paper_action, segmented, switch_track},
};

pub(crate) struct PrivacyPage {
    app: Entity<InputState>,
    pattern: Entity<InputState>,
    available: Vec<OpenApp>,
    loading: bool,
    left_scroll: ScrollHandle,
    right_scroll: ScrollHandle,
    verified_pattern: Option<String>,
    pattern_notice: Option<(bool, &'static str)>,
    app_error: bool,
    save_error: bool,
    _subscriptions: [Subscription; 2],
}

impl PrivacyPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let lang = i18n::resolve(&app_state::read(cx).settings.lang);
        let app = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t(lang, "settings.privacy.app_input"))
        });
        let pattern = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t(lang, "settings.privacy.pattern_input"))
        });
        let app_sub = cx.subscribe_in(&app, window, |view, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.privacy.left_scroll.set_offset(point(px(0.), px(0.)));
                view.privacy.app_error = false;
                cx.notify();
            }
        });
        let pattern_sub = cx.subscribe_in(&pattern, window, |view, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.privacy.pattern_notice = None;
                view.privacy.verified_pattern = None;
                cx.notify();
            }
        });
        Self {
            app,
            pattern,
            available: Vec::new(),
            loading: false,
            left_scroll: ScrollHandle::new(),
            right_scroll: ScrollHandle::new(),
            verified_pattern: None,
            pattern_notice: None,
            app_error: false,
            save_error: false,
            _subscriptions: [app_sub, pattern_sub],
        }
    }
}

fn heading(label: &'static str) -> Div {
    div()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn hint(label: &'static str, color: Rgba) -> Div {
    div().text_size(px(12.)).text_color(color).child(label)
}

fn row() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
}

fn section(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py_2()
        .border_t_1()
        .border_color(with_alpha(p.ink_soft, 42))
}

fn app_tray(
    title: &'static str,
    action: Option<AnyElement>,
    left: bool,
    handle: &ScrollHandle,
    rows: Div,
    p: Palette,
) -> Div {
    let id = if left {
        "privacy-apps-left"
    } else {
        "privacy-apps-right"
    };
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(p.card)
        .rounded(rs(9.))
        .border_1()
        .border_color(with_alpha(p.ink_soft, 48))
        // 先让内层列表处理滚轮，到边界时也不把事件传到整页。
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(36.))
                .px_2()
                .flex()
                .items_center()
                .justify_between()
                .bg(with_alpha(p.rope, 28))
                .rounded_t(rs(8.))
                .child(heading(title))
                .children(action),
        )
        .child(
            div()
                .relative()
                .h(px(152.))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .id(id)
                        .track_scroll(handle)
                        .overflow_y_scroll()
                        .px_1()
                        .pr(px(9.))
                        .py_1()
                        .child(rows),
                )
                .child(
                    Scrollbar::new(handle)
                        .mode(ScrollbarMode::Always)
                        .styles(|styles| styles.thumb(|thumb| thumb.width(px(5.)).bg(p.rope))),
                ),
        )
}

fn app_row(name: &str, app: Option<&OpenApp>, left: bool, p: Palette) -> Stateful<Div> {
    let column = if left { "open" } else { "filtered" };
    let icon = app
        .and_then(|app| app.icon.clone())
        .map(|icon| img(icon).size(px(18.)).into_any_element())
        .unwrap_or_else(|| {
            div()
                .size(px(18.))
                .rounded(rs(4.))
                .bg(with_alpha(p.rope, 48))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .child(name.chars().next().unwrap_or('·').to_string())
                .into_any_element()
        });
    let label = app.map_or(name, |app| &app.name);
    let arrow = div()
        .flex_shrink_0()
        .text_color(p.accent)
        .child(if left { "→" } else { "←" });
    let app = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .when(!left, |d| d.justify_end())
        .child(div().size(px(18.)).flex_shrink_0().child(icon))
        .child(div().min_w_0().truncate().child(label.to_owned()));
    div()
        .id(SharedString::from(format!("privacy-{column}-{name}")))
        .h(px(29.))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(rs(5.))
        .text_size(px(12.5))
        .cursor_pointer()
        .hover(move |style| style.bg(with_alpha(p.accent, 23)))
        .active(move |style| style.bg(with_alpha(p.accent, 48)))
        .children(if left { [app, arrow] } else { [arrow, app] })
}

fn matching_apps<'a>(apps: &'a [OpenApp], prefs: &Preferences, search: &str) -> Vec<&'a OpenApp> {
    let query = privacy::executable_key(search)
        .unwrap_or(search)
        .to_lowercase();
    apps.iter()
        .filter(|app| {
            app.open
                && !prefs.app_filtered(&app.executable)
                && (app.executable.to_lowercase().contains(&query)
                    || app.name.to_lowercase().contains(&query))
        })
        .collect()
}

impl SettingsView {
    pub(in crate::settings) fn refresh_privacy_apps(&mut self, cx: &mut Context<Self>) {
        if self.privacy.loading {
            return;
        }
        self.privacy.loading = true;
        let saved = app_state::read(cx)
            .settings
            .privacy
            .apps
            .iter()
            .filter_map(|rule| rule.path.clone())
            .collect();
        let previous = self.privacy.available.clone();
        cx.spawn(async move |this, cx| {
            let apps = cx
                .background_executor()
                .spawn(async move { clip_win::open_apps::list(saved, previous) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.privacy.available = apps;
                view.privacy.loading = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_privacy(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Preferences),
    ) -> bool {
        let mut settings = app_state::read(cx).settings.clone();
        edit(&mut settings.privacy);
        match clip_store::settings::save_settings(&settings) {
            Ok(()) => {
                self.privacy.save_error = false;
                crate::hooks::install_settings(cx, settings);
                clip_win::input_wake::post(clip_win::hotkey::line_hwnd());
                cx.notify();
                true
            }
            Err(_) => {
                self.privacy.save_error = true;
                cx.notify();
                false
            }
        }
    }

    fn add_app(&mut self, app: &OpenApp, cx: &mut Context<Self>) -> bool {
        let prefs = &app_state::read(cx).settings.privacy;
        if prefs.app_filtered(&app.executable) {
            return false;
        }
        if prefs.apps.iter().filter(|rule| rule.skip).count() >= privacy::MAX_APPS {
            self.privacy.app_error = true;
            cx.notify();
            return false;
        }
        let added = self.update_privacy(cx, |prefs| {
            prefs.apps.retain(|entry| {
                !privacy::executable_key(&entry.executable)
                    .is_some_and(|key| key.eq_ignore_ascii_case(&app.executable))
            });
            prefs.apps.insert(
                0,
                AppRule {
                    executable: app.executable.clone(),
                    skip: true,
                    path: Some(app.path.clone()),
                },
            );
        });
        if added {
            self.privacy.right_scroll.set_offset(point(px(0.), px(0.)));
        }
        added
    }

    fn render_privacy_apps(
        &mut self,
        prefs: &Preferences,
        lang: Lang,
        p: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |key| i18n::t(lang, key);
        let search = self.privacy.app.read(cx).value().trim().to_owned();
        let open = matching_apps(&self.privacy.available, prefs, &search);
        let selected = (!search.is_empty())
            .then(|| {
                let exact = privacy::executable_key(&search).unwrap_or(&search);
                open.iter()
                    .copied()
                    .find(|app| {
                        app.executable.eq_ignore_ascii_case(exact)
                            || app.name.eq_ignore_ascii_case(exact)
                    })
                    .or_else(|| (open.len() == 1).then(|| open[0]))
            })
            .flatten()
            .cloned();

        let left = div()
            .children(open.iter().map(|app| {
                let (app, name) = ((*app).clone(), app.executable.clone());
                app_row(&name, Some(&app), true, p).on_click(cx.listener(move |view, _, _, cx| {
                    view.add_app(&app, cx);
                }))
            }))
            .children(open.is_empty().then(|| {
                hint(
                    t(if self.privacy.loading {
                        "settings.privacy.apps_loading"
                    } else {
                        "settings.privacy.apps_empty"
                    }),
                    p.ink_soft,
                )
                .p_2()
            }));
        let right = div()
            .children(prefs.apps.iter().filter(|rule| rule.skip).map(|rule| {
                let key = privacy::executable_key(&rule.executable).unwrap_or(&rule.executable);
                let info = self
                    .privacy
                    .available
                    .iter()
                    .find(|app| app.executable.eq_ignore_ascii_case(key));
                let name = rule.executable.clone();
                app_row(key, info, false, p).on_click(cx.listener(move |view, _, window, cx| {
                    if view.update_privacy(cx, |prefs| {
                        prefs.apps.retain(|entry| entry.executable != name)
                    }) {
                        view.privacy
                            .app
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                }))
            }))
            .children(
                (!prefs.apps.iter().any(|rule| rule.skip))
                    .then(|| hint(t("settings.privacy.filtered_empty"), p.ink_soft).p_2()),
            );
        let refresh_text = t("settings.privacy.refresh");
        let refresh = div()
            .id("privacy-app-refresh")
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(p.rope)
            .text_size(px(15.))
            .line_height(px(16.))
            .text_color(p.ink)
            .child("↻")
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(refresh_text).build(window, cx)
            })
            .when(self.privacy.loading, |d| d.opacity(0.5))
            .when(!self.privacy.loading, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.border_color(p.accent).bg(with_alpha(p.accent, 23)))
                    .active(move |s| s.bg(with_alpha(p.accent, 48)))
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_privacy_apps(cx)))
            })
            .into_any_element();
        section(p)
            .child(row().child(heading(t("settings.privacy.apps"))).child(
                switch_track("privacy-apps-enabled", prefs.apps_enabled, p, true).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.update_privacy(cx, |prefs| prefs.apps_enabled = !prefs.apps_enabled);
                    }),
                ),
            ))
            .child(hint(t("settings.privacy.app_hint"), p.ink_soft))
            .child(
                row()
                    .child(
                        div().flex_1().min_w(px(125.)).child(
                            paper_input(&self.privacy.app, p, false, window, cx)
                                .prefix(div().text_color(p.ink_soft).child("⌕")),
                        ),
                    )
                    .child(
                        paper_action("privacy-add-app", p, ActionTone::Paper, selected.is_some())
                            .child(t("settings.privacy.add"))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(app) = &selected
                                    && view.add_app(app, cx)
                                {
                                    view.privacy
                                        .app
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(app_tray(
                        t("settings.privacy.unfiltered"),
                        Some(refresh),
                        true,
                        &self.privacy.left_scroll,
                        left,
                        p,
                    ))
                    .child(app_tray(
                        t("settings.privacy.filtered"),
                        None,
                        false,
                        &self.privacy.right_scroll,
                        right,
                        p,
                    )),
            )
            .children(
                self.privacy
                    .app_error
                    .then(|| hint(t("settings.privacy.invalid_app"), p.accent)),
            )
    }

    fn render_privacy_patterns(
        &mut self,
        prefs: &Preferences,
        lang: Lang,
        p: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = |key| i18n::t(lang, key);
        let draft = self.privacy.pattern.read(cx).value().trim().to_owned();
        let can_add = self.privacy.verified_pattern.as_deref() == Some(draft.as_str());
        let builtins = [
            (
                "settings.privacy.phone",
                privacy::PHONE_PATTERN,
                prefs.phone_enabled,
            ),
            (
                "settings.privacy.identity",
                privacy::IDENTITY_PATTERN,
                prefs.identity_enabled,
            ),
        ];
        section(p)
            .child(heading(t("settings.privacy.patterns")))
            .child(hint(t("settings.privacy.pattern_hint"), p.ink_soft))
            .child(
                row()
                    .child(div().flex_1().min_w(px(125.)).child(paper_input(
                        &self.privacy.pattern,
                        p,
                        false,
                        window,
                        cx,
                    )))
                    .child(
                        paper_action(
                            "privacy-check-pattern",
                            p,
                            ActionTone::Paper,
                            !draft.is_empty(),
                        )
                        .child(t("settings.privacy.validate"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            let raw = view.privacy.pattern.read(cx).value().trim().to_owned();
                            let prefs = &app_state::read(cx).settings.privacy;
                            let valid = privacy::valid_pattern(&raw)
                                && prefs.patterns.len() < privacy::MAX_PATTERNS
                                && !prefs.patterns.contains(&raw)
                                && ![privacy::PHONE_PATTERN, privacy::IDENTITY_PATTERN]
                                    .contains(&raw.as_str());
                            view.privacy.verified_pattern = valid.then_some(raw);
                            view.privacy.pattern_notice = Some((
                                valid,
                                if valid {
                                    "settings.privacy.valid_pattern"
                                } else {
                                    "settings.privacy.invalid_pattern"
                                },
                            ));
                            cx.notify();
                        })),
                    )
                    .child(
                        paper_action("privacy-add-pattern", p, ActionTone::Paper, can_add)
                            .child(t("settings.privacy.add"))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if view.privacy.verified_pattern.as_deref() != Some(draft.as_str())
                                    || view.privacy.pattern.read(cx).value().trim() != draft
                                {
                                    return;
                                }
                                if view
                                    .update_privacy(cx, |prefs| prefs.patterns.push(draft.clone()))
                                {
                                    view.privacy
                                        .pattern
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                            })),
                    ),
            )
            .children(
                self.privacy
                    .pattern_notice
                    .map(|(ok, key)| hint(t(key), if ok { p.ink } else { p.accent })),
            )
            .child(hint(t("settings.privacy.presets"), p.ink_soft))
            .children(builtins.into_iter().enumerate().map(
                |(index, (name, expression, enabled))| {
                    pattern_row(index, Some(t(name)), expression, p).child(
                        switch_track(&format!("privacy-preset-{index}"), enabled, p, true)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.update_privacy(cx, |prefs| {
                                    let flag = if index == 0 {
                                        &mut prefs.phone_enabled
                                    } else {
                                        &mut prefs.identity_enabled
                                    };
                                    *flag = !*flag;
                                });
                            })),
                    )
                },
            ))
            .children(prefs.patterns.iter().enumerate().map(|(index, pattern)| {
                let (toggle, remove) = (pattern.clone(), pattern.clone());
                pattern_row(index + builtins.len(), None, pattern, p)
                    .child(
                        switch_track(
                            &format!("privacy-pattern-toggle-{index}"),
                            prefs.pattern_enabled(pattern),
                            p,
                            true,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.update_privacy(cx, |prefs| {
                                if prefs.pattern_enabled(&toggle) {
                                    prefs.disabled_patterns.push(toggle.clone());
                                } else {
                                    prefs.disabled_patterns.retain(|value| value != &toggle);
                                }
                            });
                        })),
                    )
                    .child(
                        paper_action(
                            ("privacy-pattern-remove", index),
                            p,
                            ActionTone::Paper,
                            true,
                        )
                        .child(t("settings.privacy.remove"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.update_privacy(cx, |prefs| {
                                prefs.patterns.retain(|value| value != &remove);
                                prefs.disabled_patterns.retain(|value| value != &remove);
                            });
                        })),
                    )
            }))
    }

    pub(crate) fn page_privacy(
        &mut self,
        content: Div,
        settings: &Settings,
        lang: Lang,
        p: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let prefs = &settings.privacy;
        let t = |key| i18n::t(lang, key);
        let weak = cx.entity().downgrade();
        let modes = segmented(
            "privacy-mode",
            [
                (Mode::Skip, t("settings.privacy.skip").to_owned()),
                (Mode::Mask, t("settings.privacy.mask").to_owned()),
                (Mode::Show, t("settings.privacy.show").to_owned()),
            ],
            prefs.mode,
            move |mode, _, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.update_privacy(cx, |prefs| prefs.mode = mode)
                });
            },
        );
        content
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .py_2()
                    .child(row().child(heading(t("settings.privacy.enabled"))).child(
                        switch_track("privacy-enabled", prefs.enabled, p, true).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.update_privacy(cx, |prefs| prefs.enabled = !prefs.enabled);
                            }),
                        ),
                    ))
                    .child(
                        row()
                            .child(heading(t("settings.privacy.mode")))
                            .child(modes),
                    )
                    .child(hint(t("settings.privacy.help"), p.ink_soft)),
            )
            .child(self.render_privacy_apps(prefs, lang, p, window, cx))
            .child(self.render_privacy_patterns(prefs, lang, p, window, cx))
            .children(
                self.privacy
                    .save_error
                    .then(|| hint(t("app.save_failed"), p.accent)),
            )
    }
}

fn pattern_row(index: usize, name: Option<&'static str>, pattern: &str, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .p_1()
        .px_2()
        .bg(p.card)
        .rounded(rs(6.))
        .border_1()
        .border_color(with_alpha(p.ink_soft, 45))
        .child(
            div()
                .w(px(24.))
                .flex_shrink_0()
                .font_family("Consolas")
                .text_size(px(11.))
                .text_color(p.ink_soft)
                .child(format!("{:02}", index + 1)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .children(name.map(heading))
                .child(
                    div()
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(11.5))
                        .child(pattern.to_owned()),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn searches_only_open_unfiltered_apps() {
        let app = |name: &str, open| OpenApp {
            executable: name.into(),
            name: name.into(),
            path: format!("C:/{name}.exe").into(),
            open,
            icon: None,
        };
        let mut apps = [app("Code", true), app("Codium", true), app("old", false)];
        apps[0].name = "Visual Studio Code".into();
        let mut prefs = Preferences::default();
        assert_eq!(matching_apps(&apps, &prefs, "").len(), 2);
        assert_eq!(
            matching_apps(&apps, &prefs, "CODE.exe")[0].executable,
            "Code"
        );
        assert_eq!(
            matching_apps(&apps, &prefs, "visual studio")[0].executable,
            "Code"
        );
        prefs.apps.push(AppRule {
            executable: "Code.exe".into(),
            skip: true,
            path: None,
        });
        prefs.apps_enabled = false;
        assert_eq!(matching_apps(&apps, &prefs, "cod")[0].executable, "Codium");
        assert!(matching_apps(&apps, &prefs, "old").is_empty());
    }
}
