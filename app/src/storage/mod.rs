//! 本地数据：目录、设置与基础的读写。
//!
//! 便携版：数据跟着 exe 走。根目录是 `<exe 所在目录>\ClipLineData`，
//! 解析顺序 `CLIPLINE_DATA_DIR` 环境变量 → exe 同级 → `%LOCALAPPDATA%` → 临时目录，
//! 一级写不进去就退下一级（只读盘/Program Files 里也不能打不开程序）。
//! 详细布局见 docs/STORAGE_SQLITE.md §2。

pub mod compress;
pub mod db;
pub mod maintenance;
pub mod model;
pub mod repack;
pub(crate) mod sync_activity;
mod sync_batch;
mod sync_cache;
mod sync_crypto;
mod sync_dav;
mod sync_files;
mod sync_lan;
pub(crate) mod sync_lan_service;
mod sync_object;
mod sync_secret;
mod sync_settings;
pub(crate) mod sync_worker;
pub mod timefmt;

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, atomic};

use serde::{Deserialize, Serialize};

/// 本机同步偏好；账号、口令与密钥不放在 `settings.json`。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    pub device_name: String,
    pub lan_enabled: bool,
    pub lan_auto_sync: bool,
    pub lan_port: u16,
    pub lan_discovery: bool,
    pub webdav_available: bool,
    /// 已开启 WebDAV 时，是否自动轮询。
    pub webdav_enabled: bool,
    pub chunk_kib: u16,
    pub sync_allowed_settings: bool,
    pub publish_attachments: bool,
    pub publish_notes_categories: bool,
    pub publish_pins_favorites: bool,
    pub publish_source: bool,
    pub publish_source_icons: bool,
}

/// 旧档位用于读取已有云端对象，以及保持 LAN 和日志协议不变。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncChunkSize {
    Mb8,
    Mb20,
    Mb50,
    Kib(u16),
}

impl SyncChunkSize {
    pub const KIB_PER_MIB: u16 = 1024;
    pub const DAV_MIB: std::ops::RangeInclusive<u16> = 1..=32;

    pub fn dav_mib(kib: u16) -> u16 {
        kib.div_ceil(Self::KIB_PER_MIB)
            .clamp(*Self::DAV_MIB.start(), *Self::DAV_MIB.end())
    }

    pub(super) fn from_layout_kib(kib: u16) -> Option<Self> {
        let mib = kib / Self::KIB_PER_MIB;
        ((8..=Self::KIB_PER_MIB).contains(&kib)
            || (Self::DAV_MIB.contains(&mib) && kib.is_multiple_of(Self::KIB_PER_MIB)))
        .then_some(Self::Kib(kib))
    }

    pub fn custom(kib: u16) -> Self {
        Self::Kib(Self::dav_mib(kib) * Self::KIB_PER_MIB)
    }

    pub fn wire_bytes(self) -> usize {
        match self {
            Self::Mb8 => 8_000_000,
            Self::Mb20 => 20_000_000,
            Self::Mb50 => 50_000_000,
            Self::Kib(kib) => usize::from(kib) * 1024,
        }
    }

    pub fn layout(self) -> String {
        match self {
            Self::Kib(kib) => format!("k{kib}"),
            _ => (self.wire_bytes() / 1_000_000).to_string(),
        }
    }
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            lan_enabled: false,
            lan_auto_sync: false,
            lan_port: 47821,
            lan_discovery: true,
            // 保留旧版手动收发和登记入口；自动轮询仍默认关闭。
            webdav_available: true,
            webdav_enabled: false,
            chunk_kib: SyncChunkSize::KIB_PER_MIB,
            sync_allowed_settings: true,
            publish_attachments: true,
            publish_notes_categories: true,
            publish_pins_favorites: true,
            publish_source: false,
            publish_source_icons: false,
        }
    }
}

/// 应用设置。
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
    #[serde(default)]
    pub copy_to_front: bool,
    #[serde(default)]
    pub copy_jump: bool,
    /// 剪贴板卡片保留天数（0 = 不限制）。
    pub retention_days: u32,
    /// 卡片上限（超出后按时间从旧到新淘汰，收藏卡永不淘汰；0 = 不限制）。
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
    /// 置顶区上一次明确选择的状态；旧配置默认展开。
    #[serde(default)]
    pub top_collapsed: bool,
    #[serde(default)]
    pub update_check: crate::platform::update::Frequency,
    #[serde(default)]
    pub update_last_check: u64,
    #[serde(default)]
    pub update_skipped: String,
    /// 呼出快捷键。
    pub hotkey_clip: String,
    #[serde(default = "quick_enabled")]
    pub quick_paste: bool,
    #[serde(default = "quick_mode")]
    pub quick_paste_mode: String,
    #[serde(default = "quick_mods")]
    pub quick_mods: u8,
    #[serde(default = "quick_keys")]
    pub quick_keys: [String; 9],
    /// 界面语言：auto / zh / en。
    pub lang: String,
    /// 晾衣绳出现在：cursor（跟随鼠标）/ top（主屏顶部）。
    pub line_display: String,
    /// 60 / 90 / 120 FPS；0 跟随当前屏幕刷新率。
    pub animation_fps: u16,
    #[serde(default = "crate::line::scale::default_percent")]
    pub card_scale: u8,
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
    /// 启动时自动检测旧版数据（默认开）。关掉就不再弹迁移窗，只在数据管理页留手动入口。
    #[serde(default = "default_detect_legacy")]
    pub detect_legacy: bool,
    /// 通知总闸同时控制票和音效；单项偏好不随总闸重置。
    pub notify_enabled: bool,
    pub notify_position: String,
    pub notify_duration_ms: u32,
    pub notify_startup: bool,
    pub notify_copy_preview: bool,
    pub notify_status: bool,
    pub notify_result: bool,
    pub notify_error: bool,
    pub sound_startup: bool,
    pub sound_copy: bool,
    pub sound_copy_volume: u8,
    pub sound_paste: bool,
    pub sound_paste_volume: u8,
    pub sound_startup_file: String,
    pub sound_copy_file: String,
    pub sound_paste_file: String,
    pub sync: SyncSettings,
}

/// `clip_style` 的默认值：木夹（与设计稿定稿一致）。
fn default_clip_style() -> String {
    "wood".to_string()
}

/// 卡片上限的默认值：`0` = 不限制（早期版本默认 1w 条，现在默认谁都不删）。
///
/// 下限只管「非零值」：`0` 是「不限制」，不参与钳制，否则「不限制」会被抬成 100。
pub const MAX_ITEMS_DEFAULT: u32 = 0;
pub const MAX_ITEMS_MIN: u32 = 100;
pub const MAX_ITEMS_MAX: u32 = 200_000;

/// `max_items` 的默认值：0 = 不限制。
fn default_max_items() -> u32 {
    MAX_ITEMS_DEFAULT
}

/// `detect_legacy` 的默认值：开。
fn default_detect_legacy() -> bool {
    true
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

impl Settings {
    /// 卡片上限：`0` 表示不限制，返回 `None`；非零值钳到合法区间。
    pub fn max_items(&self) -> Option<usize> {
        if self.max_items == 0 {
            None
        } else {
            Some(self.max_items.clamp(MAX_ITEMS_MIN, MAX_ITEMS_MAX) as usize)
        }
    }
}

fn quick_enabled() -> bool {
    true
}
fn quick_mode() -> String {
    "uniform".into()
}
fn quick_mods() -> u8 {
    3
}
fn quick_keys() -> [String; 9] {
    std::array::from_fn(|i| format!("Ctrl+Alt+{}", i + 1))
}

impl Settings {
    pub fn quick_bindings(&self) -> [String; 9] {
        if self.quick_paste_mode == "custom" {
            return self.quick_keys.clone();
        }
        let mods = (self.quick_mods & 7).max(1);
        let prefix: String = [(1, "Ctrl+"), (2, "Alt+"), (4, "Shift+")]
            .into_iter()
            .filter_map(|(bit, name)| (mods & bit != 0).then_some(name))
            .collect();
        std::array::from_fn(|i| format!("{prefix}{}", i + 1))
    }
}

impl Default for Settings {
    /// 默认值：粉色主题、平滑滚动、保留 30 天、条数不限制、Ctrl+Alt+F9 呼出。
    fn default() -> Self {
        Self {
            sync: SyncSettings::default(),
            theme: "pink".to_string(),
            accent: "theme".to_string(),
            scroll_mode: "smooth".to_string(),
            copy_to_front: false,
            copy_jump: false,
            retention_days: 30,
            max_items: default_max_items(),
            show_source: default_show_source(),
            category_card_style: default_category_card_style(),
            note_card_style: default_note_card_style(),
            top_collapsed: false,
            update_check: Default::default(),
            update_last_check: 0,
            update_skipped: String::new(),
            hotkey_clip: "Ctrl+Alt+F9".to_string(),
            quick_paste: quick_enabled(),
            quick_paste_mode: quick_mode(),
            quick_mods: quick_mods(),
            quick_keys: quick_keys(),
            lang: "auto".to_string(),
            line_display: "cursor".to_string(),
            animation_fps: crate::motion::DEFAULT_FPS,
            card_scale: crate::line::scale::default_percent(),
            dock_opacity: 85,
            font_family: "system".to_string(),
            font_scale: 100,
            radius_scale: 100,
            wind_gusts: false,
            reduced_motion: false,
            clip_style: default_clip_style(),
            image_compress: default_image_compress(),
            detect_legacy: default_detect_legacy(),
            notify_enabled: true,
            notify_position: "top-right".into(),
            notify_duration_ms: 3000,
            notify_startup: true,
            notify_copy_preview: true,
            notify_status: true,
            notify_result: true,
            notify_error: true,
            sound_startup: false,
            sound_copy: false,
            sound_copy_volume: 60,
            sound_paste: false,
            sound_paste_volume: 60,
            sound_startup_file: String::new(),
            sound_copy_file: String::new(),
            sound_paste_file: String::new(),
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

/// 解析数据根目录：环境变量优先，其次用户指定的目录（指针文件），再按 §2 的候选顺序找一个能写的。
fn resolve_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("CLIPLINE_DATA_DIR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(custom);
        if let Err(err) = std::fs::create_dir_all(&path) {
            eprintln!("CLIPLINE_DATA_DIR 建不出来（{err}）：{}", path.display());
        }
        return path;
    }
    // 用户在「数据管理」里搬过数据目录：按指针走，搬走的盘不在了就继续往下找。
    if let Some(moved) = read_data_dir_pointer() {
        if writable_for_data(&moved) {
            return moved;
        }
        eprintln!("指定的数据目录不可用，改用下一处：{}", moved.display());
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

/// 数据目录指针文件：记「用户把数据搬到哪了」。
///
/// 不能放在数据目录里（那样等于写在要搬的东西里面），所以固定放 `%LOCALAPPDATA%\ClipLine\`。
/// 没有 LOCALAPPDATA 时退 `%APPDATA%`，再退 exe 同级。
pub fn data_dir_pointer_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(PathBuf::from))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("ClipLine").join("data-dir.txt")
}

/// 读指针文件；没写过、空文件或读不出来都算「没指定」。
fn read_data_dir_pointer() -> Option<PathBuf> {
    let text = std::fs::read_to_string(data_dir_pointer_path()).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

/// 写指针文件：下次启动就按这个目录找数据。
pub fn write_data_dir_pointer(dir: &Path) -> Result<(), String> {
    let path = data_dir_pointer_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建指针目录失败：{e}"))?;
    }
    std::fs::write(&path, dir.display().to_string()).map_err(|e| format!("写数据目录指针失败：{e}"))
}

/// 清掉指针文件：数据目录回到默认探测顺序。
#[allow(dead_code)]
pub fn clear_data_dir_pointer() {
    let _ = std::fs::remove_file(data_dir_pointer_path());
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
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建目录失败（{}）：{e}", dir.display()))?;
    }
    Ok(())
}

/// 读取设置；文件不存在、内容损坏或字段缺失时回落到默认值并返回提示。
pub fn load_settings() -> (Settings, Option<String>) {
    read_settings_file()
}

fn read_settings_file() -> (Settings, Option<String>) {
    match std::fs::read_to_string(settings_path()) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(settings) => {
                cache_show_source(&settings);
                cache_image_compress(&settings);
                (settings, None)
            }
            Err(err) => (
                Settings::default(),
                Some(format!("settings.json 解析失败：{err}")),
            ),
        },
        Err(_) => (Settings::default(), None),
    }
}

/// 启动时才应用对端设置，避免在编辑设置或注册热键中途换值。
pub fn load_startup_settings() -> (Settings, Option<String>) {
    db::with(|db| {
        let (mut settings, warning) = read_settings_file();
        if warning.is_some() {
            return (settings, warning);
        }
        if let Err(err) = db
            .set_attachment_scope(settings.sync.publish_attachments)
            .and_then(|()| db.set_notes_scope(settings.sync.publish_notes_categories))
            .and_then(|()| db.set_pins_scope(settings.sync.publish_pins_favorites))
            .and_then(|()| db.set_source_scope(&settings.sync))
        {
            return (settings, Some(format!("读取同步范围失败：{err}")));
        }
        let before = settings.clone();
        if !settings.sync.sync_allowed_settings {
            return (settings, None);
        }
        if let Err(err) = db.overlay_sync_settings(&mut settings) {
            return (before, Some(format!("读取同步设置失败：{err}")));
        }
        if sync_settings::Setting::snapshot(&before) != sync_settings::Setting::snapshot(&settings)
            && let Err(err) = write_settings_file(&settings)
        {
            return (before, Some(err));
        }
        (settings, None)
    })
    .unwrap_or_else(read_settings_file)
}

fn write_settings_file(settings: &Settings) -> Result<(), String> {
    use std::io::Write;
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let text = serde_json::to_vec_pretty(settings).map_err(|e| format!("序列化设置失败：{e}"))?;
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(|e| format!("创建设置临时文件失败：{e}"))?;
    temp.write_all(&text)
        .map_err(|e| format!("写入设置临时文件失败：{e}"))?;
    temp.persist(settings_path())
        .map_err(|e| format!("替换 settings.json 失败：{e}"))?;
    Ok(())
}

/// 只记录相对本机已生效设置改动的字段，不把尚待重启的对端值回写成新版本。
pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let result = db::with(|db| {
        let (before, _) = read_settings_file();
        if before.sync.sync_allowed_settings != settings.sync.sync_allowed_settings {
            db.mark_settings_scope_boundary()
                .map_err(|e| format!("保存同步范围失败：{e}"))?;
        }
        db.journal_settings(&before, settings, false)
            .map_err(|e| format!("记录同步设置失败：{e}"))?;
        if before.sync.publish_attachments != settings.sync.publish_attachments
            || before.sync.publish_notes_categories != settings.sync.publish_notes_categories
            || before.sync.publish_pins_favorites != settings.sync.publish_pins_favorites
            || before.sync.publish_source != settings.sync.publish_source
            || before.sync.publish_source_icons != settings.sync.publish_source_icons
        {
            db.save_publish_scope(&settings.sync, || write_settings_file(settings))
        } else {
            write_settings_file(settings)
        }
    })
    .unwrap_or_else(|| write_settings_file(settings));
    if result.is_ok() {
        cache_show_source(settings);
        cache_image_compress(settings);
        start_sync_workers(settings);
    }
    result
}

fn prepare_sync_journal(db: &mut db::Db) -> rusqlite::Result<()> {
    let (settings, warning) = read_settings_file();
    if warning.is_some() {
        // 无法确认范围时不启用或重建同步日志。
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.set_source_scope(&settings.sync)?;
    db.start_sync_journal()?;
    db.journal_settings(&Settings::default(), &settings, true)
}

pub fn start_sync_workers(settings: &Settings) {
    sync_lan_service::wake(
        settings.sync.lan_enabled,
        settings.sync.lan_port,
        settings.sync.lan_auto_sync,
    );
    let size = SyncChunkSize::custom(settings.sync.chunk_kib);
    sync_worker::wake(
        settings.sync.webdav_available,
        settings.sync.webdav_enabled,
        size,
    );
    sync_cache::wake(size);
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

    #[test]
    fn top_collapse_survives_settings_roundtrip() {
        let old: Settings = serde_json::from_str(r#"{"note_editor":"receipt"}"#).unwrap();
        assert!(!old.top_collapsed);
        let saved = Settings {
            top_collapsed: true,
            ..old
        };
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("note_editor"));
        assert!(
            serde_json::from_str::<Settings>(&json)
                .unwrap()
                .top_collapsed
        );
    }

    /// 上限钳制：0 是不限制（也是默认值）、太小抬到下限、太大压到上限、正常值原样。
    #[test]
    fn max_items_is_clamped() {
        let mut settings = Settings::default();
        assert_eq!(settings.max_items(), None);
        settings.max_items = 0;
        assert_eq!(settings.max_items(), None);
        settings.max_items = 5;
        assert_eq!(settings.max_items(), Some(MAX_ITEMS_MIN as usize));
        settings.max_items = 999_999;
        assert_eq!(settings.max_items(), Some(MAX_ITEMS_MAX as usize));
        settings.max_items = 20_000;
        assert_eq!(settings.max_items(), Some(20_000));
    }

    /// 老 settings.json（没有 max_items 键）要回落默认值：不限制。
    #[test]
    fn old_settings_fall_back_to_default_max_items() {
        let json = r#"{"theme":"soft","accent":"theme","scroll_mode":"smooth","retention_days":90,"hotkey_clip":"Alt+V"}"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.max_items, 0);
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
