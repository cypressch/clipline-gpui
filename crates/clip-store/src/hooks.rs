//! 存储运行时的可选回调，独立使用时不需要启动应用。

use crate::settings::Settings;
use std::{path::Path, sync::OnceLock};

/// 在触发器安装事务内恢复同步状态。
pub type Recover = fn(&rusqlite::Transaction<'_>, &Path) -> rusqlite::Result<()>;
/// 应用可在写设置前记录同步范围与日志。
pub type SaveSettings = fn(&Settings) -> Result<(), String>;

pub type MediaFolder = fn(u64) -> std::sync::mpsc::Receiver<Option<std::path::PathBuf>>;

/// 由应用启动时注入的回调；未安装时用存储库的默认行为。
#[derive(Default)]
pub struct Hooks {
    pub reload_from_disk: Option<fn()>,
    pub manual_cards_received: Option<fn(&[String])>,
    pub remove_items: Option<fn(&[u64])>,
    pub refresh_asset_paths: Option<fn()>,
    pub cache_bytes: Option<fn() -> usize>,
    pub process_memory: Option<fn() -> (u64, u64)>,
    pub backup_stamp: Option<fn(i64) -> String>,
    pub local_sync_change: Option<fn()>,
    pub save_settings: Option<SaveSettings>,
    pub settings_saved: Option<fn(&Settings)>,
    pub recover: Option<Recover>,
    pub choose_media_folder: Option<MediaFolder>,
    pub recover_manual_media: Option<fn(&crate::db::Db)>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();
static DEFAULT: Hooks = Hooks {
    reload_from_disk: None,
    manual_cards_received: None,
    remove_items: None,
    refresh_asset_paths: None,
    cache_bytes: None,
    process_memory: None,
    backup_stamp: None,
    local_sync_change: None,
    save_settings: None,
    settings_saved: None,
    recover: None,
    choose_media_folder: None,
    recover_manual_media: None,
};

/// 在首次借用共享数据库前注册平台回调；只接受第一次注册。
pub fn register(hooks: Hooks) -> bool {
    HOOKS.set(hooks).is_ok()
}

/// 读取已注册的回调，未注册时返回空回调集。
pub(crate) fn get() -> &'static Hooks {
    HOOKS.get().unwrap_or(&DEFAULT)
}

/// 通知应用重新加载剪贴板列表。
pub fn reload_from_disk() {
    if let Some(reload) = get().reload_from_disk {
        reload();
    }
}

/// 交付已提交的手动收卡本地 UID，保留收卡顺序。
pub fn manual_cards_received(uids: &[String]) {
    if let Some(received) = get().manual_cards_received {
        received(uids);
    }
}

pub fn choose_media_folder(bytes: u64) -> Option<std::sync::mpsc::Receiver<Option<std::path::PathBuf>>> {
    get().choose_media_folder.map(|choose| choose(bytes))
}

/// 通知应用重新加载图片资产路径。
pub fn refresh_asset_paths() {
    if let Some(refresh) = get().refresh_asset_paths {
        refresh();
    }
}
