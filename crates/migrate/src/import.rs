use std::collections::HashSet;
use std::path::{Path, PathBuf};

use clip_core::model::{ClipItem, Kind};
use clip_store::settings::Settings;

use super::fs::{read_old_data, read_old_data_file, read_old_settings, read_settings, write_settings};
use super::map::{OldClip, convert_clip, free_id, map_id, map_old_settings, merge_settings, same_content, same_settings};
use super::plan::{has_old_data, old_dir, pending_legacy_json, resolve_old_data_dir};
use super::{Conflict, Report};

/// 按选定策略把旧版数据导入新库（真实路径）。
///
/// 两种来源可能同时存在：先导 Tauri 旧版，再导上一代 data.json；
/// 任一来源不存在就跳过，不算失败。
///
/// `legacy_file` 是用户在提示窗里自己选的一份 `data.json`：给了就只导它，
/// 不再自动查找旧数据。`backup_stamp` 只在 JSON 导入成功、准备改名留底时调用。
pub fn import(
    conflict: Conflict,
    legacy_file: Option<PathBuf>,
    backup_stamp: impl FnOnce() -> String,
) -> Result<Report, String> {
    // 用户自己选了一份 data.json：他说了用这份，就只导这份，不再去旧目录找。
    if let Some(path) = legacy_file {
        return import_file(conflict, &path, backup_stamp);
    }
    let mut report = Report::default();
    if has_old_data() {
        if let Some(root) = old_dir() {
            let target = clip_store::paths::data_dir();
            let one = clip_store::db::with(|db| import_into(db, &root, &target, conflict))
                .ok_or("数据库不可用")??;
            report.settings_written |= one.settings_written;
            report.items_added += one.items_added;
            report.items_skipped += one.items_skipped;
            report.images_copied += one.images_copied;
        }
    }
    if let Some(path) = pending_legacy_json() {
        let one = import_file(conflict, &path, backup_stamp)?;
        report.items_added += one.items_added;
        report.items_skipped += one.items_skipped;
        report.images_copied += one.images_copied;
    }
    if report.items_added == 0 && !report.settings_written && report.items_skipped == 0 {
        return Err("没有可导入的数据".to_string());
    }
    Ok(report)
}

/// 导入指定的一份 `data.json`（提示窗里手选的那份，也包括自动找到的那份）。
///
/// 图片从同一个文件旁边的 `images/` 找；导入成功后原文件改名 `.bak-时间戳` 留底。
fn import_file(
    conflict: Conflict,
    file: &Path,
    backup_stamp: impl FnOnce() -> String,
) -> Result<Report, String> {
    let data = read_old_data_file(file);
    if data.clips.is_empty() {
        return Err("这个 data.json 里没有卡片".to_string());
    }
    let new_root = clip_store::paths::data_dir();
    std::fs::create_dir_all(&new_root).map_err(|err| format!("创建新目录失败：{err}"))?;
    let old_data_dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut report = Report::default();
    clip_store::db::with(|db| {
        merge_clips(db, &data.clips, &old_data_dir, &new_root, conflict, &mut report)
    })
    .ok_or("数据库不可用")??;
    // 留底：改名不删，随时能退回去。用户自选的文件就落在它自己那个目录里。
    let stamp = backup_stamp();
    let safe_stamp = stamp.replace([' ', ':', '/', '\\'], "-");
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let backup = file.with_file_name(format!("{name}.bak-{safe_stamp}"));
    std::fs::rename(file, &backup)
        .map_err(|err| format!("导入成功但改名留底失败（原文件仍可读）：{err}"))?;
    Ok(report)
}

/// 从指定旧目录导入到指定新目录（便于单测，不碰真实数据）。
///
/// 单测里新目录是临时目录，所以自己开一个库；真实导入走 `import_into` 的共享连接。
#[cfg(test)]
fn import_from(old_root: &Path, new_root: &Path, conflict: Conflict) -> Result<Report, String> {
    let mut db = clip_store::db::Db::open_at(&new_root.join("clipline.sqlite3"))
        .map_err(|err| format!("打开目标库失败：{err}"))?;
    import_into(&mut db, old_root, new_root, conflict)
}

/// 用已经打开的库执行导入（真实路径与单测共用这段逻辑）。
fn import_into(
    db: &mut clip_store::db::Db,
    old_root: &Path,
    new_root: &Path,
    conflict: Conflict,
) -> Result<Report, String> {
    let old_data_dir = resolve_old_data_dir(old_root);
    let old_data = read_old_data(&old_data_dir);
    let mut report = Report::default();
    std::fs::create_dir_all(new_root).map_err(|err| format!("创建新目录失败：{err}"))?;

    import_settings(old_root, new_root, conflict, &mut report)?;

    if !old_data.clips.is_empty() {
        merge_clips(db, &old_data.clips, &old_data_dir, new_root, conflict, &mut report)?;
    }

    Ok(report)
}

/// 把旧卡片按策略合进新库。
///
/// 自动找到的旧目录与用户手选的一份 `data.json` 共用这一段，
/// 免得两条路各写一份去重 / 撞号 / 图片落盘逻辑又跑偏。
fn merge_clips(
    db: &mut clip_store::db::Db,
    clips: &[OldClip],
    old_data_dir: &Path,
    new_root: &Path,
    conflict: Conflict,
    report: &mut Report,
) -> Result<(), String> {
    let existing = db.load_items_in(new_root);
    let mut used: HashSet<u64> = existing.iter().map(|item| item.id).collect();
    let mut converted: Vec<ClipItem> = Vec::new();
    // 先按策略过滤冲突，再转换；转换时顺带把图片落到新目录。
    for clip in clips {
        let base = map_id(&clip.id, clip.ts);
        // 合并 / 跳过：同类型同内容已经在库里（或本批已导过）就不重复上绳。
        // id 撞号不等于重复——两个旧数据源其实是同一份历史，撞号恰恰说明这条已经有了；
        // 覆盖要的是替换，不做内容过滤。
        if conflict != Conflict::Overwrite
            && existing
                .iter()
                .chain(converted.iter())
                .any(|item| same_content(item, clip))
        {
            report.items_skipped += 1;
            continue;
        }
        // 覆盖：同 id 时用旧条目替换新条目；其余策略遇到撞号一律顺延，绝不丢卡片。
        let reuse = conflict == Conflict::Overwrite && used.contains(&base);
        let id = if reuse { base } else { free_id(base, &mut used) };
        match convert_clip(db, clip, old_data_dir, new_root, id, report) {
            // 图片卡没有正文，按内容寻址的资源 uid 判重（同一张图 = 同一个 sha256）。
            Some(item)
                if item.kind == Kind::Image
                    && !item.image_uid.is_empty()
                    && existing
                        .iter()
                        .chain(converted.iter())
                        .any(|kept| kept.image_uid == item.image_uid) =>
            {
                used.remove(&id);
                report.items_skipped += 1;
                // 图片已在库里，这不算复制成功（文件是内容寻址，本就没重写）。
                report.images_copied = report.images_copied.saturating_sub(1);
            }
            Some(item) => converted.push(item),
            None => {
                used.remove(&id);
                report.items_skipped += 1;
            }
        }
    }
    report.items_added = converted.len() as u32;
    let old_ids: HashSet<u64> = converted.iter().map(|item| item.id).collect();
    let mut merged = match conflict {
        // 覆盖：旧卡片在前，新卡片里没有冲突的追加在后。
        Conflict::Overwrite => {
            let mut list = converted;
            list.extend(existing.into_iter().filter(|item| !old_ids.contains(&item.id)));
            list
        }
        // 合并 / 跳过：新卡片在前，导入的旧卡片追加在后（同 id 已被过滤）。
        _ => {
            let mut list = existing;
            list.extend(converted);
            list
        }
    };
    merged.sort_by(|left, right| right.ts.cmp(&left.ts));
    // 上限跟设置里的 max_items 一致（与 push_item 的淘汰口径相同），不是旧版的 300；
    // 0 = 不限制，就不截。
    let limit = read_settings(new_root)
        .as_ref()
        .and_then(Settings::max_items)
        .or_else(|| Settings::default().max_items());
    if let Some(limit) = limit {
        merged.truncate(limit);
    }
    db.replace_all(&merged);
    Ok(())
}

/// 按策略导入设置；合并时「新值等于默认值」才采用旧值（用户没改过才算）。
fn import_settings(
    old_root: &Path,
    new_root: &Path,
    conflict: Conflict,
    report: &mut Report,
) -> Result<(), String> {
    let Some(old) = read_old_settings(old_root) else {
        return Ok(());
    };
    let mapped = map_old_settings(&old);
    let current = read_settings(new_root);
    let next = match (conflict, &current) {
        (Conflict::Skip, None) => mapped,
        (Conflict::Skip, Some(_)) => return Ok(()),
        (Conflict::Merge, Some(current)) => merge_settings(current, &mapped),
        _ => mapped,
    };
    if current.as_ref().is_some_and(|value| same_settings(value, &next)) {
        return Ok(());
    }
    write_settings(new_root, &next)?;
    report.settings_written = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{read_items, temp_dir};

    /// 造一套旧版数据：settings.json + data.json + images。
    fn seed_old(root: &Path, clips: &str) {
        std::fs::write(
            root.join("settings.json"),
            r#"{"theme":"soft","accent":"leica","scroll_mode":"smooth","retention_days":90,"hotkey_clip":"Alt+V","data_dir":null}"#,
        )
        .unwrap();
        std::fs::write(root.join("data.json"), clips).unwrap();
        std::fs::create_dir_all(root.join("images")).unwrap();
    }

    /// 合并：默认值字段采用旧值，用户改过的字段保留新值。
    #[test]
    fn merge_settings_prefers_new_values_only_when_changed() {
        let old = temp_dir("merge-settings-old");
        let new = temp_dir("merge-settings-new");
        seed_old(&old, r#"{"clips":[]}"#);
        std::fs::write(
            new.join("settings.json"),
            r#"{"theme":"graphite","accent":"theme","scroll_mode":"smooth","retention_days":30,"hotkey_clip":"Ctrl+Alt+F9"}"#,
        )
        .unwrap();
        let report = import_from(&old, &new, Conflict::Merge).unwrap();
        assert!(report.settings_written);
        let settings = read_settings(&new).unwrap();
        // theme 被用户改过（graphite）→ 保留新值。
        assert_eq!(settings.theme, "graphite");
        // accent / hotkey / retention 仍是默认值 → 采用旧值。
        assert_eq!(settings.accent, "leica");
        assert_eq!(settings.hotkey_clip, "Alt+V");
        assert_eq!(settings.retention_days, 90);
        assert_eq!(settings.scroll_mode, "smooth");
    }

    /// 旧 schema 映射：文本 / 链接 / 文件 / 图片，图片落盘。
    #[test]
    fn converts_old_clips_to_new_schema() {
        let old = temp_dir("convert-old");
        let new = temp_dir("convert-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"1700000000123-456789","kind":"text","vis":"text","text":"旧文本","ts":1700000000123,"pinned":true,"src":"记事本"},
                {"id":"1700000001123-111","kind":"text","vis":"link","text":"https://example.com","ts":1700000001123,"pinned":false,"src":null},
                {"id":"1700000002123-222","kind":"file","vis":"file","text":"C:\\a.txt","files":["C:\\a.txt","C:\\b.txt"],"ts":1700000002123,"pinned":false,"src":"资源管理器"},
                {"id":"1700000003123-333","kind":"image","vis":"image","text":null,"thumb":null,"path":"images/1700000003123-333.png","ts":1700000003123,"pinned":false,"src":null}
            ]}"#,
        );
        // 旧图片：文件放 images/<旧 id>.png，同时验证 path 字段优先。
        std::fs::write(
            old.join("images").join("1700000003123-333.png"),
            b"\x89PNG\r\n\x1a\nfake",
        )
        .unwrap();

        let report = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(report.items_added, 4);
        assert_eq!(report.images_copied, 1);

        let data = read_items(&new);
        assert_eq!(data.len(), 4);
        // 按时间倒序：最新的是图片。
        assert_eq!(data[0].kind, Kind::Image);
        assert!(data[0].image_path.as_ref().unwrap().is_file());
        // 图片按内容指纹落盘：文件名是 64 位 hex，目录在 data/images/<前两位>/。
        let image_path = data[0].image_path.as_ref().unwrap();
        let image_name = image_path.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(image_name.len(), 64 + 4, "文件名应是 <sha256>.png：{image_name}");
        assert!(image_name.ends_with(".png"));
        assert!(image_path.to_string_lossy().contains("data"), "应落在 data/images 下：{}", image_path.display());

        let file_item = data.iter().find(|item| item.kind == Kind::File).unwrap();
        assert_eq!(file_item.files.len(), 2);
        // 内存里存的是摘要（换行被压成空格），全文在库里。
        assert_eq!(file_item.text, "C:\\a.txt C:\\b.txt");
        assert!(file_item.files.len() == 2);
        assert_eq!(file_item.source.as_deref(), Some("资源管理器"));

        let link_item = data.iter().find(|item| item.kind == Kind::Link).unwrap();
        assert_eq!(link_item.text, "https://example.com");

        let text_item = data.iter().find(|item| item.text == "旧文本").unwrap();
        assert!(text_item.pinned);
        assert_eq!(text_item.source.as_deref(), Some("记事本"));
        // id 映射：毫秒 × 1000 + 随机数后三位。
        assert_eq!(text_item.id, 1700000000123000 + 789);
    }

    /// 跳过：重复内容不导入，已有卡片保持不变。
    #[test]
    fn skip_drops_duplicate_content() {
        let old = temp_dir("skip-old");
        let new = temp_dir("skip-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"1700000000123-1","kind":"text","vis":"text","text":"重复","ts":1700000000123,"pinned":false},
                {"id":"1700000000222-2","kind":"text","vis":"text","text":"新的","ts":1700000000222,"pinned":false}
            ]}"#,
        );
        // 新库里先放一条内容相同的卡片，导入时应该被跳过。
        {
            let mut seeded = clip_store::db::Db::open_at(&new.join("clipline.sqlite3")).unwrap();
            let mut item = ClipItem::fresh(
                1,
                Kind::Text,
                "重复".to_string(),
                None,
                Vec::new(),
                1_600_000_000_000,
                None,
                None,
            );
            let full = item.text.clone();
            seeded.insert_item(&mut item, &full).unwrap();
        }
        let report = import_from(&old, &new, Conflict::Skip).unwrap();
        assert_eq!(report.items_added, 1);
        assert_eq!(report.items_skipped, 1);
        let data = read_items(&new);
        assert_eq!(data.len(), 2);
        assert!(data.iter().any(|item| item.id == 1));
        assert!(data.iter().any(|item| item.text == "新的"));
    }

    /// 覆盖：同 id 的旧记录取代新记录，且旧记录排在前面。
    #[test]
    fn overwrite_replaces_same_id_item() {
        let old = temp_dir("over-old");
        let new = temp_dir("over-new");
        seed_old(
            &old,
            r#"{"clips":[{"id":"1700000000123-999","kind":"text","vis":"text","text":"旧版","ts":1700000000123,"pinned":false}]}"#,
        );
        // 新目录里放一条同 id 的记录，验证被旧记录替换。
        std::fs::write(
            new.join("data.json"),
            r#"{"items":[{"id":1700000000123999,"kind":"text","text":"新版","image_path":null,"files":[],"ts":1800000000000,"pinned":false,"source":null}]}"#,
        )
        .unwrap();
        let report = import_from(&old, &new, Conflict::Overwrite).unwrap();
        assert_eq!(report.items_added, 1);
        let data = read_items(&new);
        assert_eq!(data.len(), 1);
        assert_eq!(data[0].text, "旧版");
    }

    /// 旧目录只读：导入前后内容不变。
    #[test]
    fn old_directory_stays_untouched() {
        let old = temp_dir("readonly-old");
        let new = temp_dir("readonly-new");
        seed_old(
            &old,
            r#"{"clips":[{"id":"1700000000123-9","kind":"text","vis":"text","text":"原样","ts":1700000000123,"pinned":false}]}"#,
        );
        let before = std::fs::read_to_string(old.join("data.json")).unwrap();
        let settings_before = std::fs::read_to_string(old.join("settings.json")).unwrap();
        import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(std::fs::read_to_string(old.join("data.json")).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(old.join("settings.json")).unwrap(),
            settings_before
        );
    }

    /// 监控目录条目的 id 带 w 前缀，不能被压成同一个 id（否则会丢卡片）。
    #[test]
    fn watched_folder_ids_stay_unique() {
        let old = temp_dir("watch-old");
        let new = temp_dir("watch-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"w1700000000123-1","kind":"file","vis":"file","text":"D:/a","files":["D:/a"],"ts":1700000000123,"pinned":false},
                {"id":"w1700000000456-2","kind":"file","vis":"file","text":"D:/b","files":["D:/b"],"ts":1700000000456,"pinned":false}
            ]}"#,
        );
        let report = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(report.items_added, 2);
        assert_eq!(report.items_skipped, 0);
        let data = read_items(&new);
        assert_eq!(data.len(), 2);
        assert_ne!(data[0].id, data[1].id);
    }

    /// 合并导入必须幂等：同一个旧目录导两次，库里不能翻倍。
    ///
    /// 这是「点导入（合并）后卡片变多」的复现：第二次导入时每条旧记录的 id
    /// 都撞上第一次导入的那一行，旧实现把撞号当成「别人占了号」换新号重插，
    /// 于是同一张卡片在库里出现两遍。
    #[test]
    fn merge_import_twice_does_not_duplicate() {
        let old = temp_dir("merge-twice-old");
        let new = temp_dir("merge-twice-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"1700000000123-1","kind":"text","vis":"text","text":"甲","ts":1700000000123,"pinned":false},
                {"id":"1700000000222-2","kind":"text","vis":"text","text":"乙","ts":1700000000222,"pinned":false},
                {"id":"1700000000322-3","kind":"link","vis":"link","text":"https://example.com","ts":1700000000322,"pinned":false}
            ]}"#,
        );
        let first = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(first.items_added, 3);
        let second = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(second.items_added, 0, "第二次合并导入不该再往库里插卡片");
        assert_eq!(second.items_skipped, 3);
        assert_eq!(read_items(&new).len(), 3, "库里应仍是 3 条");
    }

    /// 图片卡没有正文，合并再导一次时按资源 uid（内容寻址的 sha256）判重。
    #[test]
    fn merge_import_twice_keeps_single_image_copy() {
        let old = temp_dir("merge-image-old");
        let new = temp_dir("merge-image-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"1700000003123-333","kind":"image","vis":"image","text":null,"thumb":null,"path":"images/1700000003123-333.png","ts":1700000003123,"pinned":false}
            ]}"#,
        );
        std::fs::write(
            old.join("images").join("1700000003123-333.png"),
            b"\x89PNG\r\n\x1a\nfake",
        )
        .unwrap();
        let first = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(first.items_added, 1);
        let second = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(second.items_added, 0, "同一张图不该重导成第二张卡");
        assert_eq!(second.items_skipped, 1);
        assert_eq!(read_items(&new).len(), 1);
    }

    /// 合并：同一个 data.json 里出现两条同内容时只留一条。
    #[test]
    fn merge_drops_duplicate_inside_one_batch() {
        let old = temp_dir("merge-batch-old");
        let new = temp_dir("merge-batch-new");
        seed_old(
            &old,
            r#"{"clips":[
                {"id":"1700000000123-1","kind":"text","vis":"text","text":"同一段","ts":1700000000123,"pinned":false},
                {"id":"1700000000923-2","kind":"text","vis":"text","text":"同一段","ts":1700000000923,"pinned":false}
            ]}"#,
        );
        let report = import_from(&old, &new, Conflict::Merge).unwrap();
        assert_eq!(report.items_added, 1);
        assert_eq!(report.items_skipped, 1);
        assert_eq!(read_items(&new).len(), 1);
    }
}
