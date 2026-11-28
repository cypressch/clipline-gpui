use gpui_kit::*;

use crate::shell::app_state;
use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::{row, row_desc, segmented, switch};
use crate::storage;
use crate::storage::Settings;

impl SettingsView {
    /// 剪贴板页：保留天数与滚动方式。
    pub(crate) fn page_clipboard(&mut self, content: Div, settings: &Settings, lang: Lang) -> Div {
        let retention = segmented(
            vec![
                ("7".into(), self.retention_label(7, lang)),
                ("14".into(), self.retention_label(14, lang)),
                ("30".into(), self.retention_label(30, lang)),
                ("90".into(), self.retention_label(90, lang)),
            ],
            settings.retention_days.to_string(),
            |value, _window, cx| {
                let days = value.parse::<u32>().unwrap_or(30);
                let updated = app_state::set_clip_prefs(cx, Some(days), None);
                if let Err(err) = storage::save_settings(&updated) {
                    eprintln!("保存保留天数失败：{err}");
                }
            },
        );
        let scroll = segmented(
            vec![
                ("pages".into(), i18n::t(lang, "scroll_pages").to_string()),
                ("smooth".into(), i18n::t(lang, "scroll_smooth").to_string()),
            ],
            settings.scroll_mode.clone(),
            |value, _window, cx| {
                let updated = app_state::set_clip_prefs(cx, None, Some(value));
                if let Err(err) = storage::save_settings(&updated) {
                    eprintln!("保存滚动方式失败：{err}");
                }
            },
        );
        // 来源信息开关：关掉 = 不采集（连图标都不抽）+ 卡片不画徽标，历史卡片保留原样。
        let show_source = settings.show_source;
        let palette = crate::shell::settings::widgets::current_palette();
        let source_switch = switch("show-source", show_source, palette, move |_, _window, cx| {
            let updated = app_state::update(cx, move |settings| settings.show_source = !show_source);
            if let Err(err) = storage::save_settings(&updated) {
                eprintln!("保存来源显示开关失败：{err}");
            }
        });
        content
            .child(row(i18n::t(lang, "retention"), retention))
            .child(row(i18n::t(lang, "scroll_mode"), scroll))
            .child(row_desc(
                i18n::t(lang, "show_source"),
                i18n::t(lang, "show_source_desc"),
                source_switch,
            ))
    }
}
