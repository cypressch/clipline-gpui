//! ClipLine 同步协议、传输和同步日志。

pub mod db;
pub mod sync_activity;
mod sync_batch;
pub mod sync_cache;
mod sync_crypto;
pub mod sync_dav;
mod sync_files;
mod sync_lan;
pub mod sync_lan_service;
mod sync_object;
mod sync_secret;
pub mod sync_settings;
pub mod sync_worker;

pub use sync_secret::register_secret_transform;

/// 同步测试用显式恢复回调，不启动后台 worker。
#[cfg(test)]
fn open_sync_test_db(path: &std::path::Path) -> Result<clip_store::db::Db, impl std::fmt::Debug> {
    clip_store::db::Db::open_with_recovery(path, Some(db::sync::recover))
}
