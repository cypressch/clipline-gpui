use super::*;
use crate::sync_dav::{CLEANUP_ROOTS, CloudCleanup};
use db::sync_v2::cleanup::{self, Counts};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupError {
    Busy,
    Database,
    Changed,
    WebDav(Option<u32>),
}

fn webdav(error: DavError) -> CleanupError {
    CleanupError::WebDav(match error {
        DavError::Http(status) | DavError::Cooldown(status) => Some(status),
        _ => None,
    })
}

pub struct CleanupPlan {
    namespace: String,
    endpoint: String,
    local: Counts,
    cloud: [CloudCleanup; CLEANUP_ROOTS.len()],
}

#[derive(Default)]
pub struct CleanupResult {
    pub local_rows: u64,
    pub conflicts: u64,
    pub files: u64,
    pub directories: u64,
    pub error: Option<CleanupError>,
}

impl CleanupPlan {
    pub fn counts(&self) -> (u64, u64, u64, u64) {
        (
            self.local.v2_rows,
            self.local.unresolved_v1,
            self.cloud.iter().map(|c| c.files).sum(),
            self.cloud.iter().map(|c| c.directories).sum(),
        )
    }

    /// 界面确认后消耗预览。重新核对登记根和计数，防止误用过期预览。
    pub fn execute(self) -> CleanupResult {
        let mut outcome = CleanupResult::default();
        outcome.error = self.execute_into(&mut outcome).err();
        outcome
    }

    fn execute_into(self, outcome: &mut CleanupResult) -> Result<(), CleanupError> {
        let _lan = crate::sync_lan_service::TRANSFER
            .try_lock()
            .map_err(|_| CleanupError::Busy)?;
        let _dav = RUN.try_lock().map_err(|_| CleanupError::Busy)?;
        let fresh = scan_locked()?;
        if self.namespace != fresh.namespace
            || self.endpoint != fresh.endpoint
            || self.local != fresh.local
            || self.cloud != fresh.cloud
        {
            return Err(CleanupError::Changed);
        }
        let config =
            load_config(&clip_store::paths::data_dir()).map_err(|_| CleanupError::Changed)?;
        let endpoint = Endpoint::parse(&config.endpoint).map_err(webdav)?;
        let credentials = (config.account.as_str(), config.app_password.as_str());
        for (root, old) in CLEANUP_ROOTS.into_iter().zip(self.cloud) {
            if old == CloudCleanup::default() {
                continue;
            }
            if let Err(error) = endpoint.delete_cleanup_root(credentials, root) {
                if let Ok(remaining) = endpoint.count_cleanup_root(credentials, root) {
                    outcome.files += old.files.saturating_sub(remaining.files);
                    outcome.directories += old.directories.saturating_sub(remaining.directories);
                }
                return Err(webdav(error));
            }
            outcome.files += old.files;
            outcome.directories += old.directories;
        }
        let counts = db::with(|db| {
            let active = db::sync_v2::log::active(db.connection())?;
            let mut settings = clip_store::settings::read_settings_file().0;
            if active {
                db.overlay_sync_settings(&mut settings)?;
            }
            let tx = db.connection().unchecked_transaction()?;
            let counts = cleanup::clear(&tx, true)?;
            if active {
                crate::db::sync::reseed_v1(&tx, &settings)?;
            }
            tx.commit()?;
            Ok::<_, rusqlite::Error>(counts)
        })
        .and_then(Result::ok)
        .ok_or(CleanupError::Database)?;
        outcome.local_rows = counts.v2_rows;
        outcome.conflicts = counts.unresolved_v1;
        Ok(())
    }
}

pub fn scan_v2_cleanup() -> Result<CleanupPlan, CleanupError> {
    let _dav = RUN.try_lock().map_err(|_| CleanupError::Busy)?;
    scan_locked()
}

fn scan_locked() -> Result<CleanupPlan, CleanupError> {
    let config = load_config(&clip_store::paths::data_dir()).map_err(|_| CleanupError::Changed)?;
    let local = db::with(|db| {
        db.dav_sync_state(&config.namespace)?;
        cleanup::count(db.connection())
    })
    .and_then(Result::ok)
    .ok_or(CleanupError::Database)?;
    let endpoint = Endpoint::parse(&config.endpoint).map_err(webdav)?;
    let credentials = (config.account.as_str(), config.app_password.as_str());
    let keys = endpoint
        .unlock_cached(credentials, &config.sync_password)
        .map_err(webdav)?;
    if endpoint.namespace(&keys, credentials.0) != config.namespace {
        return Err(CleanupError::Changed);
    }
    let mut cloud = [CloudCleanup::default(); CLEANUP_ROOTS.len()];
    for (root, count) in CLEANUP_ROOTS.into_iter().zip(&mut cloud) {
        *count = endpoint.count_cleanup_root(credentials, root).map_err(webdav)?;
    }
    Ok(CleanupPlan {
        namespace: config.namespace.clone(),
        endpoint: config.endpoint.clone(),
        local,
        cloud,
    })
}
