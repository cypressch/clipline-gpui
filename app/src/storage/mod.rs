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
        if let Err(err) = sync::db::sync::flush_settings(db, true)
            .and_then(|_| db.overlay_sync_settings(&mut settings))
        {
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
        let save = || {
            if before.sync.sync_allowed_settings != settings.sync.sync_allowed_settings {
                db.mark_settings_scope_boundary()
                    .map_err(|e| format!("保存同步范围失败：{e}"))?;
            }
            sync::db::sync::stage_settings(db, &before, settings)
                .map_err(|e| format!("记录同步设置失败：{e}"))?;
            write_settings_file(settings)
        };
        if before.sync.publish_attachments != settings.sync.publish_attachments
            || before.sync.publish_notes_categories != settings.sync.publish_notes_categories
            || before.sync.publish_pins_favorites != settings.sync.publish_pins_favorites
            || before.sync.publish_source != settings.sync.publish_source
            || before.sync.publish_source_icons != settings.sync.publish_source_icons
        {
            db.save_publish_scope(&settings.sync, save)
        } else {
            let tx = db.connection().unchecked_transaction().map_err(|e| e.to_string())?;
            save()?;
            tx.commit().map_err(|e| e.to_string())
        }
    })
    .unwrap_or_else(|| write_settings_file(settings))
}

static SETTINGS_WORKER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

fn wake_settings_worker() {
    SETTINGS_WORKER.get_or_init(|| {
        std::thread::spawn(|| loop {
            match store_db::with(|db| sync::db::sync::flush_settings(db, false)) {
                Some(Ok(Some(wait))) => std::thread::park_timeout(wait),
                Some(Err(err)) => {
                    eprintln!("同步设置日志写入失败：{err}");
                    std::thread::park_timeout(std::time::Duration::from_secs(5));
                }
                _ => std::thread::park(),
            }
        }).thread().clone()
    }).unpark();
}

pub fn start_sync_workers(settings: &Settings) {
    wake_settings_worker();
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
        settings.sync.webdav_interval(),
    );
    sync_cache::wake(size);
}

/// 主程序初始化存储回调。
pub(crate) fn register_hooks() {
    hooks::register();
}
