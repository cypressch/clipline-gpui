//! 设置窗由应用接入更新、通知和数据维护。

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use clip_store::settings::Settings;
use gpui_kit::{App, Context};
use ui_kit::notification_sound::Cue;

use crate::settings::SettingsView;

pub type InstallSettings = fn(&mut App, Settings);

pub struct Hooks {
    pub install_settings: InstallSettings,
    pub observe_updates: fn(&mut Context<SettingsView>),
    pub update: update::Hooks,
    pub notify: notify::Hooks,
    pub build_stamp: &'static str,
    pub open_migration: fn(&mut App, InstallSettings),
    pub open_conflicts: fn(&mut App),
    pub scan_file_cleanup: fn() -> Result<FileCleanup, FileCleanupError>,
    pub wipe_history: fn() -> Result<(usize, u64), String>,
    pub reset: fn() -> Result<(), String>,
    pub restart_app: fn() -> Result<(), String>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

pub fn register(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

pub(crate) fn get() -> &'static Hooks {
    HOOKS.get().expect("创建设置窗前应注册应用回调")
}

pub(crate) fn install_settings(cx: &mut App, settings: Settings) {
    (get().install_settings)(cx, settings);
}

pub enum FileCleanupError {
    Busy,
    Changed,
    Database,
}

type CleanupResult = Result<(usize, u64, bool), FileCleanupError>;

/// 保留同一次扫描的计划，二次确认后由应用执行。
pub struct FileCleanup {
    counts: (usize, usize, usize, u64),
    execute: Box<dyn FnOnce() -> CleanupResult + Send>,
}

impl FileCleanup {
    pub fn new(
        counts: (usize, usize, usize, u64),
        execute: impl FnOnce() -> CleanupResult + Send + 'static,
    ) -> Self {
        Self {
            counts,
            execute: Box::new(execute),
        }
    }

    pub(crate) fn counts(&self) -> (usize, usize, usize, u64) {
        self.counts
    }

    pub(crate) fn execute(self) -> CleanupResult {
        (self.execute)()
    }
}

pub mod update {
    use clip_store::settings::Frequency;
    use clip_win::update::Available;
    use gpui_kit::App;

    pub enum State<'a> {
        Idle,
        Checking,
        Latest,
        Available(&'a Available),
        Downloading(&'a Available, u64),
        Ready(&'a Available),
        Restarting,
        Error(Option<&'a Available>, &'a str),
    }

    pub struct Hooks {
        pub state: for<'a> fn(&'a App) -> State<'a>,
        pub badge: fn(&App) -> bool,
        pub viewing: fn(&mut App, bool),
        pub now: fn() -> u64,
        pub frequency: fn(&mut App, Frequency),
        pub check: fn(&mut App, bool),
        pub restart: fn(&mut App),
        pub download: fn(&mut App, Available),
        pub dismiss: fn(&mut App, Option<String>),
        pub cancel: fn(&mut App),
        pub clear_skip: fn(&mut App),
    }

    pub(crate) fn viewing(cx: &mut App, viewing: bool) {
        (super::get().update.viewing)(cx, viewing);
    }
}

pub mod notify {
    use super::{App, BTreeMap, Cue, Path, PathBuf, Settings};

    pub struct Hooks {
        pub set_enabled: fn(bool, &mut App),
        pub settings_error: fn(String),
        pub cleaned: fn(usize),
        pub scan_sounds: fn() -> BTreeMap<String, PathBuf>,
        pub sound_readable: fn(&Path) -> bool,
        pub preview_sound: fn(Cue, &Settings, bool),
    }

    pub(crate) fn set_enabled(enabled: bool, cx: &mut App) {
        (super::get().notify.set_enabled)(enabled, cx);
    }
}
