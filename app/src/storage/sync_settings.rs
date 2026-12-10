//! 按字段同步设置；每个字段拥有独立版本链，不序列化完整设置。

use clip_store::settings::Settings;
use serde::{Deserialize, Serialize};

macro_rules! fields {
    ($($variant:ident($ty:ty) => $key:literal, $field:ident, $valid:expr;)+) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "field", content = "value", deny_unknown_fields)]
        pub(super) enum Setting {
            $(#[serde(rename = $key)] $variant($ty),)+
        }

        impl Setting {
            pub(super) fn snapshot(settings: &Settings) -> [Self; fields!(@count $($variant)+)] {
                [$(Self::$variant(settings.$field.clone()),)+]
            }

            pub(super) fn key(&self) -> &'static str {
                match self { $(Self::$variant(_) => $key,)+ }
            }

            pub(super) fn valid(&self) -> bool {
                match self { $(Self::$variant(value) => ($valid)(value),)+ }
            }

            pub(super) fn apply(self, settings: &mut Settings) {
                match self { $(Self::$variant(value) => settings.$field = value,)+ }
            }
        }
    };
    (@count $($variant:ident)+) => { [$(stringify!($variant)),+].len() };
}

fields! {
    Theme(String) => "theme", theme, |s: &String| matches!(s.as_str(), "pink" | "soft" | "silver" | "linen" | "porcelain" | "graphite");
    Accent(String) => "accent", accent, |s: &String| matches!(s.as_str(), "theme" | "terracotta" | "mint" | "sky" | "navy" | "leica");
    CardScale(u8) => "card-scale", card_scale, |n| (80..=150).contains(n);
    FontScale(u8) => "font-scale", font_scale, |n| (90..=130).contains(n);
    RadiusScale(u8) => "radius-scale", radius_scale, |n| (50..=200).contains(n);
    Language(String) => "language", lang, |s: &String| matches!(s.as_str(), "auto" | "zh" | "en");
    NotifyEnabled(bool) => "notify-enabled", notify_enabled, |_| true;
    NotifyPosition(String) => "notify-position", notify_position, |s: &String| matches!(s.as_str(), "top-left" | "top" | "top-right" | "left" | "right" | "bottom-left" | "bottom" | "bottom-right");
    NotifyStartup(bool) => "notify-startup", notify_startup, |_| true;
    NotifyCopyPreview(bool) => "notify-copy-preview", notify_copy_preview, |_| true;
    NotifyStatus(bool) => "notify-status", notify_status, |_| true;
    NotifyResult(bool) => "notify-result", notify_result, |_| true;
    NotifyError(bool) => "notify-error", notify_error, |_| true;
    RetentionDays(u32) => "retention-days", retention_days, |n| [0, 7, 14, 30, 90, 180].contains(n);
    MaxItems(u32) => "max-items", max_items, |n: &u32| *n == 0 || (clip_store::settings::MAX_ITEMS_MIN..=clip_store::settings::MAX_ITEMS_MAX).contains(n);
    QuickPaste(bool) => "quick-paste", quick_paste, |_| true;
    QuickPasteMode(String) => "quick-paste-mode", quick_paste_mode, |s: &String| matches!(s.as_str(), "uniform" | "custom");
}

/// 从日志头载荷读值，裁决封套内的值与普通变更使用同一校验。
pub(super) fn parse(key: &str, raw: &str) -> Option<Setting> {
    let setting: Setting = serde_json::from_str(raw).ok()?;
    (setting.key() == key && setting.valid()).then_some(setting)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_rejects_local_only_fields_and_invalid_values() {
        for setting in Setting::snapshot(&Settings::default()) {
            let mut encoded = serde_json::to_value(&setting).unwrap();
            assert_eq!(parse(setting.key(), &encoded.to_string()), Some(setting));
            encoded["hotkey_clip"] = serde_json::Value::Null;
            assert!(parse("theme", &encoded.to_string()).is_none());
        }
        for key in [
            "hotkey-clip",
            "quick-keys",
            "device-name",
            "data-dir",
            "webdav-password",
        ] {
            assert!(
                parse(
                    key,
                    &serde_json::json!({"field":key,"value":"example"}).to_string()
                )
                .is_none()
            );
        }
        assert!(parse("radius-scale", r#"{"field":"radius-scale","value":201}"#).is_none());
        assert!(parse("accent", r#"{"field":"theme","value":"linen"}"#).is_none());
    }
}
