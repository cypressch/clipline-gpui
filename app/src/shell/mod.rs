//! 应用壳层：设置窗口与应用侧设置接线。
//!
//! 目录名用 `shell`（窗口壳）与顶层包目录 `app/` 区分开，避免 `app/src/app` 这种同名嵌套。
//! 设置窗本身在 `settings/` 下按「壳 / 页面 / 构件」拆文件。

pub mod settings;
pub mod update;

/// 安装跨窗设置，再同步晾衣绳的字体缩放。
pub(crate) fn install_settings(cx: &mut gpui_kit::App, settings: clip_store::settings::Settings) {
    let font_scale = settings.font_scale;
    ui_kit::app_state::install(cx, settings);
    crate::line::set_font_scale(font_scale);
}
