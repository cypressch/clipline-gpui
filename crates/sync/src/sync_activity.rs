//! 本次运行的同步快照；不收集同步载荷。LAN 设备列表来自本机配对记录。

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

const HISTORY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Lan,
    Dav,
}

impl Transport {
    fn slot(self) -> usize {
        match self {
            Self::Lan => 0,
            Self::Dav => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connect,
    Push,
    Pull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub transport: Transport,
    pub phase: Phase,
    pub sent: usize,
    pub received: usize,
    // 当前对象已校验块数，不等于已确认批次。
    pub chunks: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub progress: Progress,
    pub finished_at: i64,
    pub outcome: Outcome,
    pub failure: Option<Failure>,
}

/// 只保留静态说明和 HTTP 数字，不携带服务器响应或本机数据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: (&'static str, &'static str),
    pub reason: (&'static str, &'static str),
    pub http: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Complete,
    Incomplete,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DavBadge {
    pub last_sync: i64,
    pub retry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualDav {
    Queued,
    Sending,
    Uploaded,
    Failed,
}

pub type SendReceipt = std::sync::Arc<std::sync::OnceLock<std::time::Instant>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualLan {
    pub uid: String,
    pub ids: Vec<u64>,
    pub bytes: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualLanEvent {
    pub uid: String,
    pub at: i64,
    pub kind: ManualLanEventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManualLanEventKind {
    // 扩展操作的确认未收到，已进入旧包回退路径。
    FallbackToLegacy,
    Delivered { extended: bool },
    LegacyFailed(Failure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualMedia {
    pub device_row: i64,
    pub started_at: std::time::Instant,
    pub offer_id: String,
    pub peer_uid: String,
    pub card_uid: String,
    pub local_card_id: Option<i64>,
    pub completed_at: Option<std::time::Instant>,
    pub title: String,
    pub transport: Transport,
    pub direction: &'static str,
    pub phase: &'static str,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub error_code: Option<String>,
}

pub(super) fn record_media(mut entry: ManualMedia) {
    let mut activity = ACTIVITY.lock().unwrap();
    let rows = &mut activity.manual_media;
    if let Some(index) = rows.iter().position(|row| row.device_row == entry.device_row
        && row.offer_id == entry.offer_id && row.direction == entry.direction && row.transport == entry.transport) {
        entry.started_at = rows[index].started_at;
        if rows[index] == entry { return; }
        rows.remove(index);
    }
    rows.push_front(entry);
    rows.make_contiguous().sort_by_key(|row| match row.phase {
        "running" | "waiting" | "published" => 0,
        "complete" => 2,
        _ => 1,
    });
    activity.media_revision = activity.media_revision.wrapping_add(1);
}

pub(super) fn forget_media(device_row: i64, offer: &str, direction: &str) {
    let mut activity = ACTIVITY.lock().unwrap();
    let before = activity.manual_media.len();
    activity.manual_media.retain(|row| row.device_row != device_row || row.offer_id != offer
        || row.direction != direction || row.transport != Transport::Lan);
    if activity.manual_media.len() != before {
        activity.media_revision = activity.media_revision.wrapping_add(1);
    }
}

pub fn media_since(revision: u64) -> Option<(u64, VecDeque<ManualMedia>)> {
    let activity = ACTIVITY.lock().unwrap();
    (activity.media_revision != revision).then(|| (activity.media_revision, activity.manual_media.clone()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub active: [Option<Progress>; 2],
    pub paused: [bool; 2],
    pub recent: VecDeque<Entry>,
    pub received_revision: u64,
    pub dav_badge: Option<DavBadge>,
    pub manual_dav: Option<(std::sync::Arc<[u64]>, ManualDav)>,
    // 只有主动发送卡片的 LAN 轮次有目标和选中卡片，普通同步不占菜单进度。
    pub manual_lan: Option<ManualLan>,
    pub manual_media: VecDeque<ManualMedia>,
    pub media_revision: u64,
    // 手动发送诊断单独限长，避免挤占同步轮次历史。
    pub manual_lan_recent: VecDeque<ManualLanEvent>,
    pub lan_peers: Option<std::sync::Arc<[super::sync_lan_service::Peer]>>,
}

static ACTIVITY: Mutex<Snapshot> = Mutex::new(Snapshot {
    active: [None; 2],
    paused: [false; 2],
    recent: VecDeque::new(),
    received_revision: 0,
    dav_badge: None,
    manual_dav: None,
    manual_lan: None,
    manual_media: VecDeque::new(),
    media_revision: 0,
    manual_lan_recent: VecDeque::new(),
    lan_peers: None,
});

pub(super) fn set_lan_peers(peers: Vec<super::sync_lan_service::Peer>) {
    let mut activity = ACTIVITY.lock().unwrap();
    if activity.lan_peers.as_deref() != Some(peers.as_slice()) {
        activity.lan_peers = Some(peers.into());
    }
}

pub(super) fn set_dav_badge(state: Option<DavBadge>) {
    ACTIVITY.lock().unwrap().dav_badge = state;
}

pub(super) fn set_manual_dav(ids: &[u64], state: ManualDav) {
    ACTIVITY.lock().unwrap().manual_dav = Some((ids.into(), state));
}

pub(super) fn record_manual_lan(uid: &str, kind: ManualLanEventKind) {
    let mut activity = ACTIVITY.lock().unwrap();
    activity.manual_lan_recent.truncate(HISTORY - 1);
    activity.manual_lan_recent.push_front(ManualLanEvent {
        uid: uid.to_owned(),
        at: clip_store::db::now_ms(),
        kind,
    });
}

pub fn snapshot() -> Snapshot {
    ACTIVITY.lock().unwrap().clone()
}

pub fn set_paused(transport: Transport, paused: bool) {
    ACTIVITY.lock().unwrap().paused[transport.slot()] = paused;
    if !paused {
        match transport {
            Transport::Dav => super::sync_worker::nudge(),
            Transport::Lan => super::sync_lan_service::nudge(),
        }
    }
}

pub(super) fn is_paused(transport: Transport) -> bool {
    ACTIVITY.lock().unwrap().is_paused(transport)
}

impl Snapshot {
    pub fn active_for(&self, transport: Transport) -> Option<Progress> {
        self.active[transport.slot()]
    }

    pub fn is_paused(&self, transport: Transport) -> bool {
        self.paused[transport.slot()]
    }

    pub fn has_activity(&self, transport: Transport) -> bool {
        self.active[transport.slot()].is_some()
            || self
                .recent
                .iter()
                .any(|entry| entry.progress.transport == transport)
    }

    fn finish(
        &mut self,
        transport: Transport,
        finished_at: i64,
        outcome: Outcome,
        failure: Option<Failure>,
    ) {
        let Some(progress) = self.active[transport.slot()].take() else {
            return;
        };
        if transport == Transport::Lan {
            self.manual_lan = None;
        }
        // 空轮次只记录首次成功或失败后的恢复，避免例行轮询挤掉历史。
        if outcome == Outcome::Complete
            && progress.sent == 0
            && progress.received == 0
            && self
                .recent
                .iter()
                .find(|entry| entry.progress.transport == transport)
                .is_some_and(|entry| entry.outcome == Outcome::Complete)
        {
            return;
        }
        self.recent.truncate(HISTORY - 1);
        self.recent.push_front(Entry {
            progress,
            finished_at,
            outcome,
            failure,
        });
    }
}

/// 生命周期由传输方的串行锁约束；错误提前返回也会清除忙碌状态。
use crate::sync_worker::{DAV_PANEL_LIMIT, DavRow, DavRows};

static DAV_PULL_ROWS: Mutex<Option<(i64, DavRows)>> = Mutex::new(None);

pub(crate) fn dav_pull_rows(target: i64) -> DavRows {
    DAV_PULL_ROWS.lock().unwrap().as_ref()
        .filter(|(source, _)| *source == target)
        .map(|(_, rows)| rows.clone()).unwrap_or_default()
}

pub(super) struct Round(Transport, AtomicBool);

impl Round {
    pub fn begin(transport: Transport) -> Self {
        ACTIVITY.lock().unwrap().active[transport.slot()] = Some(Progress {
            transport,
            phase: Phase::Connect,
            sent: 0,
            received: 0,
            chunks: None,
        });
        Self(transport, AtomicBool::new(false))
    }

    pub fn manual_lan(&self, uid: &str, ids: Vec<u64>) {
        ACTIVITY.lock().unwrap().manual_lan = Some(ManualLan {
            uid: uid.to_owned(),
            ids,
            bytes: None,
        });
    }

    pub fn manual_bytes(&self, sent: u64, total: u64) {
        if let Some(manual) = &mut ACTIVITY.lock().unwrap().manual_lan {
            manual.bytes = Some((sent, total));
        }
    }

    // 只在开始新一批前检查，不打断已开始的提交和确认。
    pub fn stop_requested(&self) -> bool {
        if is_paused(self.0) {
            self.1.store(true, Relaxed);
        }
        self.stopped()
    }

    pub(crate) fn maintenance_should_stop(&self) -> bool {
        self.stopped() || is_paused(self.0)
    }

    pub fn stopped(&self) -> bool {
        self.1.load(Relaxed)
    }

    pub fn phase(&self, phase: Phase) {
        if let Some(progress) = &mut ACTIVITY.lock().unwrap().active[self.0.slot()] {
            progress.phase = phase;
        }
    }

    pub fn chunks(&self, chunks: Option<(u64, u64)>) {
        if let Some(progress) = &mut ACTIVITY.lock().unwrap().active[self.0.slot()] {
            progress.chunks = chunks;
        }
    }

    pub fn record_dav_pull(&self, target: i64, batch: &crate::sync_batch::Batch) {
        let first = ACTIVITY.lock().unwrap().active[Transport::Dav.slot()]
            .is_some_and(|progress| progress.received == 0);
        let mut receipt = DAV_PULL_ROWS.lock().unwrap();
        if first || receipt.as_ref().is_none_or(|(source, _)| *source != target) {
            *receipt = Some((target, DavRows::default()));
        }
        if let Some((_, rows)) = receipt.as_mut() {
            rows.count += batch.changes().len();
            let newest = batch.changes().iter().rev().take(DAV_PANEL_LIMIT)
                .map(|change| DavRow::new(change.entity.clone(), change.uid.clone(), &change.op));
            rows.rows = newest.chain(rows.rows.drain(..)).take(DAV_PANEL_LIMIT).collect();
        }
    }

    pub fn committed(&self, phase: Phase) {
        let mut state = ACTIVITY.lock().unwrap();
        if let Some(progress) = &mut state.active[self.0.slot()] {
            match phase {
                Phase::Push => progress.sent += 1,
                Phase::Pull => {
                    progress.received += 1;
                    state.received_revision = state.received_revision.wrapping_add(1);
                }
                Phase::Connect => {}
            }
        }
    }

    pub fn complete(self) {
        ACTIVITY
            .lock()
            .unwrap()
            .finish(self.0, clip_store::db::now_ms(), Outcome::Complete, None);
    }

    pub fn fail(&self, failure: Failure) {
        ACTIVITY.lock().unwrap().finish(
            self.0,
            clip_store::db::now_ms(),
            Outcome::Incomplete,
            Some(failure),
        );
    }
}

impl Drop for Round {
    fn drop(&mut self) {
        let outcome = if self.stopped() {
            Outcome::Paused
        } else {
            Outcome::Incomplete
        };
        ACTIVITY
            .lock()
            .unwrap()
            .finish(self.0, clip_store::db::now_ms(), outcome, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_are_independent_and_history_keeps_only_newest_entries() {
        let lan = Round::begin(Transport::Lan);
        lan.phase(Phase::Pull);
        lan.committed(Phase::Pull);
        for _ in 0..=HISTORY {
            let dav = Round::begin(Transport::Dav);
            dav.committed(Phase::Push);
            dav.complete();
        }
        let recent = snapshot().recent;
        Round::begin(Transport::Dav).complete();
        assert_eq!(snapshot().recent, recent);
        assert_eq!(snapshot().recent.len(), HISTORY);
        assert_eq!(
            snapshot().active[Transport::Lan.slot()].unwrap().received,
            1
        );
        drop(lan);
        let state = snapshot();
        assert_eq!(state.active, [None; 2]);
        assert_eq!(state.received_revision, 1);
        assert_eq!(state.recent[0].progress.transport, Transport::Lan);
        assert_eq!(state.recent[0].outcome, Outcome::Incomplete);
        assert!(
            state
                .recent
                .iter()
                .skip(1)
                .all(|entry| entry.outcome == Outcome::Complete)
        );

        let lan = Round::begin(Transport::Lan);
        lan.committed(Phase::Push);
        set_paused(Transport::Lan, true);
        assert!(!is_paused(Transport::Dav));
        assert!(lan.stop_requested());
        set_paused(Transport::Lan, false);
        assert!(lan.stop_requested()); // 恢复后新开一轮，不复用正在退出的连接。
        drop(lan);
        assert_eq!(snapshot().recent[0].outcome, Outcome::Paused);
        assert_eq!(snapshot().recent[0].progress.sent, 1);
        assert!(!Round::begin(Transport::Lan).stop_requested());
    }
}
