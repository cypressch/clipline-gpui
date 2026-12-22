use std::collections::HashSet;
use std::path::{Path, PathBuf};

use clip_core::model::{ClipItem, Kind, content_hash};
use clip_store::settings::Settings;
use serde::Deserialize;

use super::Report;
use super::fs::import_image;

/// 旧版 settings.json 里迁移用得上的字段（其余字段本期不做，直接忽略）。
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct OldSettings {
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
    pub(super) data_dir: Option<String>,
    /// 界面语言。
    lang: Option<String>,
    /// 晾衣绳出现位置。
    line_display: Option<String>,
}

/// 旧版一条剪贴板记录。
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct OldClip {
    /// 旧 id，格式为「毫秒-随机数」。
    pub(super) id: String,
    /// 类型键（text / image / file …）。
    kind: String,
    /// 显示类型（旧版优先用它，可能是 link / color / code）。
    vis: Option<String>,
    /// 文本内容；图片卡为 null。
    text: Option<String>,
    /// 图片缩略图（data:image/png;base64,…）。
    pub(super) thumb: Option<String>,
    /// 图片相对路径。
    pub(super) path: Option<String>,
    /// 文件卡路径列表。
    files: Option<Vec<String>>,
    /// 来源应用名。
    src: Option<String>,
    /// 记录时间（Unix 毫秒）。
    pub(super) ts: i64,
    /// 是否收藏。
    pinned: bool,
}

/// 旧版 data.json 的顶层结构。
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct OldData {
    /// 剪贴板记录。
    pub(super) clips: Vec<OldClip>,
}

/// 把旧设置映射到新设置结构：只认新结构里有的字段，其它忽略。
pub(super) fn map_old_settings(old: &OldSettings) -> Settings {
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
pub(super) fn merge_settings(current: &Settings, old: &Settings) -> Settings {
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
        action_hotkeys: current.action_hotkeys.clone(),
        clipboard_listening: current.clipboard_listening,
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
pub(super) fn same_settings(left: &Settings, right: &Settings) -> bool {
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
pub(super) fn map_id(old_id: &str, ts: i64) -> u64 {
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
pub(super) fn free_id(mut id: u64, used: &mut HashSet<u64>) -> u64 {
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
pub(super) fn convert_clip(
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

/// 判断新列表里是否已有同类型同内容（跳过策略用）。
pub(super) fn same_content(item: &ClipItem, clip: &OldClip) -> bool {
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
