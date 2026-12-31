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
mod sync_v2;
pub mod sync_worker;

pub use sync_secret::register_secret_transform;
pub use sync_v2::review as v2_review;

/// 同步测试用显式恢复回调，不启动后台 worker。
#[cfg(test)]
fn open_sync_test_db(path: &std::path::Path) -> Result<clip_store::db::Db, impl std::fmt::Debug> {
    clip_store::db::Db::open_legacy_fixture(path, Some(db::sync::recover))
}
