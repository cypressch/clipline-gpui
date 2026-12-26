//! WebDAV 后台轮询：只连接已登记的目录，实际断点由同步游标和密文块保存。

mod schedule;

use crate::db::sync::SyncDbExt as _;
use schedule::{CHANGE_QUIET, auto_deadline};
use std::{
    path::Path,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use clip_store::settings::SyncChunkSize;
use clip_store::db;
use super::sync_activity::Failure;
use super::sync_activity::ManualDav;
use super::sync_activity::{Round, SendReceipt};
use super::sync_activity::Transport;
use super::sync_activity::is_paused;
use super::sync_activity::set_dav_badge;
use super::sync_activity::set_manual_dav;
use super::sync_dav::Endpoint;
use super::sync_dav::Error as DavError;
use super::sync_dav::LogError;
use super::sync_dav::RUN;
use super::sync_secret;
use super::sync_secret::Slot;

struct Worker {
    thread: thread::Thread,
    config: (bool, bool, SyncChunkSize, Duration),
    pending_change: Option<Instant>,
    last_success: Option<Instant>,
    manual: Option<ManualRequest>,
}

#[derive(Clone, PartialEq, Eq)]
struct ManualRequest {
    ids: Vec<u64>,
    namespace: String,
    retries: usize,
    ready: Instant,
    receipt: SendReceipt,
}

fn already_uploaded(through: Option<i64>, after: i64) -> bool {
    through.is_some_and(|seq| seq <= after)
}

fn enqueue(slot: &mut Option<ManualRequest>, ids: Vec<u64>, namespace: String) -> bool {
    if slot.is_some() {
        return false;
    }
    *slot = Some(ManualRequest {
        ids,
        namespace,
        retries: 0,
        ready: Instant::now(),
        receipt: SendReceipt::default(),
    });
    true
}

/// 返回已登记目录里仍待确认的卡片，文件卡及无效图片不在候选中。
pub fn pending_cards(ids: &[u64]) -> Option<Vec<u64>> {
    let cfg = load_config(&clip_store::paths::data_dir()).ok()?;
    pending_cards_in(&cfg.namespace, ids)
}

mod dav_panel;
pub(crate) use dav_panel::DAV_PANEL_LIMIT;
pub use dav_panel::{DavRow, DavRows, dav_panel_rows};

fn pending_cards_in(namespace: &str, ids: &[u64]) -> Option<Vec<u64>> {
    db::with(|db| {
        let (_, after, _, direction) = db.dav_sync_state(namespace)?;
        if direction == "pull" {
            return Ok(None);
        }
        pending_for_cursor(db, ids, after).map(Some)
    })?.ok().flatten()
}

fn pending_for_cursor(db: &db::Db, ids: &[u64], after: i64) -> rusqlite::Result<Vec<u64>> {
    use db::sync_records::{dav_card_sendable, dav_card_sequence};
    let conn = db.connection();
    let mut pending = Vec::new();
    for &id in ids {
        if dav_card_sendable(conn, id)? && !already_uploaded(dav_card_sequence(conn, id)?, after) {
            pending.push(id);
        }
    }
    Ok(pending)
}

pub fn queue_cards(ids: &[u64]) -> Option<SendReceipt> {
    if ids.is_empty() || ids.len() > 100 {
        return None;
    }
    let cfg = load_config(&clip_store::paths::data_dir()).ok()?;
    let ids = pending_cards_in(&cfg.namespace, ids)?;
    if ids.is_empty() {
        return None;
    }
    let mut worker = WORKER.lock().ok()?;
    let worker = worker.as_mut().filter(|worker| worker.config.0)?;
    if enqueue(&mut worker.manual, ids.clone(), cfg.namespace.clone()) {
        set_manual_dav(&ids, ManualDav::Queued);
        worker.thread.unpark();
    }
    worker.manual.as_ref()
        .filter(|request| request.ids == ids && request.namespace == cfg.namespace)
        .map(|request| request.receipt.clone())
}
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
const BACKOFF: [u64; 3] = [60, 120, 300];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    endpoint: String,
    namespace: String,
    #[serde(deserialize_with = "secret")]
    account: Zeroizing<String>,
    #[serde(deserialize_with = "secret")]
    app_password: Zeroizing<String>,
    #[serde(deserialize_with = "secret")]
    sync_password: Zeroizing<String>,
}

// 解析时不要求 zeroize 启用 serde；字段反序列化后立刻交给清零守卫。
fn secret<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(d).map(Zeroizing::new)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Both,
    Push,
    Pull,
}

fn validate(endpoint: &str, account: &str, app_password: &str) -> Result<Endpoint, &'static str> {
    if endpoint.len() > 2048
        || account.is_empty()
        || account.len() > 512
        || app_password.is_empty()
        || app_password.len() > 1024
        || account.contains('\0')
        || app_password.contains('\0')
    {
        return Err("请检查 WebDAV 地址、账号和应用密码");
    }
    Endpoint::parse(endpoint).map_err(|_| "WebDAV 需要有效的 HTTPS 地址")
}

pub use super::sync_dav::ProbeResult;

/// 输入框草稿，不参与同步，也不替换已登记的凭据。
pub const DRAFT_FIELDS: usize = 6;
pub type SyncDraft = [Zeroizing<String>; DRAFT_FIELDS];
type DavDraft = [Zeroizing<String>; 3];

pub fn save_form_draft(fields: [&str; DRAFT_FIELDS]) -> Result<(), &'static str> {
    save_form_at(&clip_store::paths::data_dir(), fields)
}

fn save_form_at(root: &Path, fields: [&str; DRAFT_FIELDS]) -> Result<(), &'static str> {
    let encoded = Zeroizing::new(serde_json::to_vec(&fields).map_err(|_| "无法编码同步草稿")?);
    sync_secret::save(root, Slot::SyncDraft, &encoded).map_err(|_| "无法保存同步草稿")
}

pub fn form_draft(device_name: &str) -> Result<SyncDraft, &'static str> {
    form_at(&clip_store::paths::data_dir(), device_name)
}

fn form_at(root: &Path, device_name: &str) -> Result<SyncDraft, &'static str> {
    match sync_secret::load(root, Slot::SyncDraft) {
        Ok(bytes) => {
            let fields: [String; DRAFT_FIELDS] =
                serde_json::from_slice(&bytes).map_err(|_| "无法读取同步草稿")?;
            Ok(fields.map(Zeroizing::new))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut fields = SyncDraft::default();
            fields[4].push_str(device_name);
            if let Some(draft) = load_draft(root) {
                fields[..3].clone_from_slice(&draft);
            }
            if let Ok(config) = load_config(root) {
                fields[3] = config.sync_password;
            }
            Ok(fields)
        }
        Err(_) => Err("无法读取同步草稿"),
    }
}

fn save_draft(root: &Path, fields: [&str; 3]) -> Result<(), &'static str> {
    let encoded = Zeroizing::new(serde_json::to_vec(&fields).map_err(|_| "无法编码 WebDAV 草稿")?);
    sync_secret::save(root, Slot::DavDraft, &encoded).map_err(|_| "无法保存 WebDAV 草稿")
}

fn load_draft(root: &Path) -> Option<DavDraft> {
    match sync_secret::load(root, Slot::DavDraft) {
        Ok(bytes) => {
            let [url, account, password] = serde_json::from_slice::<[String; 3]>(&bytes).ok()?;
            Some([url, account, password].map(Zeroizing::new))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let config = load_config(root).ok()?;
            Some([
                Zeroizing::new(config.endpoint),
                config.account,
                config.app_password,
            ])
        }
        Err(_) => None,
    }
}

pub fn test_connection(
    endpoint: &str,
    account: &str,
    app_password: &str,
    sync_password: &str,
) -> Result<ProbeResult, &'static str> {
    test_at(
        &clip_store::paths::data_dir(),
        [endpoint, account, app_password],
        sync_password,
    )
}

fn test_at(
    root: &Path,
    fields: [&str; 3],
    sync_password: &str,
) -> Result<ProbeResult, &'static str> {
    // 先保护表单，再发网络请求；即使测试失败，重新打开也能继续编辑。
    save_draft(root, fields)?;
    let [endpoint, account, app_password] = fields;
    validate(endpoint, account, app_password)?
        .probe(
            (account, app_password),
            (!sync_password.is_empty()).then_some(sync_password),
        )
        .map_err(|err| match err {
            DavError::Cooldown(_) => DAV_COOLDOWN,
            _ => "无法验证 WebDAV 连接或同步口令",
        })
}

const DAV_COOLDOWN: &str = "WebDAV 服务限流或暂不可用，请稍后重试";

/// 显式配置入口；调用方在后台执行，并单独保存总开关。失败不启用未知目录。
pub fn configure(
    endpoint: &str,
    account: &str,
    app_password: &str,
    sync_password: &str,
) -> Result<(), &'static str> {
    #[derive(Serialize)]
    struct Config<'a> {
        endpoint: &'a str,
        namespace: &'a str,
        account: &'a str,
        app_password: &'a str,
        sync_password: &'a str,
    }
    let root = clip_store::paths::data_dir();
    save_draft(&root, [endpoint, account, app_password])?;
    if sync_password.len() > 1024 || sync_password.chars().count() < 8 {
        return Err("登记同步目录需要至少 8 个字符的同步口令");
    }
    let remote = validate(endpoint, account, app_password)?;
    let _run = RUN.try_lock().map_err(|_| "同步正在运行，请稍后重试")?;
    let keys = remote
        .unlock_or_initialize((account, app_password), sync_password)
        .map_err(|err| match err {
            DavError::Cooldown(_) => DAV_COOLDOWN,
            _ => "无法连接 WebDAV 或同步口令不匹配",
        })?;
    let namespace = remote.namespace(&keys, account);
    let encoded = Zeroizing::new(
        serde_json::to_vec(&Config {
            endpoint,
            namespace: &namespace,
            account,
            app_password,
            sync_password,
        })
        .map_err(|_| "无法编码同步凭据")?,
    );
    db::with(|db| {
        db.select_dav_root(&namespace, || {
            sync_secret::save(&root, Slot::Credentials, &encoded)
        })?;
        set_dav_badge(
            db.dav_sync_state(&namespace)
                .and_then(|state| db.dav_badge(state.0))
                .ok()
                .flatten(),
        );
        Ok::<_, rusqlite::Error>(())
    })
    .ok_or("无法打开本机数据库")?
    .map_err(|_| "无法保存 WebDAV 配置")?;
    clip_store::hooks::reload_from_disk();
    drop(_run);
    nudge();
    Ok(())
}

pub fn wake(available: bool, enabled: bool, size: SyncChunkSize, minutes: u16) {
    let config = (available, enabled, size, Duration::from_secs(u64::from(minutes) * 60));
    let Ok(mut worker) = WORKER.lock() else {
        return;
    };
    if let Some(worker) = worker.as_mut() {
        if worker.config != config {
            if !available || !enabled {
                worker.pending_change = None;
                worker.last_success = None;
            }
            worker.config = config;
            worker.thread.unpark();
        }
    } else {
        // 即使关闭自动同步，也要恢复上次手动同步成功的通道状态。
        match thread::Builder::new()
            .name("clipline-webdav".into())
            .spawn(run)
        {
            Ok(handle) => {
                *worker = Some(Worker {
                    thread: handle.thread().clone(),
                    config,
                    manual: None,
                    pending_change: None,
                    last_success: None,
                })
            }
            Err(_) => eprintln!("无法启动 WebDAV 后台同步"),
        }
    }
}

pub(super) fn nudge() {
    if let Ok(worker) = WORKER.lock()
        && let Some(worker) = worker.as_ref()
    {
        worker.thread.unpark();
    }
}

const PAUSED: &str = "WebDAV 已暂停，已确认进度保留";
const INVALID_SELECTION: &str = "所选卡片已不存在或图片资源不完整";

pub fn local_change() {
    if let Ok(mut slot) = WORKER.lock()
        && let Some(worker) = slot.as_mut().filter(|worker| worker.config.0 && worker.config.1)
    {
        worker.pending_change = Some(Instant::now() + CHANGE_QUIET);
        worker.thread.unpark();
    }
}

fn record_success() {
    if let Ok(mut slot) = WORKER.lock()
        && let Some(worker) = slot.as_mut().filter(|worker| worker.config.0 && worker.config.1)
    {
        worker.last_success = Some(Instant::now());
        worker.thread.unpark();
    }
}

fn worker_config() -> Option<(bool, bool, SyncChunkSize, Duration)> {
    WORKER.lock().ok()?.as_ref().map(|worker| worker.config)
}

// 调用者持有 RUN，目录登记与清空不能在读取途中改变目标。
pub fn refresh_dav_badge(root: &Path) {
    let badge = load_config(root).ok().and_then(|config| {
        db::with(|db| {
            db.dav_sync_state(&config.namespace)
                .and_then(|state| db.dav_badge(state.0))
        })?
        .ok()
        .flatten()
    });
    set_dav_badge(badge);
}

fn run() {
    let root = clip_store::paths::data_dir();
    if let Ok(_run) = RUN.lock() {
        refresh_dav_badge(&root);
    }
    let mut failures = 0usize;
    let mut retry = None;
    while let Some((available, enabled, size, _)) = worker_config() {
        let manual = WORKER
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|worker| worker.manual.clone());
        if let Some(request) = manual {
            if !available {
                finish_manual(&request, Err("WebDAV disabled"));
            } else if is_paused(Transport::Dav) {
                thread::park();
            } else if request.ready > Instant::now() {
                thread::park_timeout(request.ready.saturating_duration_since(Instant::now()));
            } else {
                // 手动投递等待现有轮次释放 RUN；不与登记、清空或设置页手动轮次并行。
                let result = RUN
                    .lock()
                    .map_err(|_| "WebDAV unavailable")
                    .and_then(|_guard| {
                        run_round_locked(&root, Transfer::Push, Some(size), Some(&request))
                    });
                if result == Ok(true) {
                    failures = 0;
                    retry = None;
                    record_success();
                }
                finish_manual(&request, result);
            }
            continue;
        }
        if !available || !enabled || is_paused(Transport::Dav) {
            failures = 0;
            retry = None;
            thread::park();
            continue;
        }
        let wait = {
            let mut slot = WORKER.lock().unwrap();
            let worker = slot.as_mut().unwrap();
            if !worker.config.0 || !worker.config.1 || worker.manual.is_some() {
                continue;
            }
            let now = Instant::now();
            let deadline = auto_deadline(
                worker.pending_change, worker.last_success, worker.config.3, retry, now,
            );
            if deadline > now {
                Some(deadline - now)
            } else {
                worker.pending_change = None;
                None
            }
        };
        if let Some(wait) = wait {
            thread::park_timeout(wait);
            continue;
        }
        match run_round(&root, Transfer::Both, None) {
            Ok(_) => {
                failures = 0;
                retry = None;
                record_success();
            }
            Err(PAUSED) => {}
            Err(_) => {
                if failures == 0 {
                    eprintln!("WebDAV 后台同步未完成，将自动重试");
                }
                let seconds = BACKOFF[failures];
                failures = (failures + 1).min(BACKOFF.len() - 1);
                retry = Some(Instant::now() + Duration::from_secs(seconds));
            }
        }
    }
}

fn finish_manual(request: &ManualRequest, result: Result<bool, &'static str>) {
    let mut worker = WORKER.lock().unwrap();
    let Some(worker) = worker.as_mut() else {
        return;
    };
    if result == Ok(true) {
        let _ = request.receipt.set(Instant::now());
        set_manual_dav(&request.ids, ManualDav::Uploaded);
    } else if result == Err(PAUSED) {
        set_manual_dav(&request.ids, ManualDav::Queued);
        return;
    } else if result != Err(INVALID_SELECTION) && worker.config.0 && request.retries < BACKOFF.len() {
        let next = worker.manual.as_mut().unwrap();
        next.ready = Instant::now() + Duration::from_secs(BACKOFF[request.retries]);
        next.retries += 1;
        set_manual_dav(&request.ids, ManualDav::Queued);
        return;
    } else {
        set_manual_dav(&request.ids, ManualDav::Failed);
    }
    worker.manual = None;
}

pub fn transfer(operation: Transfer, size: SyncChunkSize) -> Result<bool, &'static str> {
    let result = run_round(&clip_store::paths::data_dir(), operation, Some(size));
    if result == Ok(true) {
        record_success();
    }
    result
}

#[derive(Clone, Copy)]
pub enum RoundStatus {
    Complete,
    Incomplete,
}

pub fn configured_target() -> Option<(String, Option<RoundStatus>)> {
    let config = load_config(&clip_store::paths::data_dir()).ok()?;
    // 地址也用于「打开云端」，只允许原有的 HTTPS 端点约束。
    Endpoint::parse(&config.endpoint).ok()?;
    let status = db::with(|db| {
        let (target, _, _, _) = db.dav_sync_state(&config.namespace)?;
        db.last_dav_round(target)
    })?
    .ok()?;
    // 重启后残留的 running 并不代表当前仍在传输。
    let status = status.as_deref().map(|state| match state {
        "done" => RoundStatus::Complete,
        _ => RoundStatus::Incomplete,
    });
    Some((config.endpoint, status))
}

fn load_config(root: &Path) -> Result<Credentials, &'static str> {
    let bytes = sync_secret::load(root, Slot::Credentials).map_err(|_| "请先登记 WebDAV 目录")?;
    serde_json::from_slice(&bytes).map_err(|_| "同步凭据无法读取，请重新登记")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_request_waits_for_auto_and_reuses_its_confirmation() {
        let run = Mutex::new(());
        let auto = run.lock().unwrap();
        let mut pending = None;
        assert!(enqueue(&mut pending, vec![42], "folder".into()));
        assert!(run.try_lock().is_err());
        let mut db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.select_dav_root("folder", || Ok(())).unwrap();
        let mut card = clip_core::model::ClipItem::fresh(
            42,
            clip_core::model::Kind::Text,
            "text".into(),
            None,
            vec![],
            1,
            None,
            None,
        );
        db.insert_item(&mut card, "text").unwrap();
        db.start_sync_journal().unwrap();
        let state = db.dav_sync_state("folder").unwrap();
        let through = db::sync_records::dav_card_sequence(db.connection(), 42).unwrap().unwrap();
        assert!(!already_uploaded(Some(through), state.1));
        assert!(db.confirm_sync_push(state.0, through).unwrap());
        drop(auto);
        let _manual = run.try_lock().unwrap();
        assert_eq!(pending.take().unwrap().ids, [42]);
        assert!(already_uploaded(
            Some(through),
            db.dav_sync_state("folder").unwrap().1
        ));
    }

    #[test]
    fn manual_dav_seeds_only_selected_pictures_and_confirms_their_references() {
        use crate::{db::sync::prepare_manual_cards, sync_batch::Batch};
        let mut db = crate::open_sync_test_db(Path::new(":memory:")).unwrap();
        db.select_dav_root("folder", || Ok(())).unwrap();
        db.start_sync_journal().unwrap();
        db.set_attachment_scope(false).unwrap();
        db.connection().execute_batch("INSERT INTO asset(uid, sha256, kind, rel_path, mime, bytes, created_at, updated_at)
            VALUES('original', printf('%064x', 1), 1, 'images/a.png', 'image/png', 5, 1, 1),
                  ('thumb', printf('%064x', 2), 2, 'images/b.png', 'image/png', 4, 1, 1);
            INSERT INTO item(id, uid, kind, ts, updated_at) VALUES
                (41, 'confirmed', 0, 1, 1), (42, 'selected', 3, 1, 1),
                (43, 'local', 3, 1, 1), (44, 'file', 4, 1, 1), (45, 'text', 0, 1, 1);
            INSERT INTO meta(key, value, updated_at) VALUES('sync_private_attachment:selected', '1', 1);
            INSERT INTO item_image(item_uid, image_uid, thumb_uid, updated_at) VALUES
                ('selected', 'original', 'thumb', 1), ('local', 'original', NULL, 1);").unwrap();
        let (target, _, _, _) = db.dav_sync_state("folder").unwrap();
        let confirmed = db::sync_records::dav_card_sequence(db.connection(), 41).unwrap().unwrap();
        assert!(db.confirm_sync_push(target, confirmed).unwrap());
        let pending = pending_for_cursor(&db, &[41, 42, 44, 45], confirmed).unwrap();
        assert_eq!(pending, [42, 45]);
        assert_eq!(db::sync_records::dav_card_sequence(db.connection(), 42).unwrap(), None);
        let through = prepare_manual_cards(&db, &pending, confirmed).unwrap().unwrap();
        let batch = Batch::read_outgoing(&db, confirmed, SyncChunkSize::Mb20)
            .unwrap().unwrap().supported_prefix().unwrap();
        let changes: Vec<_> = batch.changes().iter()
            .map(|ch| (ch.entity.as_str(), ch.uid.as_str())).collect();
        assert_eq!(changes, [
            ("item", "text"), ("asset", "original"), ("asset", "thumb"),
            ("item", "selected"), ("image", "selected"),
        ]);
        let (count, visible) = db::sync_records::dav_pending_rows(db.connection(), confirmed, 2).unwrap();
        assert_eq!(count, changes.len());
        assert_eq!(visible.iter().map(|(entity, uid, _)| (entity.as_str(), uid.as_str())).collect::<Vec<_>>(), changes[..2]);
        assert_eq!(through, batch.cursor());
        assert_eq!(prepare_manual_cards(&db, &pending, confirmed).unwrap(), Some(through));
        assert_eq!(pending_for_cursor(&db, &[42], through - 1).unwrap(), [42]);
        assert!(db.confirm_sync_push(target, through).unwrap());
        assert!(pending_for_cursor(&db, &[41, 42, 44, 45], through).unwrap().is_empty());
        assert_eq!(db::sync_records::dav_pending_rows(db.connection(), through, 2).unwrap(), (0, vec![]));
        assert_eq!(db::sync_records::dav_card_sequence(db.connection(), 43).unwrap(), None);
    }

    #[test]
    fn repeated_clicks_do_not_replace_or_extend_the_single_dav_request() {
        let mut pending = None;
        assert!(enqueue(&mut pending, vec![42, 43], "folder".into()));
        let first = pending.clone();
        assert!(!enqueue(&mut pending, vec![42, 43], "folder".into()));
        assert!(!enqueue(&mut pending, vec![44], "folder".into()));
        assert!(pending == first);
    }

    #[test]
    fn sync_form_keeps_all_six_inputs_without_activating_them() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let legacy = [
            "https://old.example.test/dav/",
            "old account",
            "old password",
        ];
        save_draft(path, legacy).unwrap();
        let restored = form_at(path, "old device").unwrap();
        assert_eq!(
            restored.each_ref().map(|s| s.as_str()),
            [legacy[0], legacy[1], legacy[2], "", "old device", ""]
        );
        let fields = [
            "https://new.example.test/dav/ ",
            " 新账号 ",
            "app-password-test",
            "sync-password-test",
            "设备 草稿",
            "192.168.1.9:47821",
        ];
        save_form_at(path, fields).unwrap();
        assert_eq!(
            form_at(path, "old device")
                .unwrap()
                .each_ref()
                .map(|s| s.as_str()),
            fields
        );
        assert!(load_config(path).is_err());
        let protected = std::fs::read(path.join("sync/sync_draft.bin")).unwrap();
        assert!(fields.iter().all(|value| {
            !protected
                .windows(value.len())
                .any(|b| b == value.as_bytes())
        }));
        let cleared = [fields[0], fields[1], "", "", fields[4], ""];
        save_form_at(path, cleared).unwrap();
        assert_eq!(
            form_at(path, "old device")
                .unwrap()
                .each_ref()
                .map(|s| s.as_str()),
            cleared
        );
    }

    #[test]
    fn webdav_diagnostic_reports_stage_and_status_without_raw_error_data() {
        let stage = ("发布云端进度", "Publish cloud progress");
        let error = LogError::Stage(
            stage.0,
            stage.1,
            Box::new(LogError::Dav(DavError::Http(403))),
        );
        let details = failure_details(("上传", "Upload"), &error);
        assert_eq!(details.stage, stage);
        assert_eq!(details.http, Some(403));
        let details = failure_details(
            stage,
            &LogError::Database(rusqlite::Error::InvalidParameterName(
                "private input".into(),
            )),
        );
        assert_eq!(details.http, None);
        assert!(!format!("{details:?}").contains("private input"));
    }

    #[test]
    fn failed_test_keeps_latest_form_encrypted_without_registering_it() {
        let root = tempfile::tempdir().unwrap();
        let fields = [
            "http://example.test/dav/",
            "test account",
            "synthetic app password",
        ];
        assert_eq!(
            test_at(root.path(), fields, ""),
            Err("WebDAV 需要有效的 HTTPS 地址")
        );
        let restored = load_draft(root.path()).unwrap();
        assert_eq!(restored.each_ref().map(|s| s.as_str()), fields);
        let protected = std::fs::read(root.path().join("sync/dav_draft.bin")).unwrap();
        assert!(fields.iter().all(|value| {
            !protected
                .windows(value.len())
                .any(|b| b == value.as_bytes())
        }));
        assert!(load_config(root.path()).is_err());
        let updated = [fields[0], fields[1], "replacement password"];
        assert!(test_at(root.path(), updated, "").is_err());
        assert_eq!(
            load_draft(root.path())
                .unwrap()
                .each_ref()
                .map(|s| s.as_str()),
            updated
        );
    }
}

fn run_round(
    root: &Path,
    operation: Transfer,
    manual_size: Option<SyncChunkSize>,
) -> Result<bool, &'static str> {
    let _run = RUN.try_lock().map_err(|_| "同步正在运行，请稍后重试")?;
    run_round_locked(root, operation, manual_size, None)
}

fn run_round_locked(
    root: &Path,
    operation: Transfer,
    manual_size: Option<SyncChunkSize>,
    request: Option<&ManualRequest>,
) -> Result<bool, &'static str> {
    if is_paused(Transport::Dav) {
        return Err(PAUSED);
    }
    let config = load_config(root).inspect_err(|_| set_dav_badge(None))?;
    if config.namespace.len() != 64
        || !config
            .namespace
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        set_dav_badge(None);
        return Err("本机同步目录记录无效，请重新登记");
    }
    // 清空历史会停用目录。停用、缺凭据或换错目录，都不允许后台自行建立目标。
    let Some(size) = manual_size.or_else(|| {
        worker_config()
            .and_then(|(available, enabled, size, _)| (available && enabled).then_some(size))
    }) else {
        return Ok(false);
    };
    let endpoint = Endpoint::parse(&config.endpoint).map_err(|_| {
        set_dav_badge(None);
        "WebDAV 地址无效"
    })?;
    let credentials = (config.account.as_str(), config.app_password.as_str());
    if request.is_some_and(|request| request.namespace != config.namespace) {
        return Err("WebDAV 登记目录已更换");
    }
    let (state, task, through) = db::with(|db| {
        let state = db
            .dav_sync_state(&config.namespace)
            .inspect_err(|_| set_dav_badge(None))?;
        let through = if let Some(request) = request {
            if state.3 == "pull" {
                return Err(rusqlite::Error::InvalidQuery);
            }
            crate::db::sync::prepare_sync_journal(db)?;
            let Some(seq) = crate::db::sync::prepare_manual_cards(db, &request.ids, state.1)? else {
                return Ok(None);
            };
            Some(seq)
        } else {
            None
        };
        if already_uploaded(through, state.1) {
            return Ok(Some((state, None, through)));
        }
        // 恢复该目录的上次成功记录；本批次进度另由 active 发布。
        set_dav_badge(db.dav_badge(state.0)?);
        let task = db.begin_dav_round(state.0, &state.3)?;
        Ok::<_, rusqlite::Error>(Some((state, Some(task), through)))
    })
    .ok_or("无法打开本机数据库")?
    .map_err(|_| "无法开始本机同步任务，请检查登记状态")?
    .ok_or(INVALID_SELECTION)?;
    // 自动轮次已经确认了该卡时，不连接、不重发。
    let Some(task) = task else { return Ok(true) };
    let target = state.0;
    if let Some(request) = request {
        set_manual_dav(&request.ids, ManualDav::Sending);
    }
    let activity = Round::begin(Transport::Dav);
    let result = (|| {
        let _ = db::with(|db| db.dav_log("info", "开始 WebDAV 同步，读取云端密钥"));
        let keys = endpoint
            .unlock_existing(credentials, &config.sync_password)
            .map_err(|err| {
                record_failure(
                    &activity,
                    ("读取云端密钥", "Read cloud key"),
                    &LogError::Dav(err),
                );
                "无法连接 WebDAV 或同步口令不匹配"
            })?;
        if endpoint.namespace(&keys, &config.account) != config.namespace {
            record_failure(
                &activity,
                ("核对已登记目录", "Verify registered folder"),
                &LogError::Diverged,
            );
            return Err("云端目录的密钥已改变，请检查配置");
        }
        if activity.stop_requested() {
            return Err(PAUSED);
        }
        let (mut state, mut temp_files) = (state, Vec::new());
        let result = loop {
            let round = endpoint
                .sync_once(
                    credentials,
                    &keys,
                    size,
                    operation,
                    state.clone(),
                    &activity,
                    (through, &mut temp_files),
                )
                .map_err(|err| {
                    record_failure(
                        &activity,
                        ("处理本机同步任务", "Process local sync task"),
                        &err,
                    );
                    "同步未完成，已确认进度保留"
                })?;
            let result = if activity.stopped() {
                Err(PAUSED)
            } else if let Err(error) = &round.pushed {
                record_failure(&activity, ("上传批次", "Upload batch"), error);
                Err(upload_failure(error))
            } else if round.needs_retry() {
                match round.pulled {
                    Err(err) => record_failure(
                        &activity,
                        ("枚举云端进度", "List cloud progress"),
                        &LogError::Dav(err),
                    ),
                    Ok(peers) => {
                        if let Some(error) =
                            peers.iter().find_map(|(_, result)| result.as_ref().err())
                        {
                            record_failure(&activity, ("接收批次", "Receive batch"), error);
                        }
                    }
                }
                Err("同步未完成，已确认进度保留")
            } else {
                if let Err(error) = &round.code_marks {
                    record_failure(&activity, ("同步代码标记", "Sync code marks"), error);
                    Err("代码标记同步未完成，正文进度已保留")
                } else {
                    Ok(round.pushed.unwrap_or(false))
                }
            };
            let Some(through) = through else { break result };
            if !result? {
                return Err("所选卡片尚未确认上传");
            }
            let after = db::with(|db| db.dav_sync_state(&config.namespace))
                .and_then(Result::ok)
                .ok_or("无法读取本机上传进度")?
                .1;
            if after >= through {
                break result;
            }
            if after <= state.1 {
                return Err("本机上传进度未推进");
            }
            state.1 = after;
        };
        if result.is_ok() {
            endpoint.clean_head_temps(credentials, temp_files, &activity);
            activity.complete();
        }
        result
    })();
    db::with(|db| {
        db.finish_dav_round(task, result.is_err())?;
        set_dav_badge(db.dav_badge(target)?);
        let _ = db.dav_log(if result.is_ok() { "info" } else { "error" },
            if result.is_ok() { "WebDAV 同步完成" } else { "WebDAV 同步未完成" });
        Ok::<_, rusqlite::Error>(())
    })
    .ok_or("无法打开本机数据库")?
    .map_err(|_| "无法保存本机同步任务")?;
    result
}

pub const ATTACHMENT_REJECTED: &str = "WebDAV 拒绝附件分块（HTTP 413），已确认进度保留";
pub const ATTACHMENT_FAILED: &str = "附件上传失败，已确认进度保留";
pub const PUBLISH_FAILED: &str = "WebDAV 上传未确认，已确认进度保留";

fn upload_failure(error: &LogError) -> &'static str {
    match error {
        LogError::Attachment(cause) if failure_details(("", ""), cause).http == Some(413) => {
            ATTACHMENT_REJECTED
        }
        LogError::Attachment(_) => ATTACHMENT_FAILED,
        _ => PUBLISH_FAILED,
    }
}

pub(super) fn diagnostic_text(error: &LogError) -> String {
    let failure = failure_details(("WebDAV 同步", "WebDAV sync"), error);
    diagnostic(&failure)
}

fn diagnostic(failure: &Failure) -> String {
    let text = format!("{}：{}", failure.stage.0, failure.reason.0);
    match failure.http {
        Some(status) => format!("{text}（HTTP {status}）"),
        None => text,
    }
}

fn record_failure(activity: &Round, stage: (&'static str, &'static str), error: &LogError) {
    let failure = failure_details(stage, error);
    // 只持久化静态说明和 HTTP 状态，不保存底层错误原文。
    let text = diagnostic(&failure);
    let _ = db::with(|db| db.dav_log("error", &text));
    eprintln!("WebDAV {text}");
    activity.fail(failure);
}

fn failure_details(stage: (&'static str, &'static str), error: &LogError) -> Failure {
    let reason = match error {
        LogError::Stage(zh, en, cause) => return failure_details((zh, en), cause),
        LogError::Attachment(cause) => {
            return failure_details(("上传文件附件", "Upload file attachment"), cause);
        }
        LogError::Dav(DavError::Cooldown(status)) => {
            return Failure {
                stage,
                reason: (
                    DAV_COOLDOWN,
                    "WebDAV is rate-limited or temporarily unavailable. Try again later",
                ),
                http: Some(*status),
            };
        }
        LogError::Dav(DavError::Http(status)) => {
            return Failure {
                stage,
                reason: ("服务器未接受请求", "Server did not accept the request"),
                http: Some(*status),
            };
        }
        LogError::Dav(DavError::Transport) => {
            ("网络请求未完成", "Network request did not complete")
        }
        LogError::Dav(DavError::Limit) | LogError::Batch(super::sync_batch::Error::Limit) => {
            ("超出大小上限", "Size limit exceeded")
        }
        LogError::Dav(DavError::Unlock(_)) => ("口令校验未通过", "Passphrase verification failed"),
        LogError::Object(_) => ("附件读取或校验失败", "Object read or verification failed"),
        LogError::DbUnavailable
        | LogError::Database(_)
        | LogError::Batch(super::sync_batch::Error::Db(_)) => (
            "无法读取或保存本机数据",
            "Could not read or save local data",
        ),
        LogError::Diverged => ("本机和云端进度不一致", "Local and cloud progress differ"),
        _ => ("同步数据校验失败", "Sync data verification failed"),
    };
    Failure {
        stage,
        reason,
        http: None,
    }
}
