//! 跨窗口共享的应用状态：设置 + 当前主题。
//!
//! 设置窗口修改后通过 `cx.set_global` 广播，绳子窗口用 `observe_global` 接收并重绘。

use gpui_kit::{App, Global};

use clip_store::settings::Settings;
use crate::theme::ThemeId;

/// 全局状态：设置窗口写，绳子窗口读。
pub struct AppState {
    /// 当前设置（与 settings.json 保持一致）。
    pub settings: Settings,
    /// 当前主题（由 settings.theme 解析而来）。
    pub theme: ThemeId,
}

impl Global for AppState {}

/// 用启动时读到的设置安装全局状态。
pub fn install(cx: &mut App, mut settings: Settings) {
    settings.animation_fps = crate::motion::normalize(settings.animation_fps);
    crate::motion::configure(settings.animation_fps);
    settings.radius_scale = settings.radius_scale.clamp(50, 200);
    super::theme::set_radius_scale(cx, settings.radius_scale);
    clip_core::scale::set(settings.card_scale);
    settings.card_scale = clip_core::scale::percent();
    let theme = ThemeId::from_key(&settings.theme);
    set_selection_color(cx, theme, &settings.accent);
    cx.set_global(AppState { settings, theme });
}

fn set_selection_color(cx: &mut App, theme: ThemeId, accent: &str) {
    use gpui_kit::component::Theme;
    let color = crate::theme::palette_with_accent(theme, accent).accent;
    let selection = crate::theme::with_alpha(color, 88).into();
    if Theme::global(cx).selection != selection {
        Theme::update(cx, |theme| theme.selection = selection);
    }
}

/// 读取当前全局状态。
pub fn read(cx: &App) -> &AppState {
    cx.global::<AppState>()
}

/// 切换主题：更新全局状态并广播，返回需要持久化的设置副本。
pub fn set_theme(cx: &mut App, theme: ThemeId) -> Settings {
    let mut settings = cx.global::<AppState>().settings.clone();
    settings.theme = theme.key().to_string();
    set_selection_color(cx, theme, &settings.accent);
    // 用 set_global 替换而不是 global_mut，才能触发 observe_global。
    cx.set_global(AppState {
        settings: settings.clone(),
        theme,
    });
    settings
}

/// 通用设置修改：改完立刻广播，返回需要持久化的副本。
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = cx.global::<AppState>().settings.clone();
    change(&mut settings);
    install(cx, settings.clone());
    settings
}

/// 修改剪贴板相关设置（保留天数 / 滚动方式），返回需要持久化的副本。
pub fn set_clip_prefs(
    cx: &mut App,
    retention_days: Option<u32>,
    scroll_mode: Option<String>,
) -> Settings {
    let mut settings = cx.global::<AppState>().settings.clone();
    if let Some(days) = retention_days {
        settings.retention_days = days;
    }
    if let Some(mode) = scroll_mode {
        settings.scroll_mode = mode;
    }
    let theme = cx.global::<AppState>().theme;
    cx.set_global(AppState {
        settings: settings.clone(),
        theme,
    });
    settings
}
