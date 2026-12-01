//! 上一代 `data.json` 导入：把 JSON 时代的卡片搬进 SQLite。
//!
//! 数据层重构后 `data.json` 不再是存储格式，只在第一次启动时作为迁移源读一次：
//! - 三个候选位置（便携旧包同目录、`%APPDATA%\clipline.chenclub.top`）找到就用；
//! - 图片与图标读出来按内容指纹重新落进 `data/images` / `data/icons`；
//! - 导入成功后原文件改名 `data.json.bak-<时间戳>` 留底（不删）；
//! - 失败回滚到「库里没变、JSON 还在」，不允许迁一半。

use std::path::{Path, PathBuf};

use crate::clipboard::LegacyDataFile;
use crate::storage::db::{self, asset::AssetKind};
use crate::storage::model::{ClipItem, Kind};

/// 一个待迁移的 JSON 源。
#[derive(Clone, Debug)]
pub struct Preview {
    /// 源文件路径（`data.json`）。
    pub path: PathBuf,
    /// 卡片条数。
    pub clips: usize,
    /// 能数到的图片文件数（旧 `images/` 目录）。
    pub images: usize,
}

/// 找出待导入的 `data.json`：便携目录优先，其次 %APPDATA% 的旧目录。
pub fn pending() -> Option<PathBuf> {
    let mut candidates = vec![crate::storage::data_dir().join("data.json")];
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
pub fn preview() -> Option<Preview> {
    let path = pending()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let file: LegacyDataFile = serde_json::from_str(&text).ok()?;
    let images_dir = path.parent().map(|dir| dir.join("images"));
    Some(Preview {
        images: images_dir.map(|dir| count_files(&dir)).unwrap_or(0),
        clips: file.items.len(),
        path,
    })
}

/// 执行导入，返回 (导入条数, 跳过条数, 图片张数)。
///
/// 同类型同正文已经在库里（含本批已导入的）就不再插一遍——两个旧数据源往往是
/// 同一份历史的两份副本，重复导入不该把卡片变成两倍。
pub fn import() -> Result<(u32, u32, u32), String> {
    let path = pending().ok_or("没有待导入的 data.json")?;
    let text = std::fs::read_to_string(&path).map_err(|err| format!("读取 data.json 失败：{err}"))?;
    let file: LegacyDataFile =
        serde_json::from_str(&text).map_err(|err| format!("data.json 解析失败：{err}"))?;
    if file.items.is_empty() {
        return Err("data.json 里没有卡片".to_string());
    }
    let old_root = path.parent().map(Path::to_path_buf).unwrap_or_default();

    let mut merged = db::with(|db| db.load_items()).unwrap_or_default();
    let mut added = 0u32;
    let mut skipped = 0u32;
    let mut images = 0u32;
    for mut item in file.items {
        // 先把图片/图标落到内容寻址目录，再用资源 uid 判重。
        let moved_image = rehome_assets(&mut item, &old_root);
        if already_present(&merged, &item) {
            skipped += 1;
            continue;
        }
        if moved_image {
            images += 1;
        }
        // 旧 id 可能与库里撞号：撞了就换一个没用过的号，绝不覆盖别人的卡片。
        if merged.iter().any(|kept| kept.id == item.id) {
            let mut next = db::now_ms() as u64;
            while merged.iter().any(|kept| kept.id == next) {
                next = next.saturating_add(1);
            }
            item.id = next;
        }
        item.uid.clear();
        merged.push(item);
        added += 1;
    }
    merged.sort_by(|left, right| right.ts.cmp(&left.ts));
    let settings = crate::storage::load_settings().0;
    merged.truncate(settings.max_items());

    db::with(|db| db.replace_all(&merged)).ok_or("写入数据库失败")?;

    // 留底：改名不删，随时能退回去。
    let stamp = crate::storage::timefmt::day_and_time(db::now_ms());
    let safe_stamp = stamp.replace([' ', ':', '/', '\\'], "-");
    let backup = path.with_file_name(format!("data.json.bak-{safe_stamp}"));
    std::fs::rename(&path, &backup)
        .map_err(|err| format!("导入成功但改名留底失败（原文件仍可读）：{err}"))?;
    eprintln!("旧 data.json 已导入并留底：{}", backup.display());
    Ok((added, skipped, images))
}

/// 把旧图片/图标文件重新登记成内容寻址资源，返回是否搬到了图片。
fn rehome_assets(item: &mut ClipItem, old_root: &Path) -> bool {
    let root = crate::storage::data_dir();
    let mut moved_image = false;
    if item.kind == Kind::Image {
        if let Some(path) = item.image_path.clone() {
            if let Some((new_path, uid)) = register_file(&root, AssetKind::Image, "data/images", &path)
            {
                item.image_path = Some(new_path);
                item.image_uid = uid;
                moved_image = true;
            } else {
                // 图片文件丢了：卡片留着但标记成没有图，别让界面去读不存在的路径。
                item.image_path = None;
                item.image_uid.clear();
            }
        }
    }
    // 来源：图标登记成资源后挂到 source_app 上（每个应用一行），卡片只存代理键。
    let icon_uid = match item.source_icon.clone() {
        Some(icon) => match register_file(&root, AssetKind::Icon, "data/icons", &icon) {
            Some((new_path, uid)) => {
                item.source_icon = Some(new_path);
                uid
            }
            None => {
                item.source_icon = None;
                String::new()
            }
        },
        None => String::new(),
    };
    if let Some(name) = item.source.clone() {
        item.source_app_id = db::with(|db| db.source_app_upsert(&name, &icon_uid))
            .flatten()
            .unwrap_or(0);
    }
    // 旧数据里图片可能只记了相对路径，这里按旧根目录兜一次。
    if item.kind == Kind::Image && item.image_uid.is_empty() {
        let fallback = old_root.join("images").join(format!("{}.png", item.id));
        if let Some((new_path, uid)) = register_file(&root, AssetKind::Image, "data/images", &fallback)
        {
            item.image_path = Some(new_path);
            item.image_uid = uid;
            moved_image = true;
        }
    }
    moved_image
}

/// 读文件 → 算指纹 → 落到内容寻址目录，返回 (新绝对路径, uid)。
pub(crate) fn register_file(
    root: &Path,
    kind: AssetKind,
    bucket: &str,
    source: &Path,
) -> Option<(PathBuf, String)> {
    let bytes = std::fs::read(source).ok()?;
    let (width, height) = image::image_dimensions(source).unwrap_or((0, 0));
    let asset = db::with(|db| {
        db.store_asset(
            root,
            crate::storage::db::asset::NewAsset {
                kind,
                bucket,
                bytes: &bytes,
                width,
                height,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
    })
    .flatten()?;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    Some((path, asset.uid))
}

/// 同类型同正文视为同一条卡片。
fn same_content(left: &ClipItem, right: &ClipItem) -> bool {
    // 左边来自内存/库（只有摘要），右边来自 JSON（全文）：比指纹。
    left.kind == right.kind
        && left.content_hash != 0
        && left.content_hash == crate::storage::model::content_hash(right.kind, &right.text)
}

/// 库里（含本批已导入的）是否已有这张卡片。
///
/// 图片卡正文恒为空串，按正文比会把所有图片当成同一条；图片按内容寻址的资源 uid 比。
fn already_present(merged: &[ClipItem], item: &ClipItem) -> bool {
    if item.kind == Kind::Image {
        return !item.image_uid.is_empty()
            && merged.iter().any(|kept| kept.image_uid == item.image_uid);
    }
    merged.iter().any(|kept| same_content(kept, item))
}

/// 目录下文件数（旧 `images/` 规模）。
fn count_files(directory: &Path) -> usize {
    directory
        .read_dir()
        .map(|entries| entries.flatten().filter(|entry| entry.path().is_file()).count())
        .unwrap_or(0)
}

#[cfg(test)]
mod legacy_tests {
    use super::*;

    /// 内容相同判定：类型或正文不同就不算重复。
    #[test]
    fn same_content_checks_kind_and_text() {
        // fresh() 会按全文算好 content_hash，这里正好用上。
        let first = ClipItem::fresh(1, Kind::Text, "abc".into(), None, vec![], 1, None, None);
        let mut second = first.clone();
        assert!(same_content(&first, &second));
        second.text = "abd".into();
        assert!(!same_content(&first, &second));
        second.text = "abc".into();
        second.kind = Kind::Link;
        assert!(!same_content(&first, &second));
    }
}
