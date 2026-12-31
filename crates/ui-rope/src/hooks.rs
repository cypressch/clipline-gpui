//! 由应用接入设置窗口、图片预览、通知与屏幕刷新率。

use std::{sync::OnceLock, time::Duration};

use clip_core::model::ClipItem;
use gpui_kit::{App, Div, Global, Window};
use ui_kit::overlay::{NotifyClass, PreviewTarget};
use ui_kit::theme::Palette;

use ui_kit::overlay::SyncTab;

/// 晾衣绳观察的更新角标，由 app 更新。
pub struct UpdateBadge(pub bool);
impl Global for UpdateBadge {}

pub struct Hooks {
    pub open_settings: fn(&mut App),
    pub open_data: fn(&mut App),
    pub open_sync: fn(&mut App, SyncTab),
    pub open_sync_pairing: fn(&mut App),
    pub device_glyph: fn(&str) -> &'static str,
    pub device_icon: fn(Palette, &str, f32) -> Div,
    pub preview_is_open: fn() -> bool,
    pub preview_close: fn(),
    pub preview_open: fn(PreviewTarget, &mut App),
    pub notice: fn(NotifyClass, &'static str, String),
    pub count: fn(NotifyClass, &'static str, usize),
    pub copied: fn(&ClipItem, Option<(u32, u32)>),
    pub window_hz: fn(&Window) -> Option<u32>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// 在创建晾衣绳窗口前注册应用回调。
pub fn register_hooks(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

fn hooks() -> &'static Hooks {
    HOOKS.get().expect("创建晾衣绳前应注册应用回调")
}

pub(super) mod settings {
    use super::{App, Div, Palette, hooks};
    pub(crate) use ui_kit::overlay::SyncTab;

    pub(crate) fn open(cx: &mut App) {
        (hooks().open_settings)(cx);
    }
    pub(crate) fn open_data(cx: &mut App) {
        (hooks().open_data)(cx);
    }

    pub(crate) fn open_sync(cx: &mut App, tab: SyncTab) {
        (hooks().open_sync)(cx, tab);
    }

    pub(crate) fn open_sync_pairing(cx: &mut App) {
        (hooks().open_sync_pairing)(cx);
    }

    pub(crate) fn device_glyph(name: &str) -> &'static str {
        (hooks().device_glyph)(name)
    }

    pub(crate) fn device_icon(palette: Palette, name: &str, side: f32) -> Div {
        (hooks().device_icon)(palette, name, side)
    }
}

pub(super) mod preview {
    use super::{App, hooks};
    pub(crate) use ui_kit::overlay::PreviewTarget as Target;

    pub(crate) fn is_open() -> bool {
        (hooks().preview_is_open)()
    }

    pub(crate) fn close() {
        (hooks().preview_close)();
    }

    pub(crate) fn open(target: Target, cx: &mut App) {
        (hooks().preview_open)(target, cx);
    }
}

pub(super) mod notify {
    use super::{ClipItem, hooks};
    pub(crate) use ui_kit::overlay::NotifyClass as Class;

    pub(crate) fn notice(class: Class, label: &'static str, detail: impl Into<String>) {
        (hooks().notice)(class, label, detail.into());
    }

    pub(crate) fn count(class: Class, label: &'static str, count: usize) {
        (hooks().count)(class, label, count);
    }

    pub(crate) fn copied(item: &ClipItem, size: Option<(u32, u32)>) {
        (hooks().copied)(item, size);
    }
}

pub(super) fn window_hz(window: &Window) -> Option<u32> {
    (hooks().window_hz)(window)
}

pub(super) fn window_interval(window: &Window) -> Duration {
    ui_kit::motion::frame_interval(window_hz(window))
}
