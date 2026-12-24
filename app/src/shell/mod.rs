//! 应用壳层：设置窗口与应用侧设置接线。
//!
//! 目录名用 `shell`（窗口壳）与顶层包目录 `app/` 区分开，避免 `app/src/app` 这种同名嵌套。
//! 设置窗由 `ui-settings` 提供。

pub(crate) mod settings_hooks;
pub mod update;

/// 安装跨窗设置，再同步晾衣绳的字体缩放。
pub(crate) fn install_settings(cx: &mut gpui_kit::App, settings: clip_store::settings::Settings) {
    if cx.has_global::<ui_kit::app_state::AppState>()
        && ui_kit::app_state::read(cx).settings.privacy != settings.privacy
    {
        ui_overlay::notify::close_tickets(cx);
    }
    clip_win::esc_hook::configure_shortcuts(&settings);
    clip_win::set_clipboard_listening(settings.clipboard_listening);
    let font_scale = settings.font_scale;
    ui_kit::app_state::install(cx, settings);
    ui_card::set_font_scale(font_scale);
}
