//! 旧版数据迁移（P-05）。
//!
//! 旧版（Tauri 版）把数据分在两处：
//! - 配置：%APPDATA%\com.clipline.app\settings.json，其中 data_dir 字段指向数据目录；
//! - 数据：data_dir（本机为 E:\ClipLine），含 data.json（顶层键 clips）与 images/。
//!
//! 迁移规则：
//! - 旧目录**只读**，绝不写入、不移动、不删除；
//! - 冲突策略由用户在提示窗里选：覆盖 / 跳过 / 合并（默认合并）；
//! - 导入成功或用户选「以后不再提示」后写 .migrate.json，避免每次启动都弹窗。

pub mod legacy_json;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use clip_core::model::{ClipItem, Kind};
use clip_core::model::content_hash;
use clip_store::db::asset::AssetKind;
use clip_store::settings::Settings;

/// 导入冲突策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// 覆盖：同一条记录以旧数据为准，旧卡片排在前面。
    Overwrite,
    /// 跳过：只补充新目录没有的内容，重复内容一律不导入。
    Skip,
    /// 合并：新旧都保留、按内容去重（同一条旧记录只导一次），新数据优先（默认）。
    Merge,
}

impl Conflict {
    /// 给界面用的一句话说明。
    pub fn hint(self) -> &'static str {
        match self {
            Conflict::Overwrite => "覆盖：同一条记录以旧数据为准，旧卡片排在前面",
            Conflict::Skip => "跳过：只补充新目录没有的内容，重复内容不导入",
            Conflict::Merge => "合并：新旧卡片都保留，同一张卡只导一次，新数据优先",
        }
    }
}

/// 迁移结果统计。
#[derive(Default, Debug)]
pub struct Report {
    /// 是否写入了设置文件。
    pub settings_written: bool,
    /// 导入的卡片条数。
    pub items_added: u32,
    /// 因冲突或拿不到图片而跳过的条数。
    pub items_skipped: u32,
    /// 复制过来的图片张数。
    pub images_copied: u32,
}

/// 迁移预览信息，供提示窗展示。
#[derive(Debug)]
pub struct Preview {
    /// 旧数据目录（可能是 settings.json 里自定义的 data_dir）。
    pub data_dir: PathBuf,
    /// 旧卡片数量。
    pub clips: usize,
    /// 旧图片数量。
    pub images: usize,
    /// 旧配置是否存在。
    pub settings: bool,
}

/// 旧版 settings.json 里迁移用得上的字段（其余字段本期不做，直接忽略）。
#[derive(Default, Deserialize)]
#[serde(default)]
struct OldSettings {
    /// 主题键名。
    theme: Option<String>,
    /// 强调色键名。
    accent: Option<String>,
    /// 滚动方式。
    scroll_mode: Option<String>,
    /// 保留天数。
    retention_days: Option<u32>,
    /// 呼出快捷键。
    hotkey_clip: Option<String>,
    /// 旧版自定义数据目录（绝对路径）。
    data_dir: Option<String>,
    /// 界面语言。
    lang: Option<String>,
    /// 晾衣绳出现位置。
    line_display: Option<String>,
}

/// 旧版一条剪贴板记录。
#[derive(Default, Deserialize)]
#[serde(default)]
struct OldClip {
    /// 旧 id，格式为「毫秒-随机数」。
    id: String,
    /// 类型键（text / image / file …）。
    kind: String,
    /// 显示类型（旧版优先用它，可能是 link / color / code）。
    vis: Option<String>,
    /// 文本内容；图片卡为 null。
    text: Option<String>,
    /// 图片缩略图（data:image/png;base64,…）。
    thumb: Option<String>,
    /// 图片相对路径。
    path: Option<String>,
    /// 文件卡路径列表。
    files: Option<Vec<String>>,
    /// 来源应用名。
    src: Option<String>,
    /// 记录时间（Unix 毫秒）。
    ts: i64,
    /// 是否收藏。
    pinned: bool,
}

/// 旧版 data.json 的顶层结构。
#[derive(Default, Deserialize)]
#[serde(default)]
struct OldData {
    /// 剪贴板记录。
    clips: Vec<OldClip>,
}

/// 旧版配置目录：%APPDATA%\com.clipline.app。
fn old_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|root| PathBuf::from(root).join("com.clipline.app"))
}

/// 解析旧数据目录；目录不存在时回落到配置目录本身。
fn resolve_old_data_dir(root: &Path) -> PathBuf {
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
fn has_old_data() -> bool {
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
    has_old_data() || legacy_json::pending().is_some()
}

/// 按选定策略把旧版数据导入新库（真实路径）。
///
/// 两种来源可能同时存在：先导 Tauri 旧版，再导上一代 data.json；
/// 任一来源不存在就跳过，不算失败。
///
/// `legacy_file` 是用户在提示窗里自己选的一份 `data.json`：给了就只导它，
/// 不再去三个候选位置找（选文件本来就是「我知道旧数据在哪」的意思）。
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
    if let Some(path) = legacy_json::pending() {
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

/// 统计某个 `data.json` 的规模（提示窗里用户自己选的那份）。
///
/// 与自动检测同走一份解析：顶层键是 `clips`，每条 id 是「毫秒-随机数」字符串；
/// 解成 `ClipItem` 拿不到条数（就算字段齐全也是 0）。
fn preview_file(file: &Path) -> Option<legacy_json::Preview> {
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

/// 把旧设置映射到新设置结构：只认新结构里有的字段，其它忽略。
fn map_old_settings(old: &OldSettings) -> Settings {
    let mut settings = Settings::default();
    if let Some(theme) = old.theme.as_deref() {
        if matches!(theme, "pink" | "soft" | "silver" | "linen" | "porcelain" | "graphite") {
            settings.theme = theme.to_string();
        }
    }
    if let Some(accent) = old.accent.as_deref() {
        if !accent.trim().is_empty() {
            settings.accent = accent.to_string();
        }
    }
    if let Some(mode) = old.scroll_mode.as_deref() {
        if matches!(mode, "pages" | "smooth") {
            settings.scroll_mode = mode.to_string();
        }
    }
    if let Some(days) = old.retention_days {
        if days > 0 {
            settings.retention_days = days;
        }
    }
    if let Some(hotkey) = old.hotkey_clip.as_deref() {
        if !hotkey.trim().is_empty() {
            settings.hotkey_clip = hotkey.to_string();
        }
    }
    if let Some(lang) = old.lang.as_deref() {
        if matches!(lang, "auto" | "zh" | "en") {
            settings.lang = lang.to_string();
        }
    }
    if let Some(display) = old.line_display.as_deref() {
        if matches!(display, "cursor" | "top") {
            settings.line_display = display.to_string();
        }
    }
    settings
}

/// 合并设置：新值被动过（不等于默认值）就保留新值，否则采用旧值。
fn merge_settings(current: &Settings, old: &Settings) -> Settings {
    let defaults = Settings::default();
    // 逐个字段判断，语义直观：默认值代表「用户没改过」。
    let pick = |now: &str, fallback: &str, default: &str| -> String {
        if now == default {
            fallback.to_string()
        } else {
            now.to_string()
        }
    };
    Settings {
        theme: pick(&current.theme, &old.theme, &defaults.theme),
        accent: pick(&current.accent, &old.accent, &defaults.accent),
        scroll_mode: pick(&current.scroll_mode, &old.scroll_mode, &defaults.scroll_mode),
        retention_days: if current.retention_days == defaults.retention_days {
            old.retention_days
        } else {
            current.retention_days
        },
        max_items: if current.max_items == defaults.max_items {
            old.max_items
        } else {
            current.max_items
        },
        show_source: if current.show_source == defaults.show_source {
            old.show_source
        } else {
            current.show_source
        },
        // 下面四项是本轮新增（P3），旧版没有这几个字段，一律沿用当前值。
        category_card_style: current.category_card_style.clone(),
        note_card_style: current.note_card_style.clone(),
        top_collapsed: current.top_collapsed,
        hotkey_clip: pick(&current.hotkey_clip, &old.hotkey_clip, &defaults.hotkey_clip),
        lang: pick(&current.lang, &old.lang, &defaults.lang),
        line_display: pick(
            &current.line_display,
            &old.line_display,
            &defaults.line_display,
        ),
        dock_opacity: if current.dock_opacity == defaults.dock_opacity {
            old.dock_opacity
        } else {
            current.dock_opacity
        },
        font_family: pick(&current.font_family, &old.font_family, &defaults.font_family),
        font_scale: if current.font_scale == defaults.font_scale { old.font_scale } else { current.font_scale },
        radius_scale: if current.radius_scale == defaults.radius_scale { old.radius_scale } else { current.radius_scale },
        // 本期新增的两个开关旧数据里没有，一律用当前（= 默认）值。
        wind_gusts: current.wind_gusts,
        reduced_motion: current.reduced_motion,
        // 夹子款式同理：旧 settings.json 没这个键，按当前值（默认木夹）走。
        clip_style: if current.clip_style == defaults.clip_style {
            old.clip_style.clone()
        } else {
            current.clip_style.clone()
        },
        // 图片压缩档位是本轮新增，旧数据没有，按当前值（默认无损）走。
        image_compress: pick(
            &current.image_compress,
            &old.image_compress,
            &defaults.image_compress,
        ),
        // 启动时自动检测旧版：旧数据没有这个键，按当前值（默认开）走。
        detect_legacy: if current.detect_legacy == defaults.detect_legacy {
            old.detect_legacy
        } else {
            current.detect_legacy
        },
        // 旧版没有通知与音效偏好，不覆盖当前设置。
        ..current.clone()
    }
}

/// 两个设置是否完全相同（避免无意义写盘）。
fn same_settings(left: &Settings, right: &Settings) -> bool {
    left.theme == right.theme
        && left.accent == right.accent
        && left.scroll_mode == right.scroll_mode
        && left.retention_days == right.retention_days
        && left.hotkey_clip == right.hotkey_clip
        && left.lang == right.lang
        && left.line_display == right.line_display
        && left.font_family == right.font_family
        && left.font_scale == right.font_scale
        && left.radius_scale == right.radius_scale
        && left.wind_gusts == right.wind_gusts
        && left.reduced_motion == right.reduced_motion
        && left.clip_style == right.clip_style
        && left.image_compress == right.image_compress
        && left.max_items == right.max_items
}

/// 旧 id「毫秒-随机数」映射成新 u64：毫秒 × 1000 + 随机数取后三位。
///
/// 旧数据里监控目录生成的条目 id 带 `w` 前缀（如 `w1794825341195-1`），
/// 所以先剥掉非数字前缀；毫秒解析不出来时用记录时间兜底，避免一堆 id 压成同一个值。
fn map_id(old_id: &str, ts: i64) -> u64 {
    let trimmed = old_id.trim_start_matches(|c: char| !c.is_ascii_digit());
    let (millis, tail) = match trimmed.split_once('-') {
        Some(parts) => parts,
        None => (trimmed, "0"),
    };
    let millis: u64 = millis
        .parse()
        .ok()
        .filter(|value| *value > 0)
        .or_else(|| u64::try_from(ts).ok().filter(|value| *value > 0))
        .unwrap_or(0);
    let tail: u64 = tail.parse().unwrap_or(0);
    millis.saturating_mul(1000).saturating_add(tail % 1000)
}

/// 取一个没被占用的 id：撞号就顺延，保证每条旧卡片都能落地。
fn free_id(mut id: u64, used: &mut HashSet<u64>) -> u64 {
    while used.contains(&id) {
        id = id.saturating_add(1);
    }
    used.insert(id);
    id
}

/// 旧类型键映射到新类型：link / color 保留，code 归为文本。
fn map_kind(clip: &OldClip) -> Kind {
    let key = clip.vis.clone().unwrap_or_else(|| clip.kind.clone());
    match key.as_str() {
        "image" => Kind::Image,
        "file" => Kind::File,
        "link" => Kind::Link,
        "color" => Kind::Color,
        _ => Kind::Text,
    }
}

/// 把一条旧记录转换成新记录；图片拿不到时返回 None（计入跳过）。
fn convert_clip(
    db: &mut clip_store::db::Db,
    clip: &OldClip,
    old_data_dir: &Path,
    new_root: &Path,
    id: u64,
    report: &mut Report,
) -> Option<ClipItem> {
    let kind = map_kind(clip);
    let files: Vec<PathBuf> = clip
        .files
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect();
    // 文件卡优先用路径串做正文，老数据里 text 有时是单个目录。
    let text = match kind {
        Kind::Image => String::new(),
        Kind::File => {
            let joined = files
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            if joined.is_empty() {
                clip.text.clone().unwrap_or_default()
            } else {
                joined
            }
        }
        _ => clip.text.clone().unwrap_or_default(),
    };
    // 文本卡没正文就没有意义，直接跳过。
    if matches!(kind, Kind::Text | Kind::Link | Kind::Color) && text.trim().is_empty() {
        return None;
    }
    let (image_path, image_uid) = if kind == Kind::Image {
        let (path, uid) = import_image(db, clip, old_data_dir, new_root, id, report)?;
        (Some(path), uid)
    } else {
        (None, String::new())
    };
    let mut item = ClipItem::fresh(
        id,
        kind,
        text,
        image_path,
        files,
        if clip.ts > 0 { clip.ts } else { (id / 1000) as i64 },
        clip.src.clone().filter(|name| !name.trim().is_empty()),
        None,
    );
    item.image_uid = image_uid;
    item.pinned = clip.pinned;
    // 来源进维表：同一个程序只留一行，卡片只存代理键。
    if let Some(name) = item.source.clone() {
        item.source_app_id = db
            .source_app_upsert(&name, "")
            .unwrap_or(0);
    }
    Some(item)
}

/// 把旧图片复制/解码到新 images 目录，返回新路径。
fn import_image(
    db: &mut clip_store::db::Db,
    clip: &OldClip,
    old_data_dir: &Path,
    new_root: &Path,
    _id: u64,
    report: &mut Report,
) -> Option<(PathBuf, String)> {
    // 候选顺序：path 字段 → images/<旧 id>.png → thumb 里的 base64。
    let mut sources: Vec<PathBuf> = Vec::new();
    if let Some(path) = clip.path.as_deref() {
        let path = PathBuf::from(path);
        sources.push(if path.is_absolute() {
            path
        } else {
            old_data_dir.join(path)
        });
    }
    sources.push(old_data_dir.join("images").join(format!("{}.png", clip.id)));
    let root = new_root;
    for source in sources {
        if !source.is_file() {
            continue;
        }
        if let Some(registered) = import_asset_file(db, &root, &source) {
            report.images_copied += 1;
            return Some(registered);
        }
    }
    if let Some(bytes) = clip.thumb.as_deref().and_then(decode_data_uri) {
        let (width, height) = image::load_from_memory(&bytes)
            .map(|image| (image.width(), image.height()))
            .unwrap_or((0, 0));
        if let Some(asset) = clip_store::db::with(|db| {
            db.store_asset(
                &root,
                clip_store::db::asset::NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: &bytes,
                    width,
                    height,
                    ext: "png",
                    // 迁移不在这里解码，档位留空：交给后台重压任务按当前档位处理。
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
        })
        .flatten()
        {
            report.images_copied += 1;
            let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
            return Some((path, asset.uid));
        }
    }
    None
}

/// 读文件 → 按内容指纹登记成资源，返回 (新绝对路径, uid)。
fn import_asset_file(
    db: &mut clip_store::db::Db,
    root: &Path,
    source: &Path,
) -> Option<(PathBuf, String)> {
    let bytes = std::fs::read(source).ok()?;
    let (width, height) = image::image_dimensions(source).unwrap_or((0, 0));
    let asset = db.store_asset(
        root,
        clip_store::db::asset::NewAsset {
            kind: AssetKind::Image,
            bucket: "data/images",
            bytes: &bytes,
            width,
            height,
            ext: "png",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "",
        },
    )?;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    Some((path, asset.uid))
}

/// 解码 data:image/png;base64,… 形式的缩略图。
fn decode_data_uri(thumb: &str) -> Option<Vec<u8>> {
    let payload = thumb.split_once("base64,")?.1;
    decode_base64(payload)
}

/// 极简 base64 解码（只处理标准字母表与 '=' 填充，不引入额外依赖）。
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    let mut output = Vec::with_capacity(text.len() * 3 / 4);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(output)
}

/// 判断新列表里是否已有同类型同内容（跳过策略用）。
fn same_content(item: &ClipItem, clip: &OldClip) -> bool {
    let kind = map_kind(clip);
    // 图片按 id 去重即可，不再逐像素比较。
    if kind == Kind::Image || item.kind != kind {
        return false;
    }
    // 卡片在内存里只有摘要（160 字、换行压成空格），所以比全文指纹。
    // 库里的 content_hash 是按全文算的，正好能对齐。
    let text = if kind == Kind::File {
        let joined = clip.files.clone().unwrap_or_default().join("\n");
        if joined.is_empty() {
            clip.text.clone().unwrap_or_default()
        } else {
            joined
        }
    } else {
        clip.text.clone().unwrap_or_default()
    };
    item.content_hash != 0 && item.content_hash == content_hash(item.kind, &text)
}

/// 读取旧配置；文件不存在或损坏时返回 None。
fn read_old_settings(root: &Path) -> Option<OldSettings> {
    let text = std::fs::read_to_string(root.join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// 读取旧数据；文件不存在或损坏时返回空数据。
fn read_old_data(data_dir: &Path) -> OldData {
    read_old_data_file(&data_dir.join("data.json"))
}

/// 读取指定的 `data.json`（用户在提示窗里自己选的那份也走这里）。
///
/// 顶层键是 `clips`，不是 `items`；旧版每条的 id 是「毫秒-随机数」字符串，
/// 所以要解成 `OldData` 这份形状，不能直接解成 `ClipItem`。
fn read_old_data_file(file: &Path) -> OldData {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<OldData>(&text).ok())
        .unwrap_or_default()
}

/// 读取新目录的 settings.json。
fn read_settings(root: &Path) -> Option<Settings> {
    let text = std::fs::read_to_string(root.join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// 读取新目录的 data.json。
/// 从临时目录的库读回卡片（只给单测用）。
#[cfg(test)]
fn read_items(root: &Path) -> Vec<ClipItem> {
    let Ok(db) = clip_store::db::Db::open_at(&root.join("clipline.sqlite3")) else {
        return Vec::new();
    };
    db.load_items_in(root)
}

/// 写入指定目录的 settings.json。
fn write_settings(root: &Path, settings: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|err| format!("创建数据目录失败：{err}"))?;
    let text =
        serde_json::to_string_pretty(settings).map_err(|err| format!("序列化设置失败：{err}"))?;
    std::fs::write(root.join("settings.json"), text).map_err(|err| format!("写入设置失败：{err}"))
}

/// 写入指定目录的 data.json。
/// 目录里是否有任何文件。
fn has_files(directory: &Path) -> bool {
    directory
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

/// 目录里的文件数量（不递归）。
fn count_files(directory: &Path) -> usize {
    directory
        .read_dir()
        .map(|entries| entries.filter_map(|entry| entry.ok()).count())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 创建独立的临时目录，避免测试互相影响。
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clipline-migrate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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

    /// base64 解码：容错换行与填充。
    #[test]
    fn decodes_base64_thumb() {
        let bytes = decode_data_uri("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }
}
