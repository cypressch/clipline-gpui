//! 应用端同步接线与平台适配。

mod hooks;
pub(crate) use hooks::install_media_picker;
mod sync_dpapi;
pub(crate) mod sync_maintenance;

use clip_store::{
    db as store_db,
    settings::{Settings, SyncChunkSize, read_settings_file, write_settings_file},
};
use sync::{db::sync::SyncDbExt as _, sync_cache, sync_lan_service, sync_settings, sync_worker};

/// 启动时才应用对端设置，避免在编辑设置或注册热键中途换值。
pub fn load_startup_settings() -> (Settings, Option<String>) {
    let (mut settings, warning) = clip_store::settings::recover_startup_settings();
    if warning.is_some() {
        return (settings, warning);
    }
    store_db::with(|db| {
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

/// 只记录相对本机已生效设置改动的字段，不把尚待重启的对端值回写成新版本。
fn save_sync_settings(settings: &Settings) -> Result<(), String> {
    store_db::with(|db| {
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
    .unwrap_or_else(|| write_settings_file(settings))
}

pub fn start_sync_workers(settings: &Settings) {
    sync_lan_service::restore_media();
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

/// 主程序初始化存储回调。
pub(crate) fn register_hooks() {
    hooks::register();
}
