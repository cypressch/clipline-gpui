//! 设置窗口的应用侧回调。

use gpui_kit::App;
use ui_overlay::{migrate_view, notify};
use ui_settings::hooks::{self, FileCleanup, FileCleanupError};

use super::{install_settings, update};
use crate::storage::sync_maintenance;

pub(crate) fn register() {
    hooks::register(hooks::Hooks {
        install_settings,
        observe_updates: ui_settings::observe_updates::<update::Updates, update::Badge>,
        update: hooks::update::Hooks {
            state: update_state,
            badge: |cx| cx.global::<update::Badge>().0,
            viewing: update::viewing,
            now: update::now,
            frequency: update::frequency,
            check: update::check,
            restart: update::restart,
            download: update::download,
            dismiss: update::dismiss,
            cancel: update::cancel,
            clear_skip: update::clear_skip,
        },
        notify: hooks::notify::Hooks {
            set_enabled: notify::set_enabled,
            settings_error: |err| notify::notice(notify::Class::Error, "app.notify.settings_error", err),
            cleaned: |cards| notify::count(notify::Class::Status, "app.notify.cleaned", cards),
            scan_sounds: notify::sound::scan,
            sound_readable: notify::sound::readable,
            preview_sound: notify::play,
        },
        build_stamp: option_env!("CLIPLINE_BUILD_STAMP").unwrap_or("dev"),
        open_migration: migrate_view::open,
        open_conflicts: |cx| ui_overlay::conflict::open(None, cx),
        scan_file_cleanup,
        wipe_history: sync_maintenance::wipe_history,
        reset: sync_maintenance::reset,
        restart_app: sync_maintenance::restart_app,
    });
}

fn update_state(cx: &App) -> hooks::update::State<'_> {
    use hooks::update::State;

    match &update::read(cx).state {
        update::State::Idle => State::Idle,
        update::State::Checking => State::Checking,
        update::State::Latest => State::Latest,
        update::State::Available(release) => State::Available(release),
        update::State::Downloading(release, done) => State::Downloading(release, *done),
        update::State::Ready(release, _) => State::Ready(release),
        update::State::Restarting => State::Restarting,
        update::State::Error(release, detail) => State::Error(release.as_ref(), detail),
    }
}

fn scan_file_cleanup() -> Result<FileCleanup, FileCleanupError> {
    let plan = sync_maintenance::scan_file_cleanup().map_err(cleanup_error)?;
    Ok(FileCleanup::new(plan.counts(), move || {
        sync_maintenance::clean_file_cards(plan).map_err(cleanup_error)
    }))
}

fn cleanup_error(err: sync_maintenance::FileCleanupError) -> FileCleanupError {
    match err {
        sync_maintenance::FileCleanupError::Busy => FileCleanupError::Busy,
        sync_maintenance::FileCleanupError::Changed => FileCleanupError::Changed,
        sync_maintenance::FileCleanupError::Database => FileCleanupError::Database,
    }
}
