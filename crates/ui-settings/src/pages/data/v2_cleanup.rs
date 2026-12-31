use super::*;
use ::sync::sync_worker::{self, CleanupError, CleanupPlan, CleanupResult};
use gpui_kit::prelude::FluentBuilder;

#[derive(Default)]
pub(super) struct State {
    plan: Option<CleanupPlan>,
    busy: bool,
    note: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
enum Step {
    ArmFirst,
    ArmSecond,
    Delete,
}

fn next_step(preview: bool, first: bool, second: bool) -> Option<Step> {
    if !preview {
        return None;
    }
    Some(if second {
        Step::Delete
    } else if first {
        Step::ArmSecond
    } else {
        Step::ArmFirst
    })
}

fn report(
    lang: Lang,
    key: &'static str,
    (rows, conflicts, files, directories): (u64, u64, u64, u64),
) -> String {
    i18n::t(lang, key)
        .replace("{rows}", &rows.to_string())
        .replace("{conflicts}", &conflicts.to_string())
        .replace("{files}", &files.to_string())
        .replace("{dirs}", &directories.to_string())
}

fn error(lang: Lang, error: CleanupError) -> String {
    match error {
        CleanupError::WebDav(Some(status)) => format!(
            "{} (HTTP {status})",
            i18n::t(lang, "settings.data.v2_cleanup.cloud_error")
        ),
        other => i18n::t(
            lang,
            match other {
                CleanupError::Busy => "settings.data.operations.file_cleanup_busy_sync",
                CleanupError::Changed => "settings.data.v2_cleanup.changed",
                CleanupError::Database => "settings.data.operations.file_cleanup_db_error",
                CleanupError::WebDav(_) => "settings.data.v2_cleanup.cloud_error",
            },
        )
        .into(),
    }
}

impl SettingsView {
    pub(super) fn v2_cleanup_section(&self, lang: Lang, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = &self.data.v2_cleanup;
        let first = self.is_armed(Armed::V2CleanupFirst);
        let second = self.is_armed(Armed::V2CleanupSecond);
        let action = if second {
            "settings.data.v2_cleanup.confirm_final"
        } else if first {
            "settings.data.v2_cleanup.confirm"
        } else {
            "settings.data.v2_cleanup.title"
        };
        let leading = div()
            .flex()
            .flex_col()
            .gap_1()
            .py_2()
            .child(i18n::t(lang, "settings.data.v2_cleanup.title"))
            .child(desc_line(
                i18n::t(lang, "settings.data.v2_cleanup.warning"),
                p,
            ))
            .when_some(state.plan.as_ref(), |el, plan| {
                el.child(desc_line(
                    &report(lang, "settings.data.v2_cleanup.counts", plan.counts()),
                    p,
                ))
            })
            .when_some(state.note.clone(), |el, note| el.child(desc_line(&note, p)));
        use ui_kit::widgets::{ActionTone, paper_action};
        leading.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(
                    paper_action("scan-v2-cleanup", p, ActionTone::Paper, !state.busy)
                        .child(i18n::t(
                            lang,
                            if state.busy {
                                "settings.data.v2_cleanup.working"
                            } else {
                                "settings.data.v2_cleanup.scan"
                            },
                        ))
                        .on_click(
                            cx.listener(move |view, _, _, cx| view.run_v2_cleanup(false, lang, cx)),
                        ),
                )
                .when(!state.busy && state.plan.is_some(), |el| {
                    el.child(
                        paper_action("do-v2-cleanup", p, ActionTone::Warning, true)
                            .child(i18n::t(lang, action))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                match next_step(
                                    view.data.v2_cleanup.plan.is_some(),
                                    view.is_armed(Armed::V2CleanupFirst),
                                    view.is_armed(Armed::V2CleanupSecond),
                                ) {
                                    Some(Step::Delete) => view.run_v2_cleanup(true, lang, cx),
                                    Some(Step::ArmSecond) => view.arm(Armed::V2CleanupSecond, cx),
                                    Some(Step::ArmFirst) => view.arm(Armed::V2CleanupFirst, cx),
                                    None => {}
                                }
                            })),
                    )
                }),
        )
    }

    fn run_v2_cleanup(&mut self, execute: bool, lang: Lang, cx: &mut Context<Self>) {
        if self.data.v2_cleanup.busy || (execute && !self.is_armed(Armed::V2CleanupSecond)) {
            return;
        }
        let plan = self.data.v2_cleanup.plan.take();
        if execute && plan.is_none() {
            return;
        }
        self.data.armed = None;
        self.data.v2_cleanup.busy = true;
        self.data.v2_cleanup.note = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if execute {
                        Ok(Err(plan.ok_or(CleanupError::Changed)?.execute()))
                    } else {
                        sync_worker::scan_v2_cleanup().map(Ok)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let state = &mut view.data.v2_cleanup;
                state.busy = false;
                match result {
                    Ok(Ok(plan)) => state.plan = Some(plan),
                    Ok(Err(CleanupResult {
                        local_rows,
                        conflicts,
                        files,
                        directories,
                        error: failure,
                    })) => {
                        let mut summary = report(
                            lang,
                            "settings.data.v2_cleanup.deleted",
                            (local_rows, conflicts, files, directories),
                        );
                        if let Some(failure) = failure {
                            summary = format!("{summary} · {}", error(lang, failure));
                        }
                        state.note = Some(summary);
                    }
                    Err(failure) => state.note = Some(error(lang, failure)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Step, next_step};

    #[test]
    fn cleanup_needs_a_scan_and_both_confirmations() {
        assert_eq!(next_step(false, false, true), None);
        assert_eq!(next_step(true, false, false), Some(Step::ArmFirst));
        assert_eq!(next_step(true, true, false), Some(Step::ArmSecond));
        assert_eq!(next_step(true, false, true), Some(Step::Delete));
    }
}
