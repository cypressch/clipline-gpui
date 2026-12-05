//! 应用壳层：跨窗口状态、设置窗、主题、文案与开机自启动。
//!
//! 目录名用 `shell`（窗口壳）与顶层包目录 `app/` 区分开，避免 `app/src/app` 这种同名嵌套。
//! 设置窗本身在 `settings/` 下按「壳 / 页面 / 构件」拆文件。

pub mod app_state;
pub mod autostart;
pub mod i18n;
pub mod settings;
pub mod theme;
pub mod update;
