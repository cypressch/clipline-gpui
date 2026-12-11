use std::{collections::BTreeMap, fs};

/// 读取语言表，校验 JSON 格式和文案类型。
fn read_catalog(path: &str) -> BTreeMap<String, String> {
    println!("cargo:rerun-if-changed={path}");
    let json = fs::read_to_string(path).unwrap_or_else(|err| panic!("读取 {path} 失败：{err}"));
    serde_json::from_str(&json).unwrap_or_else(|err| panic!("解析 {path} 失败：{err}"))
}

/// 构建时检查两份语言表覆盖相同的键。
fn main() {
    let en = read_catalog("src/i18n/en-US.json");
    let zh = read_catalog("src/i18n/zh-CN.json");
    let missing_en: Vec<_> = zh.keys().filter(|key| !en.contains_key(*key)).collect();
    let missing_zh: Vec<_> = en.keys().filter(|key| !zh.contains_key(*key)).collect();
    assert!(
        missing_en.is_empty() && missing_zh.is_empty(),
        "语言表键不一致：en-US 缺少 {missing_en:?}，zh-CN 缺少 {missing_zh:?}"
    );
}
