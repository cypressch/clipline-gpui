//! 极简双语文案：中文 / English。
//!
//! 语言设置：auto（跟随系统）/ zh / en。文案按 key 查表，漏掉的 key 原样返回便于排查。

use std::{collections::HashMap, sync::OnceLock};

static SYSTEM_LANG: OnceLock<Lang> = OnceLock::new();

/// 界面语言。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 中文。
    Zh,
    /// English。
    En,
}

/// 返回语言表全部键，供双语对齐测试使用。
#[cfg(test)]
fn catalog_keys(lang: Lang) -> Vec<String> {
    let json = match lang {
        Lang::Zh => include_str!("i18n/zh-CN.json"),
        Lang::En => include_str!("i18n/en-US.json"),
    };
    let values: HashMap<String, String> = serde_json::from_str(json).expect("构建时已校验语言表");
    let mut keys: Vec<_> = values.into_keys().collect();
    keys.sort();
    keys
}

/// 把设置里的语言键解析成具体语言；auto 跟随系统 UI 语言。
pub fn resolve(setting: &str) -> Lang {
    match setting {
        "zh" => Lang::Zh,
        "en" => Lang::En,
        _ => SYSTEM_LANG.get().copied().unwrap_or(Lang::Zh),
    }
}

/// 安装系统界面语言，跟随系统的设置使用首次传入的结果。
pub fn set_system_lang(lang: Lang) {
    let _ = SYSTEM_LANG.set(lang);
}

/// 取文案。
pub fn t(lang: Lang, key: &'static str) -> &'static str {
    static ZH: OnceLock<HashMap<String, String>> = OnceLock::new();
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();

    let (catalog, json) = match lang {
        Lang::Zh => (&ZH, include_str!("i18n/zh-CN.json")),
        Lang::En => (&EN, include_str!("i18n/en-US.json")),
    };
    catalog
        .get_or_init(|| serde_json::from_str(json).expect("构建时已校验语言表"))
        .get(key)
        .map_or(key, String::as_str)
}

/// 计数胶囊 / 页脚按钮上的短量词：只报数量，不再重复「文件夹」这类类型词
/// （类型已经由旁边的类型胶囊说了，写「文件夹 · 3 个文件夹」是同一行报两遍）。
pub fn count_pill(lang: Lang, n: usize, unit: &'static str) -> String {
    let key = match unit {
        "pics" => "count.images",
        "items" => "count.items",
        _ => "count.pill.generic",
    };
    t(lang, key).replace("{count}", &n.to_string())
}

/// 「N 个文件 / N 个文件夹 / N 个项目」这类计数文案。
///
/// `unit` 支持 `file`、`folder`、`pics`，其余按项目计数。
pub fn count_label(lang: Lang, n: usize, unit: &'static str) -> String {
    let key = match unit {
        "folder" => "count.folders",
        "file" => "count.files",
        "pics" => "count.images",
        _ => "count.items",
    };
    t(lang, key).replace("{count}", &n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从两份内嵌语言表查文案，未知键原样返回。
    #[test]
    fn bilingual_catalogs_have_identical_keys() {
        assert_eq!(catalog_keys(Lang::Zh), catalog_keys(Lang::En));
    }

    #[test]
    fn embedded_catalogs_keep_lookup_and_fallback() {
        assert_eq!(t(Lang::Zh, "app.error.action_failed"), "失败");
        assert_eq!(t(Lang::En, "app.error.action_failed"), "Failed");
        assert_eq!(t(Lang::Zh, "settings.data.location.move_done"), "已复制到 {path}（{bytes}），重启后生效");
        assert_eq!(t(Lang::En, "__missing__"), "__missing__");
    }

    /// 计数文案：中文带「个」，英文复数；三种单位都要对。
    #[test]
    fn count_labels_read_naturally() {
        assert_eq!(count_label(Lang::Zh, 8, "file"), "8 个文件");
        assert_eq!(count_label(Lang::Zh, 3, "folder"), "3 个文件夹");
        assert_eq!(count_label(Lang::Zh, 6, "items"), "6 个项目");
        assert_eq!(count_label(Lang::En, 8, "file"), "8 files");
        assert_eq!(count_label(Lang::En, 3, "folder"), "3 folders");
        assert_eq!(count_label(Lang::En, 6, "items"), "6 items");
        assert_eq!(count_label(Lang::Zh, 3, "pics"), "3 张");
        assert_eq!(count_label(Lang::En, 3, "pics"), "3 images");
    }

    /// 胶囊口径只写量词：文件夹/文件「3 个」、混合「6 个项目」、图片「3 张」。
    #[test]
    fn count_pills_skip_the_type_word() {
        assert_eq!(count_pill(Lang::Zh, 3, "folder"), "3 个");
        assert_eq!(count_pill(Lang::Zh, 8, "file"), "8 个");
        assert_eq!(count_pill(Lang::Zh, 6, "items"), "6 个项目");
        assert_eq!(count_pill(Lang::Zh, 3, "pics"), "3 张");
        assert_eq!(count_pill(Lang::En, 3, "pics"), "3 images");
    }
}
