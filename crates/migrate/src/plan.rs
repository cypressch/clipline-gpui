use std::path::{Path, PathBuf};

use super::fs::{count_files, has_files, read_old_data, read_old_data_file, read_old_settings};
use super::{Preview, legacy_json};

/// 旧版配置目录：%APPDATA%\com.clipline.app。
pub(super) fn old_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|root| PathBuf::from(root).join("com.clipline.app"))
}

/// 解析旧数据目录；目录不存在时回落到配置目录本身。
pub(super) fn resolve_old_data_dir(root: &Path) -> PathBuf {
    if let Some(settings) = read_old_settings(root) {
        if let Some(dir) = settings.data_dir {
            let path = PathBuf::from(dir);
            if path.is_dir() {
                return path;
            }
        }
    }
    root.to_path_buf()
}

/// 迁移状态文件路径（落在新数据目录下）。
fn state_path() -> PathBuf {
    clip_store::paths::data_dir().join(".migrate.json")
}

/// 旧版是否存在可迁移内容。
pub(super) fn has_old_data() -> bool {
    let Some(root) = old_dir() else {
        return false;
    };
    if root.join("settings.json").exists() {
        return true;
    }
    let data_dir = resolve_old_data_dir(&root);
    data_dir.join("data.json").exists() || has_files(&data_dir.join("images"))
}

/// 是否已选过「以后不再提示」或已导入成功。
pub fn prompt_skipped() -> bool {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("skip_prompt").and_then(|flag| flag.as_bool()))
        .unwrap_or(false)
}

/// 标记以后不再提示（导入成功后也用它，避免反复弹窗）。
pub fn mark_skipped() {
    let directory = clip_store::paths::data_dir();
    let _ = std::fs::create_dir_all(&directory);
    let _ = std::fs::write(state_path(), r#"{"skip_prompt":true}"#);
}

/// 统计旧数据规模，供提示窗展示。
pub fn preview() -> Option<Preview> {
    let root = old_dir()?;
    if !has_old_data() {
        return None;
    }
    let data_dir = resolve_old_data_dir(&root);
    let clips = read_old_data(&data_dir).clips.len();
    Some(Preview {
        images: count_files(&data_dir.join("images")),
        data_dir,
        clips,
        settings: root.join("settings.json").exists(),
    })
}

/// 是否有待迁移内容：Tauri 旧版目录，或上一代的 data.json。
pub fn has_pending() -> bool {
    has_old_data() || pending_legacy_json().is_some()
}

/// 找出待导入的 `data.json`：便携目录优先，其次 %APPDATA% 的旧目录。
pub(super) fn pending_legacy_json() -> Option<PathBuf> {
    let mut candidates = vec![clip_store::paths::data_dir().join("data.json")];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        candidates.push(
            PathBuf::from(appdata)
                .join("clipline.chenclub.top")
                .join("data.json"),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// 统计待导入内容（提示窗用）。
pub fn preview_legacy_json() -> Option<legacy_json::Preview> {
    pending_legacy_json().as_deref().and_then(preview_file)
}

/// 统计某个 `data.json` 的规模（提示窗里用户自己选的那份）。
///
/// 与自动检测同走一份解析：顶层键是 `clips`，每条 id 是「毫秒-随机数」字符串；
/// 解成 `ClipItem` 拿不到条数（就算字段齐全也是 0）。
pub fn preview_file(file: &Path) -> Option<legacy_json::Preview> {
    if !file.is_file() {
        return None;
    }
    let clips = read_old_data_file(file).clips.len();
    let images = file
        .parent()
        .map(|dir| count_files(&dir.join("images")))
        .unwrap_or(0);
    Some(legacy_json::Preview {
        images,
        clips,
        path: file.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::preview_file;
    use crate::fs::temp_dir;

    /// 手选的 data.json 要能读出条数：顶层键是 `clips`、每条 id 是字符串。
    ///
    /// 早前这里按 `ClipItem` 解（键名还是 `items`），每份都被解成 0 条。
    #[test]
    fn preview_file_reads_the_clips_key() {
        let root = temp_dir("preview-file");
        let file = root.join("data.json");
        std::fs::write(
            &file,
            r#"{"clips":[
                {"id":"1700000000123-1","kind":"text","vis":"text","text":"一","ts":1700000000123,"pinned":false},
                {"id":"1700000000124-2","kind":"text","vis":"text","text":"二","ts":1700000000124,"pinned":true}
            ]}"#,
        )
        .unwrap();
        let preview = preview_file(&file).expect("能读出条数");
        assert_eq!(preview.clips, 2);
        assert_eq!(preview.path, file);
        // 读不了的文件不给预览，界面据此报「不是能读的 data.json」。
        assert!(preview_file(&root.join("nope.json")).is_none());
    }
}
