//! 设置格式、持久化及热路径的内存副本。

use crate::{
    compress,
    paths::{data_dir, settings_path},
};
use serde::{Deserialize, Serialize};
use std::sync::{OnceLock, atomic};

pub use clip_core::cadence::DEFAULT_FPS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frequency {
    #[default]
    Daily,
    #[serde(alias = "three")]
    Hourly,
    #[serde(alias = "weekly")]
    ThreeHours,
    Never,
}

impl Frequency {
    pub fn due(self, last: u64, now: u64) -> bool {
        let hours = match self {
            Self::Daily => 24,
            Self::Hourly => 1,
            Self::ThreeHours => 3,
            Self::Never => return false,
        };
        last == 0 || last > now || now - last >= hours * 3_600_000
    }
}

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
    /// 已开启 WebDAV 时，是否启用定时和变更后同步。
    pub webdav_enabled: bool,
    pub webdav_interval_minutes: u16,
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

    pub fn from_layout_kib(kib: u16) -> Option<Self> {
        let mib = kib / Self::KIB_PER_MIB;
        ((8..=Self::KIB_PER_MIB).contains(&kib)
            || (Self::DAV_MIB.contains(&mib) && kib.is_multiple_of(Self::KIB_PER_MIB)))
        .then_some(Self::Kib(kib))
    }

    /// 由旧同步计划记录的每块密文字节数还原档位，用于复用历史对象。
    pub fn from_wire_bytes(bytes: usize) -> Option<Self> {
        match bytes {
            8_000_000 => Some(Self::Mb8),
            20_000_000 => Some(Self::Mb20),
            50_000_000 => Some(Self::Mb50),
            _ if bytes % 1024 == 0 => {
                u16::try_from(bytes / 1024).ok().and_then(Self::from_layout_kib)
            }
            _ => None,
        }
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

impl SyncSettings {
    pub const WEBDAV_INTERVALS: [u16; 6] = [5, 10, 15, 30, 60, 120];

    pub fn webdav_interval(&self) -> u16 {
        if self.webdav_interval_minutes == 1 { return 5; }
        if Self::WEBDAV_INTERVALS.contains(&self.webdav_interval_minutes) {
            self.webdav_interval_minutes
        } else {
            Self::default().webdav_interval_minutes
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
            webdav_interval_minutes: 30,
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FloatingView {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub monitor_id: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreviewPosition {
    #[default]
    Center,
    Cursor,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub floating_view: Option<FloatingView>,
    pub preview_position: PreviewPosition,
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
    #[serde(default)]
    pub privacy: crate::privacy::Preferences,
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
    pub update_check: Frequency,
    #[serde(default)]
    pub update_last_check: u64,
    #[serde(default)]
    pub update_skipped: String,
    /// 呼出快捷键。
    pub hotkey_clip: String,
    #[serde(default)]
    pub action_hotkeys: ActionHotkeys,
    pub clipboard_listening: bool,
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
    /// 窗口布局属于本机偏好，旧配置默认横向。
    pub line_layout: clip_core::vertical::Layout,
    /// 60 / 90 / 120 FPS；0 跟随当前屏幕刷新率。
    pub animation_fps: u16,
    #[serde(default = "clip_core::scale::default_percent")]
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
    /// 收绳后多久销毁主窗并清理缓存；0 = 立即，单位分钟，默认 5。
    #[serde(default = "default_memory_saver_delay")]
    pub memory_saver_delay: u8,
    /// 晾衣绳左上角是否显示内存占用纸签（默认开）。
    #[serde(default = "default_show_memory_badge")]
    pub show_memory_badge: bool,
    /// 内存占用纸签刷新间隔（秒）：1 / 3 / 5 / 10，默认 3。
    #[serde(default = "default_memory_badge_refresh")]
    pub memory_badge_refresh: u8,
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

/// 最小化后节约内存的默认延迟：5 分钟。
fn default_memory_saver_delay() -> u8 {
    5
}

fn default_show_memory_badge() -> bool {
    true
}

fn default_memory_badge_refresh() -> u8 {
    3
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
    /// 收绳后延迟销毁主窗的分钟数；只认设置页提供的五档，旧值或异常值回落 5 分钟。
    pub fn memory_saver_delay_minutes(&self) -> u64 {
        match self.memory_saver_delay {
            0 | 1 | 5 | 10 | 30 => u64::from(self.memory_saver_delay),
            _ => 5,
        }
    }

    /// 内存占用纸签刷新间隔（秒），不支持的档位使用默认值。
    pub fn memory_badge_refresh_seconds(&self) -> u64 {
        match self.memory_badge_refresh {
            1 | 3 | 5 | 10 => u64::from(self.memory_badge_refresh),
            _ => u64::from(default_memory_badge_refresh()),
        }
    }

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

/// 呼出与绳窗操作，呼出键沿用旧版设置字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Summon,
    Multi,
    Search,
    Settings,
    Pinned,
}

impl Shortcut {
    pub const LOCAL: [Self; 4] = [Self::Multi, Self::Search, Self::Settings, Self::Pinned];
    pub const ALL: [Self; 5] = [Self::Summon, Self::Multi, Self::Search, Self::Settings, Self::Pinned];

    /// 读取操作当前的绑定。
    pub fn binding(self, settings: &Settings) -> &str {
        match self {
            Self::Summon => &settings.hotkey_clip,
            Self::Multi => &settings.action_hotkeys.multi,
            Self::Search => &settings.action_hotkeys.search,
            Self::Settings => &settings.action_hotkeys.settings,
            Self::Pinned => &settings.action_hotkeys.pinned,
        }
    }

    /// 修改操作的绑定。
    pub fn set(self, settings: &mut Settings, spec: String) {
        match self {
            Self::Summon => settings.hotkey_clip = spec,
            Self::Multi => settings.action_hotkeys.multi = spec,
            Self::Search => settings.action_hotkeys.search = spec,
            Self::Settings => settings.action_hotkeys.settings = spec,
            Self::Pinned => settings.action_hotkeys.pinned = spec,
        }
    }
}

/// 新操作的绑定，旧设置缺少字段时自动补齐。
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ActionHotkeys {
    multi: String,
    search: String,
    settings: String,
    pinned: String,
}

impl Default for ActionHotkeys {
    fn default() -> Self {
        Self {
            multi: "Ctrl+M".into(),
            search: "Ctrl+F".into(),
            settings: "Ctrl+K".into(),
            pinned: "Ctrl+P".into(),
        }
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
            privacy: Default::default(),
            category_card_style: default_category_card_style(),
            note_card_style: default_note_card_style(),
            top_collapsed: false,
            floating_view: None,
            preview_position: PreviewPosition::Center,
            update_check: Default::default(),
            update_last_check: 0,
            update_skipped: String::new(),
            hotkey_clip: "Ctrl+Alt+F9".to_string(),
            action_hotkeys: ActionHotkeys::default(),
            clipboard_listening: true,
            quick_paste: quick_enabled(),
            quick_paste_mode: quick_mode(),
            quick_mods: quick_mods(),
            quick_keys: quick_keys(),
            lang: "auto".to_string(),
            line_display: "cursor".to_string(),
            line_layout: Default::default(),
            animation_fps: DEFAULT_FPS,
            card_scale: clip_core::scale::default_percent(),
            dock_opacity: 85,
            font_family: "system".to_string(),
            font_scale: 100,
            radius_scale: 100,
            wind_gusts: false,
            reduced_motion: false,
            clip_style: default_clip_style(),
            image_compress: default_image_compress(),
            detect_legacy: default_detect_legacy(),
            memory_saver_delay: default_memory_saver_delay(),
            show_memory_badge: default_show_memory_badge(),
            memory_badge_refresh: default_memory_badge_refresh(),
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

/// 把档位同步到内存副本。
fn cache_image_compress(settings: &Settings) {
    let slot = IMAGE_COMPRESS.get_or_init(|| atomic::AtomicU8::new(0));
    slot.store(
        compress::Tier::from_key(&settings.image_compress).index(),
        atomic::Ordering::Relaxed,
    );
}
/// 读取设置，并在解析成功后更新进程内缓存。
pub fn load_settings() -> (Settings, Option<String>) {
    match parse_settings_file(&settings_path()) {
        Ok(Some(settings)) => {
            cache_show_source(&settings);
            cache_image_compress(&settings);
            (settings, None)
        }
        other => settings_or_default(other),
    }
}

/// 读取磁盘设置，不更新进程内缓存，供同步比较或启动时合并。
pub fn read_settings_file() -> (Settings, Option<String>) {
    settings_or_default(parse_settings_file(&settings_path()))
}

/// 启动时保留无法解析的原件，后续启动流程只会在文件缺失时写入默认设置。
pub fn recover_startup_settings() -> (Settings, Option<String>) {
    let result = recover_settings_at(&settings_path());
    crate::privacy::configure(&result.0.privacy);
    result
}

fn recover_settings_at(path: &std::path::Path) -> (Settings, Option<String>) {
    let (settings, warning) = settings_or_default(parse_settings_file(path));
    let warning = warning.map(|warning| {
        let backup = path.with_extension("json.bad");
        // 保留上一次坏件；已有备份时另存一份，避免覆盖原始排障证据。
        let backup = if backup.exists() {
            path.with_extension(format!("json.{}.bad", crate::db::new_uid()))
        } else { backup };
        match std::fs::rename(path, &backup) {
            Ok(()) => format!("{warning}，原件保留于 {}", backup.display()),
            Err(err) => format!("{warning}，保留原件失败：{err}"),
        }
    });
    (settings, warning)
}

/// 读取已有文件并区分缺失与解析失败。
fn parse_settings_file(path: &std::path::Path) -> Result<Option<Settings>, serde_json::Error> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map(Some),
        Err(_) => Ok(None),
    }
}

/// 缺失或无法解析时使用默认设置，解析失败附带提示。
fn settings_or_default(
    result: Result<Option<Settings>, serde_json::Error>,
) -> (Settings, Option<String>) {
    match result {
        Ok(settings) => (settings.unwrap_or_default(), None),
        Err(err) => (
            Settings::default(),
            Some(format!("settings.json 解析失败：{err}")),
        ),
    }
}

/// 原子替换设置文件；由保存流程和启动同步共用。
pub fn write_settings_file(settings: &Settings) -> Result<(), String> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let text = serde_json::to_vec_pretty(settings).map_err(|e| format!("序列化设置失败：{e}"))?;
    replace_settings_file(&settings_path(), &text)
}

/// 在目标目录独占创建暂存文件，关闭后原子替换；失败时清除暂存文件。
fn replace_settings_file(path: &std::path::Path, text: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", crate::db::new_uid()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("创建设置临时文件失败：{e}"))?;
    let written = file.write_all(text);
    drop(file);
    let result = written
        .map_err(|e| format!("写入设置临时文件失败：{e}"))
        .and_then(|()| {
            std::fs::rename(&temp, path).map_err(|e| format!("替换 settings.json 失败：{e}"))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// 写入设置、更新进程内副本，并在写锁释放后通知同步 worker。
pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let result = match crate::hooks::get().save_settings {
        Some(save) => save(settings),
        None => write_settings_file(settings),
    };
    if result.is_ok() {
        cache_show_source(settings);
        cache_image_compress(settings);
        if crate::privacy::configure(&settings.privacy) {
            crate::history::reload_from_disk();
        }
        if let Some(wake) = crate::hooks::get().settings_saved {
            wake(settings);
        }
    }
    result
}

#[cfg(test)]
mod storage_tests {
    use super::*;

    /// 设置可以原子覆盖已有文件，不留临时文件。
    #[test]
    fn settings_replacement_overwrites_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        replace_settings_file(&path, b"old").unwrap();
        replace_settings_file(&path, b"new").unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"new");
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn startup_preserves_bom_settings_before_writing_defaults() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let raw = "\u{feff}{\"floating_view\":{\"x\":12,\"y\":34,\"w\":720,\"h\":520,\"monitor_id\":1}}";
        std::fs::write(&path, raw.as_bytes()).unwrap();
        let (defaults, warning) = recover_settings_at(&path);
        assert!(warning.unwrap().contains("settings.json.bad"));
        assert!(!path.exists());
        assert_eq!(std::fs::read(path.with_extension("json.bad")).unwrap(), raw.as_bytes());
        replace_settings_file(&path, &serde_json::to_vec(&defaults).unwrap()).unwrap();
        assert!(recover_settings_at(&path).1.is_none());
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
        assert!(settings.clipboard_listening);
        assert_eq!(Shortcut::Summon.binding(&settings), "Alt+V");
        let defaults = Settings::default();
        for action in Shortcut::ALL.into_iter().skip(1) {
            assert_eq!(action.binding(&settings), action.binding(&defaults));
        }
    }

    /// 延迟释放内存默认 5 分钟，旧配置缺键回落到 5，异常值按 5 分钟处理。
    #[test]
    fn memory_saver_delay_defaults_and_falls_back() {
        let defaults = Settings::default();
        assert_eq!(defaults.memory_saver_delay, 5);
        assert_eq!(defaults.memory_saver_delay_minutes(), 5);
        assert!(defaults.show_memory_badge);
        assert_eq!(defaults.memory_badge_refresh, 3);
        assert_eq!(defaults.memory_badge_refresh_seconds(), 3);
        let old: Settings = serde_json::from_str(r#"{"theme":"pink"}"#).unwrap();
        assert_eq!(old.memory_saver_delay, 5);
        assert!(old.show_memory_badge);
        assert_eq!(old.memory_badge_refresh_seconds(), 3);
        let mut settings = Settings::default();
        settings.memory_saver_delay = 99;
        assert_eq!(settings.memory_saver_delay_minutes(), 5);
        for minutes in [0, 1, 5, 10, 30] {
            settings.memory_saver_delay = minutes;
            assert_eq!(settings.memory_saver_delay_minutes(), u64::from(minutes));
        }
        for seconds in [30, 99] {
            settings.memory_badge_refresh = seconds;
            assert_eq!(settings.memory_badge_refresh_seconds(), 3);
        }
        for seconds in [1, 3, 5, 10] {
            settings.memory_badge_refresh = seconds;
            assert_eq!(settings.memory_badge_refresh_seconds(), u64::from(seconds));
        }
    }
}
