//! 云同步升级进度和继续操作。
use ::sync::{
    sync_activity::{self, Phase, Transport},
    sync_dav::{FieldFault, FieldOutcome},
    sync_worker,
};
use gpui_kit::{prelude::FluentBuilder, *};
use ui_kit::{
    i18n::{Lang, t},
    theme::Palette,
    widgets::{ActionTone, paper_action},
};

use super::view::{controls, note, section};
use crate::settings::SettingsView;

#[derive(Default)]
pub(super) struct Panel {
    pub(super) running: bool,
    archive_failed: bool,
    status: Option<Result<FieldOutcome, FieldFault>>,
}

impl Panel {
    pub(super) fn waiting(&self) -> bool {
        self.status == Some(Ok(FieldOutcome::Waiting))
    }
}

impl SettingsView {
    pub(super) fn field_level_panel(&self, p: Palette, lang: Lang, cx: &mut Context<Self>) -> Div {
        let state = &self.sync.field_level;
        let active = self.sync.field_level_active;
        let detached = self.sync.field_level_detached;
        let snapshot = self.sync.activity.as_ref();
        let publishing = snapshot
            .and_then(|activity| activity.active_for(Transport::Dav))
            .filter(|progress| !active && progress.phase == Phase::Push);
        let paused = snapshot.is_some_and(|activity| activity.is_paused(Transport::Dav));
        let enabled = !state.running && !self.sync.busy;
        section(p, t(lang, "settings.sync.field_level.title"), None)
        .when_some(clip_store::db::with(|db| clip_store::db::sync_records::pending_archive(db.connection())).and_then(Result::ok).flatten(),
            |el,(key,entity,op,uid)| {
                let (why,action)=match lang {
                    Lang::Zh=>("旧记录无法核对版本或附件","保留本机并归档此条"),
                    _=>("Legacy version or attachment cannot be verified","Keep local and archive this event"),
                };
                let id=key.trim_start_matches("sync_v2_review_pending:");
                let adopt_key=key.clone();
                let label=match (lang,entity.as_str()){
                    (Lang::Zh,"asset")=>"采纳并排队补取",
                    (Lang::Zh,_)=>"采纳旧版",
                    (_,"asset")=>"Adopt and queue download",
                    _=>"Adopt older version",
                };
                el.when(state.archive_failed,|el|el.child(note(p,match lang{
                    Lang::Zh=>"请检查来源目录和接收范围，先处理依赖的卡片和附件。删除及不支持的记录仅可归档",
                    _=>"Check folder and receive scope. Resolve card and asset dependencies first. Deletes and unsupported events can only be archived.",
                }))).child(note(p,format!("{why} · {entity} {op} · {uid} · {id}")))
                    .when(op=="put" && matches!(entity.as_str(),"asset"|"image"|"item"|"note"|"category"),|el|el.child(
                        paper_action("adopt-legacy-event",p,ActionTone::Paper,enabled && active && !paused)
                        .child(label).on_click(cx.listener(move |view,_,_,cx|{
                            view.sync.field_level.archive_failed=!::sync::db::sync::incoming::adopt_archive(&adopt_key);
                            cx.notify();
                        }))))
                    .child(paper_action("archive-legacy-event",p,ActionTone::Paper,enabled)
                    .child(action).on_click(cx.listener(move |view,_,_,cx|{
                        view.sync.field_level.archive_failed=false;
                        if matches!(clip_store::db::with(|db|clip_store::db::sync_records::preserve_archive(db.connection(),&key)),Some(Ok(true))) {
                            cx.notify();
                        }
                    })))
            })
        .when(!active && !detached && !paused && publishing.is_none(), |el| {
            el.child(controls()
                .child(note(p, t(lang, "settings.sync.field_level.desc")))
                .child(paper_action("dav-upgrade", p, ActionTone::Paper, enabled)
                    .child(t(lang, "settings.sync.field_level.resume"))
                    .on_click(cx.listener(|view, _, _, cx| view.run_field_level(cx)))))
        })
        .when(detached, |el| {
            el.child(note(p, t(lang, "settings.sync.field_level.detached")))
        })
        .when_some(publishing, |el, progress| {
            let label = t(lang, "settings.sync.field_level.publishing");
            let status = progress.chunks.map_or_else(
                || label.to_owned(),
                |(done, total)| format!("{label} {done}/{total}"),
            );
            el.child(
                controls().child(note(p, status)).child(
                    paper_action("dav-field-level-pause", p, ActionTone::Paper, true)
                        .child(t(lang, "settings.sync.field_level.pause"))
                        .on_click(cx.listener(|_, _, _, _| {
                            sync_activity::set_paused(Transport::Dav, true)
                        })),
                ),
            )
        })
        .when(paused && !active && !detached, |el| {
            el.child(
                controls().child(
                    paper_action("dav-field-level-resume", p, ActionTone::Paper, true)
                        .child(t(lang, "settings.sync.field_level.resume"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            sync_activity::set_paused(Transport::Dav, false);
                            view.run_field_level(cx);
                        })),
                ),
            )
        })
        .when(state.running, |el| {
            el.child(note(p, t(lang, "settings.sync.field_level.working")))
        })
        .when_some(
            state
                .status
                .filter(|result| !active || *result != Ok(FieldOutcome::Waiting)),
            |el, result| {
                let key = status_key(result);
                let message = match result {
                    Err(FieldFault::UnresolvedConflict(count)) => {
                        t(lang, key).replace("{count}", &count.to_string())
                    }
                    _ => t(lang, key).into(),
                };
                el.child(note(p, message))
            },
        )
    }

    fn run_field_level(&mut self, cx: &mut Context<Self>) {
        if self.sync.field_level.running || self.sync.busy {
            return;
        }

        self.sync.field_level.running = true;
        self.sync.field_level.status = None;
        let visit = self.sync.visit;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, active, detached) = cx
                .background_executor()
                .spawn(async move {
                    let result = sync_worker::continue_upgrade();
                    (
                        result,
                        sync_worker::webdav_field_level(),
                        sync_worker::webdav_field_detached(),
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.sync.visit == visit {
                    view.sync.field_level.running = false;
                    view.sync.field_level.status = Some(result);

                    view.sync.field_level_active = active;
                    view.sync.field_level_detached = detached;
                    if !active {
                        view.sync.scope_focus = None;
                        view.sync.device_scope = None;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn status_key(result: Result<FieldOutcome, FieldFault>) -> &'static str {
    match result {
        Ok(FieldOutcome::Active) => "settings.sync.field_level.active",
        Ok(FieldOutcome::Waiting) => "settings.sync.field_level.waiting",
        Ok(FieldOutcome::Aborted) => "settings.sync.field_level.pending",
        Ok(FieldOutcome::Detached) => "settings.sync.field_level.detached",
        Err(FieldFault::Busy) => "settings.sync.field_level.busy",
        Err(FieldFault::Connection) => "settings.sync.field_level.connection",
        Err(FieldFault::Pending) => "settings.sync.field_level.pending",
        Err(FieldFault::Authority) => "settings.sync.field_level.authority",
        Err(FieldFault::UnresolvedConflict(_)) => "settings.sync.field_level.unresolved_conflict",
        Err(FieldFault::LocalBlocked) => "settings.sync.field_level.local_blocked",
        Err(FieldFault::CleanupRequired) => "settings.sync.field_level.cleanup_required",
        Err(FieldFault::LocalState) => "settings.sync.field_level.local",
    }
}
