use super::{Endpoint, Error, LogError};

use crate::sync_crypto::Keys;
use clip_store::{db, settings::SyncChunkSize};

impl Endpoint {
    /// 一次后台调用；仅已启用的根目录可运行，不接收外部提供的水位。
    // 调用方持有 RUN，从加载凭据起与配置切换、清空和其他轮次互斥。
    pub(crate) fn sync_once(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        operation: crate::sync_worker::Transfer,
        (target, _after, device, direction): (i64, i64, String, String),
        activity: &crate::sync_activity::Round,
        (through, _temp_files, selection): (Option<i64>, &mut Vec<String>, Option<(&[u64], bool)>),
    ) -> Result<SyncRound, LogError> {
        let root = self.namespace(keys, credentials.0);
        let bound = db::with(|db| db::sync_records::read_dav_bundle_state(
            db.connection(), &format!("sync_dav_field_level:{root}"),
        )).ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        if bound.as_deref() != Some("field") { return Err(LogError::Paused); }
        self.compact_field_round(credentials, keys, size, operation,
            (target, &device, &direction, through), selection, activity)
    }

    pub(crate) fn clean_head_temps(
        &self,
        credentials: (&str, &str),
        names: impl IntoIterator<Item = String>,
        activity: &crate::sync_activity::Round,
    ) {
        for name in names {
            if activity.maintenance_should_stop() {
                break;
            }
            if matches!(
                self.request_bounded(
                    super::Method::Delete,
                    &["tmp", &name],
                    credentials,
                    &[],
                    super::HEAD_LIMIT,
                ),
                Err(Error::Cooldown(_) | Error::Http(403 | 405 | 501))
            ) {
                break;
            }
        }
    }
}

pub(crate) struct SyncRound {
    pub code_marks: Result<(), LogError>,
    pub pushed: Result<bool, LogError>,
    pub pulled: Result<Vec<(String, Result<i64, LogError>)>, Error>,
}

impl SyncRound {
    pub(crate) fn needs_retry(&self) -> bool {
        self.pushed.is_err()
            || self.pulled.as_ref().map_or(true, |peers| {
                peers.iter().any(|(_, result)| result.is_err())
            })
    }
}
