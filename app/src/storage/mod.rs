//! 本地数据：目录、设置与基础的读写。
//!
//! 便携版：数据跟着 exe 走。根目录是 `<exe 所在目录>\ClipLineData`，
//! 解析顺序 `CLIPLINE_DATA_DIR` 环境变量 → exe 同级 → `%LOCALAPPDATA%` → 临时目录，
//! 一级写不进去就退下一级（只读盘/Program Files 里也不能打不开程序）。
//! 详细布局见 docs/STORAGE_SQLITE.md §2。

pub mod compress;
pub mod db;
pub mod model;
pub mod repack;
pub mod timefmt;

use std::path::{Path, PathBuf};
use std::sync::{atomic, OnceLock};

use serde::{Deserialize, Serialize};

/// 应用设置（当前只含 M1 需要的字段，后续按需扩展）。
/// 新字段必须带默认值，保证旧文件能读。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 主题键名（pink / soft / silver / linen / porcelain / graphite）。
    pub theme: String,
    /// 强调色键名（本期先保留键位，默认跟随主题）。
    pub accent: String,
    /// 滚动方式：pages 或 smooth（P-02 默认 smooth）。
    pub scroll_mode: String,
    /// 剪贴板卡片保留天数。
    pub retention_days: u32,
    /// 卡片上限（超出后按时间从旧到新淘汰，收藏卡永不淘汰）。
    #[serde(default = "default_max_items")]
    pub max_items: u32,
    /// 是否显示来源信息（默认开）。关掉 = 不采集来源/图标、卡片不画徽标；
    /// 历史卡片已有的来源保留不删（清了就是丢数据）。
    #[serde(default = "default_show_source")]
    pub show_source: bool,
    /// 卡片上怎么表示分类：band（顶部色带，默认）/ label（牛皮标签）/ tint（整纸淡染）。
    #[serde(default = "default_category_card_style")]
    pub category_card_style: String,
    /// 备注常驻展示：strip（纸底便签，默认）/ bookmark（左上书签）/ edge（右缘页签；
    /// 旧值 topbar 已下线，读到时按 edge 算）。
    #[serde(default = "default_note_card_style")]
    pub note_card_style: String,
    /// 备注输入：paper（便签纸 420×300，默认）/ receipt（小票 320 宽）。    #[serde(default = "default_note_editor")]
    pub note_editor: String,
    /// 呼出快捷键。
    pub hotkey_clip: String,
    /// 界面语言：auto / zh / en。
    pub lang: String,
    /// 晾衣绳出现在：cursor（跟随鼠标）/ top（主屏顶部）。
    pub line_display: String,
    /// 底部胶囊 + 设置按钮的透明度（百分比，60–100）。
    pub dock_opacity: u8,
    /// 字体族：system / pingfang / sourcehan / mono。
    pub font_family: String,
    /// 晾衣绳文字整体缩放（百分比，90–130）。
    pub font_scale: u8,
    /// 圆角整体缩放（百分比，50–200）。
    pub radius_scale: u8,
    /// 偶发阵风：平滑滚动时偶尔来一次更大的摆动（默认关）。
    pub wind_gusts: bool,
    /// 减少动效：不做横向摆动，只保留卡片轻微抬起（默认为关）。
    pub reduced_motion: bool,
    /// 卡片夹款式：wood / binder / plastic / leather / paperclip（默认木夹）。
    /// 老 settings.json 没这个键时必须回落木夹，所以单给一个函数做默认值。
    #[serde(default = "default_clip_style")]
    pub clip_style: String,
    /// 图片入库压缩档位：lossless（默认）/ high（q90）/ small（q80）。
    #[serde(default = "default_image_compress")]
    pub image_compress: String,
}

/// `clip_style` 的默认值：木夹（与设计稿定稿一致）。
fn default_clip_style() -> String {
    "wood".to_string()
}

/// 卡片上限的默认值与允许区间：1w 是拍板值，下限防止手滑设成 0 把历史全删。
pub const MAX_ITEMS_DEFAULT: u32 = 10_000;
/// 卡片上限下限。
pub const MAX_ITEMS_MIN: u32 = 1_000;
/// 卡片上限上限。
pub const MAX_ITEMS_MAX: u32 = 200_000;

/// `max_items` 的默认值：1w 条。
fn default_max_items() -> u32 {
    MAX_ITEMS_DEFAULT
}

/// `show_source` 的默认值：开（老 settings.json 没这个键也要能看见徽标）。
fn default_show_source() -> bool {
    true
}

/// 分类标记默认「顶部色带」。
fn default_category_card_style() -> String {
    "band".to_string()
}

/// 图片压缩档位默认「无损」（不动作质，谁要同步谁自己改）。
fn default_image_compress() -> String {
    "lossless".to_string()
}

/// 备注常驻展示默认「纸底便签」。
fn default_note_card_style() -> String {
    "strip".to_string()
}

/// 备注输入默认「便签纸」。
fn default_note_editor() -> String {
    "paper".to_string()
}

impl Settings {
    /// 卡片上限（钳到合法区间，坏值一律按默认处理）。
    pub fn max_items(&self) -> usize {
        self.max_items.clamp(MAX_ITEMS_MIN, MAX_ITEMS_MAX) as usize
    }
}

impl Default for Settings {
    /// 默认值：粉色主题、平滑滚动、保留 30 天、1w 条上限、Ctrl+Alt+F9 呼出。
    fn default() -> Self {
        Self {
            theme: "pink".to_string(),
            accent: "theme".to_string(),
            scroll_mode: "smooth".to_string(),
            retention_days: 30,
            max_items: default_max_items(),
            show_source: default_show_source(),
            category_card_style: default_category_card_style(),
            note_card_style: default_note_card_style(),
            note_editor: default_note_editor(),
            hotkey_clip: "Ctrl+Alt+F9".to_string(),
            lang: "auto".to_string(),
            line_display: "cursor".to_string(),
            dock_opacity: 85,
            font_family: "system".to_string(),
            font_scale: 100,
            radius_scale: 100,
            wind_gusts: false,
            reduced_motion: false,
            clip_style: default_clip_style(),
            image_compress: default_image_compress(),
        }
    }
}

/// 采购侧开关的进程内副本：剪贴板事件每秒可能来几次，不能每次都读 settings.json。
static SHOW_SOURCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 当前是否要采集来源信息（内存副本，读写设置时同步刷新）。
pub fn show_source() -> bool {
    SHOW_SOURCE.load(std::sync::atomic::Ordering::Relaxed)
}

/// 把设置里的开关同步到内存副本。
fn cache_show_source(settings: &Settings) {
    SHOW_SOURCE.store(settings.show_source, std::sync::atomic::Ordering::Relaxed);
}

/// 采购侧开关的进程内副本跟着设置走；图片压缩档位也一样（剪贴板线程每张图都要读）。
static IMAGE_COMPRESS: OnceLock<atomic::AtomicU8> = OnceLock::new();

/// 当前压缩档位（内存副本，读写设置时同步刷新）。
pub fn image_compress() -> compress::Tier {
    let slot = IMAGE_COMPRESS.get_or_init(|| atomic::AtomicU8::new(0));
    compress::Tier::from_index(slot.load(atomic::Ordering::Relaxed))
}

/// 单测里钉死档位（默认进程内副本，不读 settings.json）。
#[cfg(test)]
pub fn set_image_compress_for_test(tier: compress::Tier) {
    let slot = IMAGE_COMPRESS.get_or_init(|| atomic::AtomicU8::new(0));
    slot.store(tier.index(), atomic::Ordering::Relaxed);
}

/// 把档位同步到内存副本。
fn cache_image_compress(settings: &Settings) {
    let slot = IMAGE_COMPRESS.get_or_init(|| atomic::AtomicU8::new(0));
    slot.store(
        compress::Tier::from_key(&settings.image_compress).index(),
        atomic::Ordering::Relaxed,
    );
}
/// 进程内缓存的数据根目录（只会探测一次，避免每次取路径都碰磁盘）。
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 数据根目录：便携版是 exe 同级的 `ClipLineData`。
pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve_data_dir).clone()
}

/// 解析数据根目录：环境变量优先，其次按 §2 的候选顺序找一个能写的。
fn resolve_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("CLIPLINE_DATA_DIR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(custom);
        if let Err(err) = std::fs::create_dir_all(&path) {
            eprintln!("CLIPLINE_DATA_DIR 建不出来（{err}）：{}", path.display());
        }
        return path;
    }
    // 候选：exe 同级 → %LOCALAPPDATA% → 临时目录（最后一级基本一定能写）。
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("ClipLineData"))),
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("ClipLineData")),
        Some(std::env::temp_dir().join("ClipLineData")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if writable_for_data(&candidate) {
            return candidate;
        }
        eprintln!("数据目录不可写，改用下一处：{}", candidate.display());
    }
    std::env::temp_dir()
}

/// 目录能不能真的用：建得出来 + 写一个探针文件再删掉。
///
/// 只看 `create_dir_all` 不够：U 盘写保护、只读共享目录都可能「建成功但写失败」。
fn writable_for_data(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    match std::fs::write(&probe, b"1") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 数据库文件：`<数据目录>/clipline.sqlite3`。
pub fn db_path() -> PathBuf {
    data_dir().join("clipline.sqlite3")
}

/// 设置文件：`<数据目录>/settings.json`。
pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// 图片目录：`<数据目录>/data/images`（原图 `images/<xx>/`、缩略图 `images/thumb/`）。
pub fn images_dir() -> PathBuf {
    data_dir().join("data").join("images")
}

/// 来源应用图标目录：`<数据目录>/data/icons`。
pub fn icons_dir() -> PathBuf {
    data_dir().join("data").join("icons")
}

/// 日志目录：`<数据目录>/log`。
pub fn log_dir() -> PathBuf {
    data_dir().join("log")
}

/// 把数据目录骨架建出来（幂等，启动时调一次）。
pub fn prepare_dirs() -> Result<(), String> {
    for dir in [data_dir(), images_dir(), icons_dir(), log_dir()] {
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败（{}）：{e}", dir.display()))?;
    }
    Ok(())
}

/// 读取设置；文件不存在、内容损坏或字段缺失时回落到默认值并返回提示。
pub fn load_settings() -> (Settings, Option<String>) {
    let path = settings_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(settings) => {
                cache_show_source(&settings);
                cache_image_compress(&settings);
                (settings, None)
            }
            Err(err) => (Settings::default(), Some(format!("settings.json 解析失败：{err}"))),
        },
        Err(_) => (Settings::default(), None),
    }
}

/// 保存设置；目录不存在时先创建，写入失败返回错误文本。
pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| format!("序列化设置失败：{e}"))?;
    let result = std::fs::write(settings_path(), text).map_err(|e| format!("写入 settings.json 失败：{e}"));
    if result.is_ok() {
        cache_show_source(settings);
        cache_image_compress(settings);
    }
    result
}

#[cfg(test)]
mod storage_tests {
    use super::*;

    /// 可写目录能通过探针、不可写路径（父级是文件）被判为不可用。
    #[test]
    fn writable_probe_rejects_unwritable_path() {
        let dir = std::env::temp_dir().join(format!("clipline-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(writable_for_data(&dir), "临时目录应可写");
        assert!(!dir.join(".write-probe").exists(), "探针文件要删掉");

        // 让「目录」的父级是一个文件，create_dir_all 必然失败。
        let blocker = std::env::temp_dir().join(format!("clipline-blocker-{}", std::process::id()));
        std::fs::write(&blocker, b"x").unwrap();
        assert!(!writable_for_data(&blocker.join("ClipLineData")));
        let _ = std::fs::remove_file(&blocker);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上限钳制：太小抬到下限、太大压到上限、正常值原样。
    #[test]
    fn max_items_is_clamped() {
        let mut settings = Settings::default();
        assert_eq!(settings.max_items(), 10_000);
        settings.max_items = 0;
        assert_eq!(settings.max_items(), MAX_ITEMS_MIN as usize);
        settings.max_items = 999_999;
        assert_eq!(settings.max_items(), MAX_ITEMS_MAX as usize);
        settings.max_items = 20_000;
        assert_eq!(settings.max_items(), 20_000);
    }

    /// 老 settings.json（没有 max_items 键）要回落 1w。
    #[test]
    fn old_settings_fall_back_to_default_max_items() {
        let json = r#"{"theme":"soft","accent":"theme","scroll_mode":"smooth","retention_days":90,"hotkey_clip":"Alt+V"}"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.max_items, 10_000);
        assert_eq!(settings.retention_days, 90);
    }

    /// 子目录布局：图片与图标都在 data/ 下面，日志单独一层。
    #[test]
    fn layout_is_flattened_under_data() {
        // 只验证拼接规则，不碰真实数据目录。
        let root = Path::new("X:\\ClipLineData");
        assert_eq!(root.join("data").join("images"), root.join("data\\images"));
        assert!(root.join("data").join("icons").ends_with("data\\icons"));
        assert!(root.join("log").ends_with("log"));
    }
}
