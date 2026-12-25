use super::{Endpoint, Error, LogError};
use crate::db::sync::SyncDbExt as _;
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
        (target, after, device, direction): (i64, i64, String, String),
        activity: &crate::sync_activity::Round,
        through: Option<i64>,
    ) -> Result<SyncRound, LogError> {
        use crate::{sync_activity::Phase, sync_worker::Transfer};
        let root = self.namespace(keys, credentials.0);
        db::with(crate::db::sync::prepare_sync_journal)
            .ok_or(LogError::DbUnavailable)?
            .map_err(|err| LogError::Database(err).at("准备本机日志", "Prepare local journal"))?;
        let pushed = if direction == "pull" || operation == Transfer::Pull {
            Ok(false)
        } else {
            activity.phase(Phase::Push);
            if activity.stop_requested() {
                Err(LogError::Paused)
            } else {
                self.push_next(
                    credentials,
                    keys,
                    size,
                    (target, after, &device, through),
                    activity,
                    operation == Transfer::Push,
                )
            }
        };
        let pulled =
            if direction == "push" || operation == Transfer::Push || activity.stop_requested() {
                Ok(Vec::new())
            } else {
                activity.phase(Phase::Pull);
                self.list_heads(credentials).map(|devices| {
                    devices
                        .into_iter()
                        .filter(|sender| sender != &device)
                        .take_while(|_| !activity.stop_requested())
                        .map(|sender| {
                            // 列表没有认证，先读到有效 head 才为这个流创建本地进度行。
                            let pull =
                                self.head_cursor(credentials, keys, &sender)
                                    .and_then(|head| {
                                        if head == 0 {
                                            return Err(LogError::Head);
                                        }
                                        let stream_target =
                                            db::with(|db| db.dav_pull_target(&root, &sender))
                                                .ok_or(LogError::DbUnavailable)?
                                                .map_err(LogError::Database)?;
                                        self.pull_into_db(
                                            credentials,
                                            keys,
                                            &sender,
                                            (stream_target, target),
                                            head,
                                            activity,
                                        )
                                    });
                            (sender, pull)
                        })
                        .collect()
                })
            };
        let code_marks = if through.is_none() && !activity.stop_requested() {
            self.sync_code_marks(credentials, keys, &root, &device,
                direction != "pull" && operation != Transfer::Pull,
                direction != "push" && operation != Transfer::Push, activity)
        } else { Ok(()) };
        Ok(SyncRound { pushed, pulled, code_marks })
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
