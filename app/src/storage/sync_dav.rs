//! WebDAV 请求边界：仅 HTTPS、固定目录、有界响应和限流冷却。
#![allow(dead_code)]

use crate::storage::db::sync::incoming::IncomingDbExt as _;
use crate::storage::db::sync::SyncDbExt as _;
use clip_store::settings::SyncChunkSize;
use clip_store::db;
use crate::storage::db::sync::incoming::image_object;
use super::sync_batch;
use super::sync_batch::Batch;
use super::sync_crypto;
use super::sync_crypto::KeyFile;
use super::sync_crypto::Keys;
use super::sync_crypto::Kind;
use super::sync_object::ImageObject;
use super::sync_object::ObjectStore;
use super::sync_object::object_name;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
};
use url::Url;
use zeroize::Zeroizing;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Endpoint,
    Path,
    Credentials,
    Limit,
    Transport,
    Cooldown(u32),
    KeyFile,
    Listing,
    Unlock(super::sync_crypto::Error),
    Http(u32),
}

fn probe_existing<T>(
    existing: Result<T, Error>,
    folder: impl FnOnce() -> Result<(), Error>,
) -> Result<bool, Error> {
    match existing {
        Ok(_) => Ok(true),
        Err(Error::Http(404)) => folder().map(|()| false),
        Err(err) => Err(err),
    }
}

type Cooldowns = BTreeMap<String, (Instant, u32)>;
static COOLDOWNS: LazyLock<Mutex<Cooldowns>> = LazyLock::new(Mutex::default);
static CONTROL_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    agent_builder(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .build()
});
static CHUNK_AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| agent_builder(Duration::from_secs(120)).build());

fn agent_builder(io_timeout: Duration) -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(io_timeout)
        .timeout_write(io_timeout)
        .redirects(0)
        .user_agent("ClipLine")
}

fn retry_after(value: Option<&str>, now: SystemTime) -> Duration {
    let seconds = value.and_then(|value| {
        let value = value.trim();
        value.parse::<u64>().ok().or_else(|| {
            let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
            Some(
                SystemTime::from(date)
                    .duration_since(now)
                    .unwrap_or_default()
                    .as_secs(),
            )
        })
    });
    Duration::from_secs(seconds.unwrap_or(60).clamp(1, 86_400))
}

#[derive(Clone)]
pub struct Endpoint(Url);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProbeResult {
    FolderReachable,
    NoKeyFile,
    KeyVerified,
}

pub(super) static RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Endpoint {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let mut url = Url::parse(raw).map_err(|_| Error::Endpoint)?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Endpoint);
        }
        if !url.path().ends_with('/') {
            url.path_segments_mut()
                .map_err(|_| Error::Endpoint)?
                .push("");
        }
        Ok(Self(url))
    }

    fn target(&self, segments: &[&str], directory: bool) -> Result<Url, Error> {
        if segments.iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || matches!(*s, "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        }) {
            return Err(Error::Path);
        }
        let mut url = self.0.clone();
        if !segments.is_empty() {
            let mut path = url.path_segments_mut().map_err(|_| Error::Path)?;
            path.pop_if_empty();
            path.extend(segments.iter().copied());
            if directory {
                path.push("");
            }
        }
        Ok(url)
    }

    /// 多设备首次连接同一目录时，只允许一份 keyfile 成功创建；其他设备重读赢家的盐。
    pub fn unlock_or_initialize(
        &self,
        credentials: (&str, &str),
        password: &str,
    ) -> Result<Keys, Error> {
        unlock_with(password, |method, body| {
            self.request_bounded(method, &["keyfile.json"], credentials, body, 4096)
        })
    }

    pub(super) fn unlock_existing(
        &self,
        credentials: (&str, &str),
        password: &str,
    ) -> Result<Keys, Error> {
        let bytes = self.request_bounded(Method::Get, &["keyfile.json"], credentials, &[], 4096)?;
        serde_json::from_slice::<KeyFile>(&bytes)
            .map_err(|_| Error::KeyFile)?
            .unlock(password)
            .map_err(Error::Unlock)
    }

    pub(super) fn probe(
        &self,
        credentials: (&str, &str),
        password: Option<&str>,
    ) -> Result<ProbeResult, Error> {
        let folder = || {
            self.request_bounded(Method::Probe, &[], credentials, &[], 64 * 1024)
                .map(|_| ())
        };
        match password {
            None => folder().map(|()| ProbeResult::FolderReachable),
            Some(password) => probe_existing(self.unlock_existing(credentials, password), folder)
                .map(|verified| {
                    if verified {
                        ProbeResult::KeyVerified
                    } else {
                        ProbeResult::NoKeyFile
                    }
                }),
        }
    }

    pub(super) fn namespace(&self, keys: &Keys, account: &str) -> String {
        keys.dav_namespace(self.0.as_str(), account)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// 一次后台调用；仅已启用的根目录可运行，不接收外部提供的水位。
    // 调用方持有 RUN，从加载凭据起与配置切换、清空和其他轮次互斥。
    pub(super) fn sync_once(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        operation: super::sync_worker::Transfer,
        (target, after, device, direction): (i64, i64, String, String),
        activity: &super::sync_activity::Round,
        through: Option<i64>,
    ) -> Result<SyncRound, LogError> {
        use super::{sync_activity::Phase, sync_worker::Transfer};
        let root = self.namespace(keys, credentials.0);
        db::with(crate::storage::db::sync::prepare_sync_journal)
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
                                        let target =
                                            db::with(|db| db.dav_pull_target(&root, &sender))
                                                .ok_or(LogError::DbUnavailable)?
                                                .map_err(LogError::Database)?;
                                        self.pull_into_db(
                                            credentials,
                                            keys,
                                            &sender,
                                            target,
                                            head,
                                            activity,
                                        )
                                    });
                            (sender, pull)
                        })
                        .collect()
                })
            };
        Ok(SyncRound { pushed, pulled })
    }

    fn push_next(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        (target, after, device, through): (i64, i64, &str, Option<i64>),
        activity: &super::sync_activity::Round,
        reuse_verified: bool,
    ) -> Result<bool, LogError> {
        let batch = db::with(|db| Batch::read_outgoing(db, after, SyncChunkSize::Mb20))
            .ok_or(LogError::DbUnavailable)?
            .map_err(|err| LogError::Batch(err).at("读取待传批次", "Read pending batch"))?;
        let cursor = if let Some(mut batch) = batch {
            // 手动选卡优先跑到目标水位；不能乱序跳过此前的日志与附件依赖。
            if let Some(seq) = through { batch.cap_at(seq); }
            self.push_outgoing(
                credentials,
                keys,
                size,
                target,
                device,
                activity,
                reuse_verified,
                batch,
            )?
        } else {
            // 旧版可能已写入仅含文件卡的日志，但还没保存水位。
            let has_legacy_tail = db::with(|db| db.next_sync_change(after, 0))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
                .is_some();
            if !has_legacy_tail {
                return Ok(false);
            }
            let previous = match self.fetch_log(credentials, keys, device, after) {
                Err(LogError::Dav(Error::Http(404))) => return Ok(false),
                result => result?,
            };
            if !Self::matches_history(&previous)? {
                return Err(LogError::Diverged);
            }
            self.publish_head(credentials, keys, device, after, previous.cursor())?
        };
        let confirm_stage =
            |err: LogError| err.at("保存本机上传进度", "Save local upload progress");
        if !db::with(|db| db.confirm_sync_push(target, cursor))
            .ok_or_else(|| confirm_stage(LogError::DbUnavailable))?
            .map_err(|err| confirm_stage(LogError::Database(err)))?
        {
            return Err(confirm_stage(LogError::Diverged));
        }
        clip_store::hooks::reload_from_disk();
        activity.committed(super::sync_activity::Phase::Push);
        let _ = db::with(|db| db.dav_log("info", "云端进度已回读，本机批次水位已保存"));
        Ok(true)
    }

    fn push_outgoing(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        target: i64,
        device: &str,
        activity: &super::sync_activity::Round,
        reuse_verified: bool,
        batch: Batch,
    ) -> Result<i64, LogError> {
        let mut batch = batch
            .supported_prefix()
            .map_err(|err| LogError::Apply(err).at("校验待传变更", "Validate pending changes"))?;
        let root = clip_store::paths::data_dir();
        let image_stage = |err: LogError| err.at("准备或上传图片", "Prepare or upload images");
        let mut staged = BTreeSet::new();
        for (index, change) in batch.changes().iter().enumerate() {
            let Some(object) = image_object(change).map_err(LogError::Apply)? else {
                continue;
            };
            if !staged.insert(object.clone()) {
                continue;
            }
            let result = self.push_object(
                credentials,
                keys,
                &root,
                target,
                &object.sha,
                object.bytes,
                size,
                activity,
                reuse_verified,
                |store| {
                    use std::io::Seek;
                    let mut file = object.open_source(&root)?;
                    object.verify_format(&mut file)?;
                    file.rewind().map_err(|_| sync_crypto::Error::Io)?;
                    store.stage(file, object.bytes, &object.sha)?;
                    Ok(())
                },
            );
            if let Err(err) = result {
                let error = LogError::Attachment(Box::new(image_stage(err)));
                // 图片卡正文必须与后续资源、引用一同保留，不能只发布空卡。
                let prefix = batch.changes()[..index]
                    .iter()
                    .position(|entry| {
                        entry.entity == "item"
                            && entry.op == "put"
                            && serde_json::from_str::<serde_json::Value>(&entry.payload).is_ok_and(
                                |payload| {
                                    payload
                                        .get("value")
                                        .unwrap_or(&payload)
                                        .get("kind")
                                        .and_then(|kind| kind.as_i64())
                                        == Some(3)
                                },
                            )
                    })
                    .unwrap_or(index);
                if prefix == 0 {
                    return Err(error);
                }
                batch.truncate(prefix);
                return self.publish_batch(credentials, keys, device, &batch, SyncChunkSize::Mb20);
            }
        }
        db::with(|db| db.dav_log("info", "上传依赖已备齐，开始发布批次日志和云端进度"))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        self.publish_batch(credentials, keys, device, &batch, SyncChunkSize::Mb20)
    }

    fn matches_history(previous: &Batch) -> Result<bool, LogError> {
        db::with(|db| db.matches_sync_history(previous.changes()))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)
    }

    /// 日志块的发布原语。调用方先确认对象块已存在，再提交日志；此处不更新 head 或 SQLite 水位。
    pub(super) fn publish_log(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        batch: &Batch,
        size: SyncChunkSize,
    ) -> Result<i64, LogError> {
        let wire = batch.seal(keys, device, size).map_err(LogError::Batch)?;
        for dir in [&["logs"][..], &["logs", device][..]] {
            match self.request_bounded(Method::CreateDirectory, dir, credentials, &[], 4096) {
                Ok(_) | Err(Error::Http(405)) => {}
                Err(error) => return Err(LogError::Dav(error)),
            }
        }
        publish_log_checked(
            keys,
            device,
            batch,
            &wire,
            Self::matches_history,
            |method, body| {
                // 已发布的块可能使用了先前较大的上传档位。
                let limit = if matches!(method, Method::Get) {
                    SyncChunkSize::Mb20
                } else {
                    size
                };
                self.log_request(credentials, device, batch.after(), limit, method, body)
            },
        )
    }

    /// 每个设备只能有一个发布者。调用前须确认对象已上传；返回值才可写入本地水位。
    pub(super) fn publish_batch(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        batch: &Batch,
        size: SyncChunkSize,
    ) -> Result<i64, LogError> {
        let cursor = self
            .publish_log(credentials, keys, device, batch, size)
            .map_err(|err| err.at("写入批次日志", "Write batch log"))?;
        self.publish_head(credentials, keys, device, batch.after(), cursor)
    }

    fn publish_head(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        after: i64,
        cursor: i64,
    ) -> Result<i64, LogError> {
        let name = head_name(device)?;
        let path = ["heads", &name];
        update_head(
            keys,
            device,
            after,
            cursor,
            || self.read_head_wire(&path, credentials),
            |wire| {
                for folder in ["heads", "tmp"] {
                    match self.request_bounded(
                        Method::CreateDirectory,
                        &[folder],
                        credentials,
                        &[],
                        HEAD_LIMIT,
                    ) {
                        Ok(_) | Err(Error::Http(405)) => {}
                        Err(error) => {
                            return Err(LogError::Dav(error)
                                .at("创建进度目录", "Create progress directory"));
                        }
                    }
                }
                // 每次加密都有新 nonce，借它命名暂存文件，不暴露正文。
                let temp_name: String = wire[..24].iter().map(|b| format!("{b:02x}")).collect();
                let temp = ["tmp", &temp_name];
                self.request_bounded(Method::CreateFile, &temp, credentials, wire, HEAD_LIMIT)
                    .map_err(|err| {
                        LogError::Dav(err).at("写入进度暂存文件", "Write temporary progress file")
                    })?;
                self.request_bounded(
                    Method::MoveReplace(&path),
                    &temp,
                    credentials,
                    &[],
                    HEAD_LIMIT,
                )
                .map(|_| ())
                .map_err(LogError::Dav)
            },
            |wire| {
                self.request_bounded(Method::Put, &path, credentials, wire, HEAD_LIMIT)
                    .map(|_| ())
            },
        )
        .map_err(|err| err.at("发布或核对云端进度", "Publish or verify cloud progress"))?;
        Ok(cursor)
    }

    pub(super) fn head_cursor(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
    ) -> Result<i64, LogError> {
        let name = head_name(device)?;
        read_head(keys, device, || {
            self.read_head_wire(&["heads", &name], credentials)
        })
    }

    fn read_head_wire(&self, path: &[&str], credentials: (&str, &str)) -> Result<Vec<u8>, Error> {
        self.request_bounded(Method::Get, path, credentials, &[], HEAD_LIMIT)
    }

    /// 只从服务器响应中取设备名，实际 GET 始终重新构造固定根路径。
    pub(super) fn list_heads(&self, credentials: (&str, &str)) -> Result<Vec<String>, Error> {
        let path = ["heads"];
        let collection = self.target(&path, true)?;
        match self.request_bounded(Method::List, &path, credentials, &[], LIST_LIMIT) {
            Ok(xml) => parse_heads(&collection, &xml),
            Err(Error::Http(404)) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// 固定本轮所见的远端水位；网络请求不持有数据库锁。
    pub(super) fn pull_into_db(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        target: i64,
        head: i64,
        activity: &super::sync_activity::Round,
    ) -> Result<i64, LogError> {
        let after = db::with(|db| db.sync_pull_cursor(target, device))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Apply)?;
        walk_logs(
            after,
            head,
            |cursor| {
                if activity.stop_requested() {
                    return Err(LogError::Paused);
                }
                self.fetch_log(credentials, keys, device, cursor)
            },
            |batch| {
                let root = clip_store::paths::data_dir();
                let images = batch_images(batch)?;
                for object in &images {
                    let target = root.join(object.relative_path());
                    object.reuse_local(&root);
                    let layout = if target.exists() {
                        None
                    } else {
                        self.read_layout(credentials, keys, &object_name(keys, &object.sha))?
                    };
                    ensure_image(object, &target, layout, |size| {
                        self.pull_object(credentials, keys, &root, &target, object, size, activity)
                    })?;
                }
                db::with(|db| db.apply_sync_batch_with_images(target, device, batch, &images))
                    .ok_or(LogError::DbUnavailable)?
                    .map_err(LogError::Apply)?;
                // 即使 LAN 已带来同一张卡，云端拉取的确认水位也会改变角标。
                clip_store::hooks::reload_from_disk();
                activity.committed(super::sync_activity::Phase::Pull);
                Ok(())
            },
        )
    }

    /// 下载指定水位的日志，认证成功才交给入站应用。缺块不是已同步。
    fn fetch_log(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
        after: i64,
    ) -> Result<Batch, LogError> {
        let size = SyncChunkSize::Mb20;
        let wire = self
            .log_request(credentials, device, after, size, Method::Get, &[])
            .map_err(LogError::Dav)?;
        Batch::open(keys, device, after, size, &wire).map_err(LogError::Batch)
    }

    fn log_request(
        &self,
        credentials: (&str, &str),
        device: &str,
        after: i64,
        size: SyncChunkSize,
        method: Method<'_>,
        body: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let name = format!("{after}.log.enc");
        let path = ["logs", device, &name];
        self.request_bounded(
            method,
            &path,
            credentials,
            body,
            sync_batch::wire_limit(size),
        )
    }

    /// 上传已暂存的对象。已有块只读回校验，不覆盖；整个对象齐备后才能发布引用。
    fn push_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: i64,
        sha: &[u8; 32],
        length: u64,
        size: SyncChunkSize,
        activity: &super::sync_activity::Round,
        reuse_verified: bool,
        stage: impl FnOnce(&ObjectStore<'_>) -> Result<(), sync_crypto::Error>,
    ) -> Result<(), LogError> {
        let id = object_name(keys, sha);
        let hash: String = sha.iter().map(|b| format!("{b:02x}")).collect();
        let persist_plan = |size| {
            db::with(|db| db.plan_dav_object(target, &id, &hash, length, size))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
        };
        let layout = match self.read_layout(credentials, keys, &id) {
            Ok(layout) => layout,
            Err(err) => {
                persist_plan(size)?;
                let detail = super::sync_worker::diagnostic_text(&err);
                let _ = db::with(|db| {
                    db.dav_object_state(target, &hash, size.wire_bytes(), "failed", Some(&detail))
                });
                return Err(err);
            }
        };
        let size = layout.unwrap_or(size);
        if !sync_crypto::fits_object(length, size) {
            return Err(LogError::Object(sync_crypto::Error::Limit));
        }
        persist_plan(size)?;
        let total = sync_crypto::chunk_count(length, size);
        activity.chunks(Some((0, total)));
        let object_state = |state, error| {
            db::with(|db| db.dav_object_state(target, &hash, size.wire_bytes(), state, error))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
        };
        let result = (|| {
            let store = ObjectStore::new(root, keys, size);
            if !store.has_object(sha) {
                stage(&store).map_err(LogError::Object)?;
            }
            object_state("uploading", None)?;
            self.upload_chunks(
                credentials,
                keys,
                &store,
                (target, &hash, &id),
                sha,
                length,
                size,
                reuse_verified,
                |done| activity.chunks(Some((done, total))),
            )?;
            if layout.is_none() {
                self.publish_layout(credentials, keys, &id, size)?;
            }
            Ok(())
        })();
        activity.chunks(None);
        match result {
            Ok(()) => object_state("verified", None),
            Err(err) => {
                let detail = super::sync_worker::diagnostic_text(&err);
                let _ = object_state("failed", Some(detail.as_str()));
                Err(err)
            }
        }
    }

    fn upload_chunks(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        store: &ObjectStore<'_>,
        (target, hash, id): (i64, &str, &str),
        sha: &[u8; 32],
        length: u64,
        size: SyncChunkSize,
        reuse_verified: bool,
        checked: impl Fn(u64),
    ) -> Result<(), LogError> {
        store
            .read_into(std::io::sink(), length, sha)
            .map_err(LogError::Object)?;
        for path in [&["objects"][..], &["objects", &id[..2]][..]] {
            match self.request_bounded(Method::CreateDirectory, path, credentials, &[], HEAD_LIMIT)
            {
                Ok(_) | Err(Error::Http(405)) => {}
                Err(error) => {
                    return Err(LogError::Dav(error).at("创建附件目录", "Create object directory"));
                }
            }
        }
        transfer_object(keys, std::io::sink(), sha, length, size, |index, limit| {
            let name = format!("{id}-{}-{index}.bin", size.layout());
            let path = ["objects", &id[..2], &name];
            let state = |state, error| {
                db::with(|db| {
                    db.dav_chunk_state(target, hash, size.wire_bytes(), index, state, error)
                })
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)
            };
            // 本机分块已完整校验。同一目标下已回读过的块在手动重试时直接复用。
            if reuse_verified
                && db::with(|db| {
                    db.verified_dav_chunk(target, hash, id, size.wire_bytes(), index, limit)
                })
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
            {
                checked(u64::from(index) + 1);
                return store
                    .read_chunk(sha, index, limit)
                    .map_err(LogError::Object);
            }
            state("checking", None)?;
            let result = resume_object_chunk(
                || self.read_object_chunk(credentials, &path, limit),
                || {
                    state("uploading", None)?;
                    let wire = store
                        .read_chunk(sha, index, limit)
                        .map_err(LogError::Object)?;
                    if wire.len() != limit {
                        return Err(LogError::Object(sync_crypto::Error::Limit));
                    }
                    self.request_bounded(Method::CreateFile, &path, credentials, &wire, limit)
                        .map_err(LogError::Dav)?;
                    self.read_object_chunk(credentials, &path, limit)
                },
            )
            .and_then(|wire| {
                verify_chunk(keys, sha, size, index, limit, &wire)?;
                Ok(wire)
            });
            match result {
                Ok(wire) => {
                    state("verified", None)?;
                    checked(u64::from(index) + 1);
                    Ok(wire)
                }
                Err(err) => {
                    let detail = super::sync_worker::diagnostic_text(&err);
                    let _ = state("failed", Some(detail.as_str()));
                    Err(err)
                }
            }
        })
    }

    fn read_layout(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        id: &str,
    ) -> Result<Option<SyncChunkSize>, LogError> {
        let name = format!("{id}.layout.enc");
        match self.request_bounded(
            Method::Get,
            &["objects", &id[..2], &name],
            credentials,
            &[],
            HEAD_LIMIT,
        ) {
            Ok(wire) => decode_layout(keys, id, &wire).map(Some),
            Err(Error::Http(404)) => Ok(None),
            Err(err) => Err(LogError::Dav(err)),
        }
        .map_err(|err| err.at("读取附件分块布局", "Read object layout"))
    }

    fn publish_layout(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        id: &str,
        size: SyncChunkSize,
    ) -> Result<(), LogError> {
        let SyncChunkSize::Kib(kib) = size else {
            return Ok(());
        };
        let name = format!("{id}.layout.enc");
        let context = layout_context(id);
        let wire = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &kib.to_be_bytes(),
                HEAD_LIMIT,
            )
            .map_err(LogError::Object)?;
        let result = self.request_bounded(
            Method::CreateFile,
            &["objects", &id[..2], &name],
            credentials,
            &wire,
            HEAD_LIMIT,
        );
        let publish_error = match result {
            Ok(_) => None,
            Err(err @ (Error::Http(412) | Error::Transport)) => Some(err),
            Err(err) => {
                return Err(LogError::Dav(err).at("发布附件分块布局", "Publish object layout"));
            }
        };
        // 并发上传同一对象时，先完成的布局获胜；布局只在验证全部块后发布。
        if self.read_layout(credentials, keys, id)?.is_some() {
            return Ok(());
        }
        Err(publish_error
            .map(LogError::Dav)
            .unwrap_or(LogError::Head)
            .at("发布附件分块布局", "Publish object layout"))
    }

    /// 下载写入同目录临时文件，校验完整哈希后才落盘，不覆盖既有文件。
    pub(super) fn pull_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: &Path,
        object: &ImageObject,
        size: SyncChunkSize,
        activity: &super::sync_activity::Round,
    ) -> Result<(), LogError> {
        self.pull_verified_object(
            credentials,
            keys,
            root,
            target,
            &object.sha,
            object.bytes,
            size,
            Some(activity),
            |file| object.verify_format(file),
        )
    }

    fn pull_verified_object(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &Path,
        target: &Path,
        sha: &[u8; 32],
        bytes: u64,
        size: SyncChunkSize,
        activity: Option<&super::sync_activity::Round>,
        verify: impl FnOnce(&mut tempfile::NamedTempFile) -> Result<(), sync_crypto::Error>,
    ) -> Result<(), LogError> {
        let io = |_| LogError::Object(sync_crypto::Error::Io);
        let parent = target
            .parent()
            .ok_or(LogError::Object(sync_crypto::Error::Io))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
        let id = object_name(keys, sha);
        let total = sync_crypto::chunk_count(bytes, size);
        let show = |chunks| {
            if let Some(activity) = activity {
                activity.chunks(chunks);
            }
        };
        show(Some((0, total)));
        let result = receive_object(
            keys,
            root,
            &mut tmp,
            sha,
            bytes,
            size,
            |index, limit| {
                let name = format!("{id}-{}-{index}.bin", size.layout());
                self.read_object_chunk(credentials, &["objects", &id[..2], &name], limit)
            },
            |index| show(Some((u64::from(index) + 1, total))),
        );
        show(None);
        result?;
        use std::io::Seek;
        tmp.rewind().map_err(io)?;
        verify(&mut tmp).map_err(LogError::Object)?;
        tmp.as_file().sync_all().map_err(io)?;
        tmp.persist_noclobber(target)
            .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
        Ok(())
    }

    fn read_object_chunk(
        &self,
        credentials: (&str, &str),
        path: &[&str],
        limit: usize,
    ) -> Result<Vec<u8>, LogError> {
        self.request_bounded(Method::Get, path, credentials, &[], limit)
            .map_err(LogError::Dav)
    }

    /// DELETE 不在此接口；只访问由调用方验证的当前同步根目录。
    pub fn request(
        &self,
        method: Method,
        path: &[&str],
        credentials: (&str, &str),
        body: &[u8],
        limit: clip_store::settings::SyncChunkSize,
    ) -> Result<Vec<u8>, Error> {
        self.request_bounded(method, path, credentials, body, limit.wire_bytes())
    }

    fn request_bounded(
        &self,
        method: Method,
        path: &[&str],
        credentials: (&str, &str),
        body: &[u8],
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        if body.len() > max {
            return Err(Error::Limit);
        }
        if credentials.0.is_empty()
            || credentials.1.is_empty()
            || [credentials.0, credentials.1]
                .iter()
                .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
        {
            return Err(Error::Credentials);
        }
        if path.is_empty() && !matches!(method, Method::List | Method::Probe) {
            return Err(Error::Path);
        }
        if !body.is_empty() && !matches!(method, Method::Put | Method::CreateFile) {
            return Err(Error::Path);
        }
        let body = if matches!(method, Method::List | Method::Probe) {
            b"<propfind xmlns=\"DAV:\"><prop><resourcetype/></prop></propfind>".as_slice()
        } else {
            body
        };
        let target = self.target(
            path,
            matches!(method, Method::List | Method::CreateDirectory),
        )?;
        let agent = if matches!(path, ["objects", _, name] if name.ends_with(".bin")) {
            &*CHUNK_AGENT
        } else {
            &*CONTROL_AGENT
        };
        self.execute(agent, method, &target, credentials, body, max)
    }

    fn execute(
        &self,
        agent: &ureq::Agent,
        method: Method<'_>,
        target: &Url,
        credentials: (&str, &str),
        body: &[u8],
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        // 同一服务器的测试、手动和后台请求共用冷却，不因换路径或建新 Endpoint 绕过。
        let origin = target.origin().ascii_serialization();
        {
            let mut limits = COOLDOWNS.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            limits.retain(|_, (until, _)| *until > now);
            if let Some((_, status)) = limits.get(&origin) {
                return Err(Error::Cooldown(*status));
            }
        }
        let plain = Zeroizing::new(format!("{}:{}", credentials.0, credentials.1));
        let mut auth = Zeroizing::new(String::from("Basic "));
        BASE64.encode_string(plain.as_bytes(), &mut auth);
        let mut request = agent
            .request(method.verb(), target.as_str())
            .set("Authorization", &auth);
        request = match method {
            Method::List | Method::Probe => request
                .set(
                    "Depth",
                    if matches!(method, Method::List) {
                        "1"
                    } else {
                        "0"
                    },
                )
                .set("Content-Type", "application/xml; charset=utf-8"),
            Method::Put => request.set("Content-Type", "application/octet-stream"),
            Method::CreateFile => request
                .set("Content-Type", "application/octet-stream")
                .set("If-None-Match", "*"),
            Method::Move(destination) | Method::MoveReplace(destination) => {
                if destination.is_empty() {
                    return Err(Error::Path);
                }
                request
                    .set("Destination", self.target(destination, false)?.as_str())
                    .set(
                        "Overwrite",
                        if matches!(method, Method::MoveReplace(_)) {
                            "T"
                        } else {
                            "F"
                        },
                    )
            }
            _ => request,
        };
        let result = if !body.is_empty() || matches!(method, Method::Put | Method::CreateFile) {
            request.send_bytes(body)
        } else {
            request.call()
        };
        let response = match result {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                // 不输出 ureq 错误原文，避免带入 URL 或服务端内容。
                eprintln!("WebDAV {} {target} 请求失败：{:?}", method.verb(), error.kind());
                return Err(Error::Transport);
            }
        };
        let status = u32::from(response.status());
        if matches!(status, 429 | 503) {
            let delay = retry_after(response.header("Retry-After"), SystemTime::now());
            COOLDOWNS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(origin, (Instant::now() + delay, status));
            eprintln!("WebDAV {} {target} HTTP {status}：暂停请求 {} 秒", method.verb(), delay.as_secs());
            return Err(Error::Cooldown(status));
        }
        if !method.accepts(status) {
            // target 只来自已验证的 HTTPS 地址和协议路径，不含认证信息或查询串。
            eprintln!("WebDAV {} {target} HTTP {status}", method.verb());
            if let Method::Move(destination) | Method::MoveReplace(destination) = method {
                eprintln!("WebDAV MOVE 目标地址 {}", self.target(destination, false)?);
            }
            return Err(Error::Http(status));
        }
        read_response(response, max).inspect_err(|error| {
            eprintln!("WebDAV {} {target} HTTP {status} 读取响应失败：{error:?}", method.verb());
        })
    }
}

fn batch_images(batch: &Batch) -> Result<BTreeSet<ImageObject>, LogError> {
    let mut images = BTreeSet::new();
    for change in batch.changes() {
        images.extend(image_object(change).map_err(LogError::Apply)?);
    }
    Ok(images)
}

fn ensure_image(
    object: &ImageObject,
    target: &Path,
    layout: Option<SyncChunkSize>,
    download: impl FnMut(SyncChunkSize) -> Result<(), LogError>,
) -> Result<(), LogError> {
    match std::fs::File::open(target) {
        Ok(mut file) => {
            use std::io::Seek;
            object.verify_format(&mut file).map_err(LogError::Object)?;
            file.rewind()
                .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
            return object.verify(file).map_err(LogError::Object);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(LogError::Object(sync_crypto::Error::Io)),
    }
    std::fs::create_dir_all(
        target
            .parent()
            .ok_or(LogError::Object(sync_crypto::Error::Io))?,
    )
    .map_err(|_| LogError::Object(sync_crypto::Error::Io))?;
    pull_at_available_size(object.bytes, layout, download)
}

fn pull_at_available_size(
    bytes: u64,
    layout: Option<SyncChunkSize>,
    mut download: impl FnMut(SyncChunkSize) -> Result<(), LogError>,
) -> Result<(), LogError> {
    if let Some(size) = layout {
        return download(size);
    }
    // 仅缺块允许尝试其他档位，认证失败不降级。
    for size in [SyncChunkSize::Mb8, SyncChunkSize::Mb20, SyncChunkSize::Mb50] {
        if !sync_crypto::fits_object(bytes, size) {
            continue;
        }
        match download(size) {
            Err(LogError::Dav(Error::Http(404))) => continue,
            result => return result,
        }
    }
    Err(LogError::Dav(Error::Http(404)))
}

fn unlock_with(
    password: &str,
    mut request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<Keys, Error> {
    let decode = |data: &[u8]| {
        serde_json::from_slice::<KeyFile>(data)
            .map_err(|_| Error::KeyFile)?
            .unlock(password)
            .map_err(Error::Unlock)
    };
    match request(Method::Get, &[]) {
        Ok(data) => return decode(&data),
        Err(Error::Http(404)) => {}
        Err(error) => return Err(error),
    }
    let (file, keys) = KeyFile::create(password).map_err(Error::Unlock)?;
    let data = serde_json::to_vec(&file).map_err(|_| Error::KeyFile)?;
    match request(Method::CreateFile, &data) {
        Ok(_) => Ok(keys),
        Err(Error::Http(412)) => decode(&request(Method::Get, &[])?),
        Err(error) => Err(error),
    }
}

const LIST_LIMIT: usize = 1024 * 1024;
const MAX_HEADS: usize = 2048;

fn parse_heads(collection: &Url, body: &[u8]) -> Result<Vec<String>, Error> {
    if body.len() > LIST_LIMIT {
        return Err(Error::Limit);
    }
    let xml = std::str::from_utf8(body).map_err(|_| Error::Listing)?;
    let options = roxmltree::ParsingOptions {
        nodes_limit: 32_768,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, options).map_err(|_| Error::Listing)?;
    const DAV: &str = "DAV:";
    let root = doc.root_element();
    if !root.has_tag_name((DAV, "multistatus")) {
        return Err(Error::Listing);
    }
    let ok = |status: &str| status.split_ascii_whitespace().nth(1) == Some("200");
    let mut devices = BTreeSet::new();
    for response in root
        .children()
        .filter(|n| n.has_tag_name((DAV, "response")))
    {
        let child = |tag| response.children().find(|n| n.has_tag_name((DAV, tag)));
        let Some(href) = child("href").and_then(|n| n.text()) else {
            continue;
        };
        let href = href.trim();
        // WebDAV 的 href 可为绝对 URI 或绝对路径，不接受相对遍历或带查询的资源。
        if !(href.starts_with('/') && !href.starts_with("//") || href.starts_with("https://"))
            || href.contains(['\\', '?', '#'])
        {
            continue;
        }
        let Ok(url) = collection.join(href) else {
            continue;
        };
        if url.origin() != collection.origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            continue;
        }
        let Some(device) = url
            .path()
            .strip_prefix(collection.path())
            .and_then(|name| name.strip_suffix(".head.enc"))
            .filter(|name| sync_batch::valid_device(name))
        else {
            continue;
        };
        let successful = response
            .children()
            .filter(|n| n.has_tag_name((DAV, "propstat")))
            .any(|n| {
                n.children()
                    .find(|c| c.has_tag_name((DAV, "status")))
                    .and_then(|c| c.text())
                    .is_some_and(ok)
                    && n.children()
                        .filter(|c| c.has_tag_name((DAV, "prop")))
                        .flat_map(|p| p.children())
                        .any(|c| {
                            c.has_tag_name((DAV, "resourcetype"))
                                && !c.children().any(|v| v.is_element())
                        })
            });
        if successful && child("status").is_none_or(|n| n.text().is_some_and(ok)) {
            devices.insert(device.to_owned());
            if devices.len() > MAX_HEADS {
                return Err(Error::Limit);
            }
        }
    }
    Ok(devices.into_iter().collect())
}

#[derive(Clone, Copy)]
pub enum Method<'a> {
    Get,
    Head,
    Put,
    CreateFile,
    List,
    Probe,
    CreateDirectory,
    Move(&'a [&'a str]),
    MoveReplace(&'a [&'a str]),
}

impl Method<'_> {
    fn verb(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Put | Self::CreateFile => "PUT",
            Self::List | Self::Probe => "PROPFIND",
            Self::CreateDirectory => "MKCOL",
            Self::Move(_) | Self::MoveReplace(_) => "MOVE",
        }
    }

    fn accepts(self, status: u32) -> bool {
        match self {
            Self::Get | Self::Head => status == 200,
            Self::Put => matches!(status, 200 | 201 | 204),
            Self::CreateFile => status == 201,
            Self::List | Self::Probe => status == 207,
            Self::CreateDirectory => status == 201,
            Self::Move(_) | Self::MoveReplace(_) => matches!(status, 201 | 204),
        }
    }
}

pub(super) struct SyncRound {
    pub pushed: Result<bool, LogError>,
    pub pulled: Result<Vec<(String, Result<i64, LogError>)>, Error>,
}

impl SyncRound {
    pub(super) fn needs_retry(&self) -> bool {
        self.pushed.is_err()
            || self.pulled.as_ref().map_or(true, |peers| {
                peers.iter().any(|(_, result)| result.is_err())
            })
    }
}

#[derive(Debug)]
pub(super) enum LogError {
    Paused,
    Dav(Error),
    Batch(sync_batch::Error),
    Head,
    HeadCrypto(sync_crypto::Error),
    Object(sync_crypto::Error),
    Attachment(Box<LogError>),
    Stage(&'static str, &'static str, Box<LogError>),
    DbUnavailable,
    Database(rusqlite::Error),
    Apply(crate::storage::db::sync::incoming::Error),
    Diverged,
}

/// 缓存仅保存已认证的密文，请求中断后可复用；每次恢复仍校验整个对象。
fn receive_object(
    keys: &Keys,
    root: &Path,
    output: impl std::io::Write,
    sha: &[u8; 32],
    length: u64,
    size: SyncChunkSize,
    mut fetch: impl FnMut(u32, usize) -> Result<Vec<u8>, LogError>,
    checked: impl Fn(u32),
) -> Result<(), LogError> {
    use std::io::{Read, Write};
    let id = keys.object_id(sha);
    let cache = root.join("sync").join("downloads-v1").join(format!(
        "{}-{}-{length}",
        object_name(keys, sha),
        size.layout()
    ));
    let io = |_| LogError::Object(sync_crypto::Error::Io);
    transfer_object(keys, output, sha, length, size, |index, limit| {
        let path = cache.join(format!("{index}.blk"));
        let context = sync_crypto::chunk_context(&id, size, index);
        let verify = |wire: &[u8]| {
            if wire.len() != limit {
                return Err(sync_crypto::Error::Limit);
            }
            keys.open(Kind::Object, &context, wire, limit).map(|data| {
                drop(Zeroizing::new(data));
            })
        };
        let mut wire = Vec::new();
        match std::fs::File::open(&path) {
            Ok(file) => {
                file.take(limit as u64 + 1)
                    .read_to_end(&mut wire)
                    .map_err(io)?;
                if verify(&wire).is_ok() {
                    checked(index);
                    return Ok(wire);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(error)),
        }
        drop(wire);
        let wire = fetch(index, limit)?;
        verify(&wire).map_err(LogError::Object)?;
        std::fs::create_dir_all(&cache).map_err(io)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&cache).map_err(io)?;
        tmp.write_all(&wire)
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(io)?;
        tmp.persist(&path).map_err(|err| io(err.error))?;
        checked(index);
        Ok(wire)
    })
}

fn resume_object_chunk(
    mut read: impl FnMut() -> Result<Vec<u8>, LogError>,
    mut create: impl FnMut() -> Result<Vec<u8>, LogError>,
) -> Result<Vec<u8>, LogError> {
    let read_error = |err: LogError| err.at("读取云端分块", "Read remote chunk");
    let write_error = |err: LogError| err.at("写入云端分块", "Write remote chunk");
    // 先读已传块，避免重发密文；返回的字节仍由整对象校验。
    match read() {
        Err(LogError::Dav(Error::Http(404))) => {}
        result => return result.map_err(read_error),
    }
    let mut retried = false;
    loop {
        let err = match create() {
            Err(err @ LogError::Dav(Error::Transport | Error::Http(404 | 412))) => err,
            result => return result.map_err(write_error),
        };
        match read() {
            // 写失败可能已经落盘；只有回读确认缺块才再尝试一次条件创建。
            Err(LogError::Dav(Error::Http(404))) if !retried => retried = true,
            Err(LogError::Dav(Error::Http(404))) => return Err(write_error(err)),
            result => return result.map_err(read_error),
        }
    }
}

fn transfer_object(
    keys: &Keys,
    output: impl std::io::Write,
    sha: &[u8; 32],
    length: u64,
    size: SyncChunkSize,
    mut fetch: impl FnMut(u32, usize) -> Result<Vec<u8>, LogError>,
) -> Result<(), LogError> {
    let mut request_error = None;
    let result = sync_crypto::join_object(keys, output, length, sha, size, |index, limit| {
        fetch(index, limit).map_err(|error| {
            request_error = Some(error);
            sync_crypto::Error::Io
        })
    });
    result.map_err(|error| request_error.unwrap_or(LogError::Object(error)))
}

impl LogError {
    fn at(self, zh: &'static str, en: &'static str) -> Self {
        Self::Stage(zh, en, Box::new(self))
    }
}

const HEAD_LIMIT: usize = 4096;

fn layout_context(id: &str) -> String {
    format!("clipline/object-layout/v1/{id}")
}

fn decode_layout(keys: &Keys, id: &str, wire: &[u8]) -> Result<SyncChunkSize, LogError> {
    let plain = keys
        .open(
            Kind::Manifest,
            layout_context(id).as_bytes(),
            wire,
            HEAD_LIMIT,
        )
        .map_err(LogError::Object)?;
    let bytes = plain.as_slice().try_into().map_err(|_| LogError::Head)?;
    let kib = u16::from_be_bytes(bytes);
    SyncChunkSize::from_layout_kib(kib).ok_or(LogError::Head)
}

fn verify_chunk(
    keys: &Keys,
    sha: &[u8; 32],
    size: SyncChunkSize,
    index: u32,
    limit: usize,
    wire: &[u8],
) -> Result<(), LogError> {
    if wire.len() != limit {
        return Err(LogError::Object(sync_crypto::Error::Limit));
    }
    let context = sync_crypto::chunk_context(&keys.object_id(sha), size, index);
    let _ = Zeroizing::new(
        keys.open(Kind::Object, &context, wire, limit)
            .map_err(LogError::Object)?,
    );
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    v: u8,
    cursor: i64,
}

fn head_name(device: &str) -> Result<String, LogError> {
    if !sync_batch::valid_device(device) {
        return Err(LogError::Head);
    }
    Ok(format!("{device}.head.enc"))
}

fn head_context(device: &str) -> Result<String, LogError> {
    Ok(format!("clipline/head/v1/{}", head_name(device)?))
}

fn read_head(
    keys: &Keys,
    device: &str,
    read: impl FnOnce() -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    let context = head_context(device)?;
    let wire = match read() {
        Ok(wire) => wire,
        Err(Error::Http(404)) => return Ok(0),
        Err(error) => return Err(LogError::Dav(error)),
    };
    let plain = keys
        .open(Kind::Manifest, context.as_bytes(), &wire, HEAD_LIMIT)
        .map_err(LogError::HeadCrypto)?;
    let head: Head = serde_json::from_slice(&plain).map_err(|_| LogError::Head)?;
    if head.v != 1 || head.cursor <= 0 {
        return Err(LogError::Head);
    }
    Ok(head.cursor)
}

fn update_head(
    keys: &Keys,
    device: &str,
    after: i64,
    cursor: i64,
    mut read: impl FnMut() -> Result<Vec<u8>, Error>,
    publish: impl FnOnce(&[u8]) -> Result<(), LogError>,
    put: impl FnOnce(&[u8]) -> Result<(), Error>,
) -> Result<(), LogError> {
    if after < 0 || cursor <= after {
        return Err(LogError::Head);
    }
    let current = read_head(keys, device, &mut read)?;
    if current == cursor {
        return Ok(());
    }
    // 只推进预期的前一水位，不跨过缺块，也不覆盖更靠前的 head。
    if current != after {
        return Err(LogError::Diverged);
    }
    let context = head_context(device)?;
    let plain = serde_json::to_vec(&Head { v: 1, cursor }).map_err(|_| LogError::Head)?;
    let wire = keys
        .seal(Kind::Manifest, context.as_bytes(), &plain, HEAD_LIMIT)
        .map_err(LogError::HeadCrypto)?;
    let result = publish(&wire);
    // 即使写入回包丢失，也只在读到经过认证的预期水位时确认。
    let current = read_head(keys, device, &mut read)?;
    if current == cursor {
        return Ok(());
    }
    if current != after {
        return Err(LogError::Diverged);
    }
    // 只有 MOVE 的冲突或不支持可以降级，目录和暂存失败不在此列。
    if matches!(result, Err(LogError::Dav(Error::Http(405 | 409 | 501)))) {
        let result = put(&wire);
        if read_head(keys, device, read)? == cursor {
            return Ok(());
        }
        return result
            .map_err(|err| {
                LogError::Dav(err).at("直接写入云端进度", "Write cloud progress directly")
            })
            .and(Err(LogError::Diverged));
    }
    match result {
        Err(err @ LogError::Dav(_)) => Err(err.at("移动云端进度文件", "Move cloud progress file")),
        Err(err) => Err(err),
        Ok(()) => Err(LogError::Diverged),
    }
}

pub(super) fn walk_logs(
    mut after: i64,
    head: i64,
    mut fetch: impl FnMut(i64) -> Result<Batch, LogError>,
    mut apply: impl FnMut(&Batch) -> Result<(), LogError>,
) -> Result<i64, LogError> {
    if after < 0 || head < after {
        return Err(LogError::Diverged);
    }
    while after < head {
        let batch = fetch(after)?;
        let cursor = batch.cursor();
        if batch.after() != after || cursor <= after || cursor > head {
            return Err(LogError::Diverged);
        }
        apply(&batch)?;
        after = cursor;
    }
    Ok(after)
}

#[cfg(test)]
pub(super) fn publish_log_with(
    keys: &Keys,
    device: &str,
    batch: &Batch,
    wire: &[u8],
    request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    publish_log_checked(keys, device, batch, wire, |_| Ok(false), request)
}

pub(super) fn publish_log_checked(
    keys: &Keys,
    device: &str,
    batch: &Batch,
    wire: &[u8],
    matches_history: impl FnOnce(&Batch) -> Result<bool, LogError>,
    mut request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<i64, LogError> {
    match request(Method::CreateFile, wire) {
        Ok(_) => Ok(batch.cursor()),
        // 服务器可能已写入但响应丢失，或者上次在推进本地水位前中断。
        Err(error @ (Error::Transport | Error::Http(412))) => {
            let existing = match request(Method::Get, &[]) {
                Ok(wire) => wire,
                Err(Error::Http(404)) => return Err(LogError::Dav(error)),
                Err(read_error) => return Err(LogError::Dav(read_error)),
            };
            let previous = Batch::open(keys, device, batch.after(), SyncChunkSize::Mb20, &existing)
                .map_err(LogError::Batch)?;
            // 本机在断点之后可能又新增记录；只确认远端已认证的共同前缀。
            if !batch.changes().starts_with(previous.changes()) && !matches_history(&previous)? {
                return Err(LogError::Diverged);
            }
            Ok(previous.cursor())
        }
        Err(error) => Err(LogError::Dav(error)),
    }
}

fn read_response(response: ureq::Response, max: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            eprintln!("WebDAV 读取响应失败：{:?}", error.kind());
            Error::Transport
        })?;
    if bytes.len() > max {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_successful_direct_head_files_in_the_configured_collection() {
        let ep = Endpoint::parse("https://example.test/dav/My%20Space").unwrap();
        let collection = ep.target(&["heads"], true).unwrap();
        let prefix = collection.path();
        let mut xml = String::from("<d:multistatus xmlns:d='DAV:'>");
        for (href, status, resource) in [
            (format!("{prefix}alpha.head.enc"), 200, ""),
            (
                format!("https://example.test{prefix}beta.head.enc"),
                200,
                "",
            ),
            (format!("{prefix}alpha.head.enc"), 200, ""),
            (format!("https://wrong.test{prefix}other.head.enc"), 200, ""),
            (format!("{prefix}nested/ignored.head.enc"), 200, ""),
            (
                format!("{prefix}collection.head.enc/"),
                200,
                "<d:collection/>",
            ),
            (format!("{prefix}not-readable.head.enc"), 403, ""),
            (format!("{prefix}%2Fignored.head.enc"), 200, ""),
            (format!("{prefix}extra.head.enc?x=1"), 200, ""),
        ] {
            xml.push_str(&format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype>{resource}</d:resourcetype></d:prop><d:status>HTTP/1.1 {status} Status</d:status></d:propstat></d:response>"));
        }
        xml.push_str("</d:multistatus>");
        assert_eq!(
            parse_heads(&collection, xml.as_bytes()),
            Ok(vec!["alpha".into(), "beta".into()])
        );
        assert_eq!(
            parse_heads(&collection, b"<multistatus/>"),
            Err(Error::Listing)
        );
        assert_eq!(
            parse_heads(
                &collection,
                b"<!DOCTYPE multistatus><multistatus xmlns='DAV:'/>"
            ),
            Err(Error::Listing)
        );
        assert_eq!(
            parse_heads(&collection, &vec![0; LIST_LIMIT + 1]),
            Err(Error::Limit)
        );
    }

    #[test]
    fn probe_handles_tls_rejection_with_and_without_passphrase() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, TcpListener},
            time::{Duration, Instant},
        };

        for passphrase in [None, Some("test sync passphrase")] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let server = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(err)
                            if err.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(err) => panic!("WebDAV did not connect: {err}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut header = [0; 5];
                stream.read_exact(&mut header).unwrap();
                assert_eq!(header[0], 22); // TLS 握手，不向夹具发送应用凭据。
                stream.write_all(&[21, 3, 3, 0, 2, 2, 40]).unwrap();
            });
            let endpoint = Endpoint::parse(&format!("https://{address}/dav/")).unwrap();
            assert_eq!(
                endpoint.probe(("fixture", "synthetic password"), passphrase),
                Err(Error::Transport)
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn connection_probe_checks_parent_only_when_keyfile_is_missing() {
        let unexpected = || panic!("must not fall back");
        assert_eq!(super::probe_existing(Ok(()), unexpected), Ok(true));
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(403)), unexpected),
            Err(Error::Http(403))
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::KeyFile), unexpected),
            Err(Error::KeyFile)
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(404)), || Ok(())),
            Ok(false)
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(404)), || Err(Error::Http(401))),
            Err(Error::Http(401))
        );
    }

    #[test]
    fn keyfile_initializer_uses_the_concurrent_winners_key() {
        let password = "a shared sync passphrase";
        let (winner, keys) = KeyFile::create(password).unwrap();
        let mut gets = 0;
        let recovered = unlock_with(password, |method, body| match method {
            Method::Get => {
                gets += 1;
                if gets == 1 {
                    Err(Error::Http(404))
                } else {
                    Ok(serde_json::to_vec(&winner).unwrap())
                }
            }
            Method::CreateFile => {
                assert_ne!(body, serde_json::to_vec(&winner).unwrap());
                Err(Error::Http(412))
            }
            _ => unreachable!(),
        })
        .unwrap();
        assert_eq!(gets, 2);
        assert_eq!(recovered.verifier(), keys.verifier());
    }

    #[test]
    fn authenticated_custom_layout_restores_without_matching_local_setting() {
        for kib in [13, 1024, 32768] {
            assert_custom_layout_round_trip(kib);
        }
    }

    fn assert_custom_layout_round_trip(kib: u16) {
        use sha2::{Digest, Sha256};
        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Kib(kib);
        let data = vec![17; 140_000];
        let sha = Sha256::digest(&data).into();
        let id = object_name(&keys, &sha);
        let context = layout_context(&id);
        let marker = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &kib.to_be_bytes(),
                HEAD_LIMIT,
            )
            .unwrap();
        let layout = decode_layout(&keys, &id, &marker).unwrap();
        assert_eq!(layout, size);
        assert!(decode_layout(&keys, "another-object", &marker).is_err());
        let bad = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &7_u16.to_be_bytes(),
                HEAD_LIMIT,
            )
            .unwrap();
        assert!(decode_layout(&keys, &id, &bad).is_err());
        let mut chunks = Vec::new();
        sync_crypto::split_object(
            &keys,
            &data[..],
            data.len() as u64,
            &sha,
            size,
            |_, wire| {
                assert!(wire.len() <= size.wire_bytes());
                chunks.push(wire.to_vec());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            chunks.len() as u64,
            sync_crypto::chunk_count(data.len() as u64, size)
        );
        if kib == 13 {
            assert!(chunks.len() > 8);
        }
        let mut restored = Vec::new();
        pull_at_available_size(data.len() as u64, Some(layout), |size| {
            transfer_object(
                &keys,
                &mut restored,
                &sha,
                data.len() as u64,
                size,
                |idx, limit| {
                    let wire = &chunks[idx as usize];
                    verify_chunk(&keys, &sha, size, idx, limit, wire)?;
                    Ok(wire.clone())
                },
            )
        })
        .unwrap();
        assert_eq!(restored, data);
        assert!(verify_chunk(&keys, &sha, size, 1, chunks[0].len(), &chunks[0]).is_err());
    }

    #[test]
    fn image_download_falls_back_only_for_missing_chunks_and_reuses_verified_file() {
        use sha2::{Digest, Sha256};
        let png = b"\x89PNG\r\n\x1a\n";
        let object = ImageObject::new(
            &format!("{:x}", Sha256::digest(png)),
            png.len() as u64,
            "image/png",
        )
        .unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(object.relative_path());
        let mut calls = Vec::new();
        let result = ensure_image(&object, &path, None, |size| {
            calls.push(size);
            if size == SyncChunkSize::Mb8 {
                Err(LogError::Dav(Error::Http(404)))
            } else {
                Err(LogError::Object(sync_crypto::Error::Authentication))
            }
        });
        assert!(matches!(
            result,
            Err(LogError::Object(sync_crypto::Error::Authentication))
        ));
        assert_eq!(calls, [SyncChunkSize::Mb8, SyncChunkSize::Mb20]);
        assert!(!path.exists());
        std::fs::write(&path, png).unwrap();
        ensure_image(&object, &path, None, |_| {
            panic!("valid image must be reused")
        })
        .unwrap();
        std::fs::write(&path, b"GIF89a..").unwrap();
        assert!(matches!(
            ensure_image(&object, &path, None, |_| panic!("must not overwrite")),
            Err(LogError::Object(sync_crypto::Error::Authentication))
        ));
    }

    #[test]
    fn webdav_namespace_includes_account_endpoint_and_content_key() {
        let a = Endpoint::parse("https://example.test/a").unwrap();
        let b = Endpoint::parse("https://example.test/a/").unwrap();
        let other = Endpoint::parse("https://example.test/b").unwrap();
        let keys = Keys::expand(&[42; 32]).unwrap();
        let rekey = Keys::expand(&[43; 32]).unwrap();
        assert_eq!(
            a.target(&["keyfile.json"], false).unwrap().path(),
            "/a/keyfile.json"
        );
        assert_eq!(
            a.target(&["logs", "device", "0.log.enc"], false)
                .unwrap()
                .path(),
            "/a/logs/device/0.log.enc"
        );
        // 手动移动云端内容后，同一地址、账号和密钥仍使用旧库的本机水位。
        let old_root = keys.dav_namespace("https://example.test/a/", "account");
        let root = a.namespace(&keys, "account");
        assert_eq!(
            root,
            old_root
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert_eq!(root, b.namespace(&keys, "account"));
        assert_ne!(root, other.namespace(&keys, "account"));
        assert_ne!(root, a.namespace(&rekey, "account"));
        assert_ne!(root, a.namespace(&keys, "another"));
    }

    #[test]
    fn head_move_conflict_falls_back_only_if_verified_progress_is_unchanged() {
        use std::cell::RefCell;
        let keys = Keys::expand(&[67; 32]).unwrap();
        let remote = RefCell::new(None::<Vec<u8>>);
        let read = || remote.borrow().clone().ok_or(Error::Http(404));
        let write = |wire: &[u8]| {
            remote.replace(Some(wire.to_vec()));
            Ok(())
        };
        let conflict = |_: &[u8]| Err(LogError::Dav(Error::Http(409)));
        let no_put = |_: &[u8]| panic!("must not overwrite cloud progress");
        assert!(matches!(
            update_head(&keys, "sender", 0, 3, read, conflict, |_| Ok(())),
            Err(LogError::Diverged)
        ));
        update_head(&keys, "sender", 0, 3, read, conflict, write).unwrap();
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 3);
        assert!(
            update_head(
                &keys,
                "sender",
                3,
                7,
                read,
                |wire| {
                    write(wire).map_err(LogError::Dav)?;
                    conflict(wire)
                },
                no_put
            )
            .is_ok()
        );
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 7);
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                7,
                9,
                read,
                |wire| {
                    remote.replace(None);
                    conflict(wire)
                },
                no_put
            ),
            Err(LogError::Diverged)
        ));
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                0,
                3,
                read,
                |wire| {
                    conflict(wire)
                        .map_err(|err| err.at("创建进度目录", "Create progress directory"))
                },
                no_put
            ),
            Err(LogError::Stage("创建进度目录", _, _))
        ));
    }

    #[test]
    fn head_resume_recovers_lost_response_without_rewrite_or_regression() {
        use std::cell::RefCell;
        let keys = Keys::expand(&[67; 32]).unwrap();
        let remote = RefCell::new(None::<Vec<u8>>);
        let read = || remote.borrow().clone().ok_or(Error::Http(404));
        let write = |wire: &[u8]| {
            remote.replace(Some(wire.to_vec()));
            Ok(())
        };
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 0);
        let no_put = |_: &[u8]| panic!("should not fall back to PUT");
        assert!(matches!(
            update_head(&keys, "sender", 0, 3, read, |_| Err(LogError::Dav(Error::Transport)), no_put),
            Err(LogError::Stage(_, _, cause)) if matches!(*cause, LogError::Dav(Error::Transport))
        ));
        update_head(
            &keys,
            "sender",
            0,
            3,
            read,
            |wire| {
                write(wire).map_err(LogError::Dav)?;
                Err(LogError::Dav(Error::Transport))
            },
            no_put,
        )
        .unwrap();
        update_head(
            &keys,
            "sender",
            0,
            3,
            read,
            |_| panic!("already published"),
            no_put,
        )
        .unwrap();
        assert!(matches!(
            update_head(&keys, "sender", 1, 4, read, |_| panic!("gap"), no_put),
            Err(LogError::Diverged)
        ));
        update_head(
            &keys,
            "sender",
            3,
            7,
            read,
            |wire| write(wire).map_err(LogError::Dav),
            no_put,
        )
        .unwrap();
        assert!(matches!(
            update_head(
                &keys,
                "sender",
                0,
                3,
                read,
                |_| panic!("stale publisher"),
                no_put
            ),
            Err(LogError::Diverged)
        ));
        assert_eq!(read_head(&keys, "sender", read).unwrap(), 7);
        assert!(matches!(
            read_head(&keys, "other", read),
            Err(LogError::HeadCrypto(_))
        ));
        remote.borrow_mut().as_mut().unwrap()[24] ^= 1;
        assert!(matches!(
            read_head(&keys, "sender", read),
            Err(LogError::HeadCrypto(_))
        ));
    }

    #[test]
    fn pull_stops_at_committed_batch_on_failure_and_resumes_from_it() {
        let db = crate::storage::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
        let mut db = db;
        db.start_sync_journal().unwrap();
        use clip_core::model::{ClipItem, Kind};
        let mut item = ClipItem::fresh(1, Kind::Text, "one".into(), None, vec![], 1, None, None);
        db.insert_item(&mut item, "one").unwrap();
        let size = SyncChunkSize::Mb8;
        let first = Batch::read(&db, 0, size).unwrap().unwrap();
        let mut item = ClipItem::fresh(2, Kind::Text, "two".into(), None, vec![], 2, None, None);
        db.insert_item(&mut item, "two").unwrap();
        let second = Batch::read(&db, first.cursor(), size).unwrap().unwrap();
        let keys = Keys::expand(&[34; 32]).unwrap();
        let wire = [
            first.seal(&keys, "sender", size).unwrap(),
            second.seal(&keys, "sender", size).unwrap(),
        ];
        let fetch = |cursor| {
            Batch::open(
                &keys,
                "sender",
                cursor,
                SyncChunkSize::Mb20,
                &wire[usize::from(cursor != 0)],
            )
            .map_err(LogError::Batch)
        };
        let mut confirmed = 0;
        let head = second.cursor();
        let failed = walk_logs(0, head, fetch, |batch| {
            if batch.cursor() == head {
                return Err(LogError::Dav(Error::Transport));
            }
            confirmed = batch.cursor();
            Ok(())
        });
        assert!(failed.is_err());
        assert_eq!(confirmed, first.cursor());
        assert_eq!(
            walk_logs(confirmed, head, fetch, |batch| {
                assert_eq!(batch.after(), confirmed);
                Ok(())
            })
            .unwrap(),
            head
        );
        assert!(matches!(
            walk_logs(confirmed, confirmed - 1, fetch, |_| panic!(
                "regressed head"
            )),
            Err(LogError::Diverged)
        ));
    }

    #[test]
    fn object_transfer_retries_from_verified_source_and_rejects_reordered_chunks() {
        use sha2::{Digest, Sha256};
        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Mb8;
        let data = vec![17; 8_000_001];
        let length = data.len() as u64;
        let sha = Sha256::digest(&data).into();
        let mut chunks = Vec::new();
        sync_crypto::split_object(&keys, &data[..], length, &sha, size, |_, wire| {
            chunks.push(wire.to_vec());
            Ok(())
        })
        .unwrap();
        let cache = tempfile::tempdir().unwrap();
        assert!(matches!(
            receive_object(
                &keys,
                cache.path(),
                std::io::sink(),
                &sha,
                length,
                size,
                |idx, _| {
                    if idx == 1 {
                        Err(LogError::Dav(Error::Transport))
                    } else {
                        Ok(chunks[0].clone())
                    }
                },
                |_| {},
            ),
            Err(LogError::Dav(Error::Transport))
        ));
        let mut restored = Vec::new();
        let checked = std::cell::RefCell::new(Vec::new());
        receive_object(
            &keys,
            cache.path(),
            &mut restored,
            &sha,
            length,
            size,
            |idx, limit| {
                assert_eq!(
                    idx, 1,
                    "already verified block must not be downloaded again"
                );
                let chunk = &chunks[idx as usize];
                assert_eq!(chunk.len(), limit);
                Ok(chunk.clone())
            },
            |index| checked.borrow_mut().push(index),
        )
        .unwrap();
        assert_eq!(checked.into_inner(), [0, 1]);
        assert_eq!(restored, data);
        assert!(matches!(
            transfer_object(&keys, std::io::sink(), &sha, length, size, |idx, _| {
                Ok(chunks[1 - idx as usize].clone())
            }),
            Err(LogError::Object(_))
        ));
    }

    #[test]
    fn upload_resumes_four_existing_chunks_and_recovers_ambiguous_writes() {
        use sha2::{Digest, Sha256};
        use std::cell::RefCell;

        let keys = Keys::expand(&[59; 32]).unwrap();
        let size = SyncChunkSize::Mb8;
        let data = vec![17; 40_000_001];
        let length = data.len() as u64;
        let sha = Sha256::digest(&data).into();
        let mut chunks = Vec::new();
        sync_crypto::split_object(&keys, &data[..], length, &sha, size, |_, wire| {
            chunks.push(wire.to_vec());
            Ok(())
        })
        .unwrap();
        assert_eq!(chunks.len(), 6);
        let remote = RefCell::new(chunks[..4].to_vec());
        let mut attempts = Vec::new();
        transfer_object(&keys, std::io::sink(), &sha, length, size, |index, _| {
            let index = index as usize;
            resume_object_chunk(
                || {
                    remote
                        .borrow()
                        .get(index)
                        .cloned()
                        .ok_or(LogError::Dav(Error::Http(404)))
                },
                || {
                    attempts.push(index);
                    assert_eq!(
                        remote.borrow().len(),
                        index,
                        "do not replace existing blocks"
                    );
                    if index == 4 && attempts.len() == 1 {
                        return Err(LogError::Dav(Error::Http(404)));
                    }
                    remote.borrow_mut().push(chunks[index].clone());
                    // 末块已存，但写入响应丢失。
                    if index == 5 {
                        return Err(LogError::Dav(Error::Transport));
                    }
                    Ok(chunks[index].clone())
                },
            )
        })
        .unwrap();
        assert_eq!(attempts, [4, 4, 5]);
        assert_eq!(remote.into_inner(), chunks);
    }

    #[test]
    fn upload_keeps_write_error_when_remote_chunk_remains_missing() {
        for (status, expected_attempts) in [(404, 2), (403, 1), (413, 1)] {
            let mut attempts = 0;
            let result = resume_object_chunk(
                || Err(LogError::Dav(Error::Http(404))),
                || {
                    attempts += 1;
                    Err(LogError::Dav(Error::Http(status)))
                },
            );
            assert_eq!(attempts, expected_attempts);
            assert!(
                matches!(result, Err(LogError::Stage("写入云端分块", _, cause))
                if matches!(*cause, LogError::Dav(Error::Http(code)) if code == status))
            );
        }
    }

    #[test]
    fn retry_after_accepts_seconds_and_http_date_with_bounds() {
        let now = SystemTime::from(
            chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:28:00 GMT").unwrap(),
        );
        for (header, seconds) in [
            (Some("17"), 17),
            (Some("Wed, 21 Oct 2015 07:28:20 GMT"), 20),
            (Some("Wed, 21 Oct 2015 07:27:00 GMT"), 1),
            (Some("999999"), 86_400),
            (Some("invalid"), 60),
            (None, 60),
        ] {
            assert_eq!(retry_after(header, now).as_secs(), seconds);
        }
    }

    #[test]
    fn http_status_is_preserved_and_cooldown_blocks_followup_requests() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        for status in [404, 429, 503] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, "GET /dav/item HTTP/1.1\r\n");
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 {status} Test\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                listener
            });
            let agent = agent_builder(Duration::from_secs(3))
                .try_proxy_from_env(false)
                .build();
            // 只在请求夹具中走 HTTP，生产入口仍拒绝非 HTTPS 地址。
            let first = Endpoint(Url::parse(&format!("http://{address}/dav/")).unwrap());
            let target = first.target(&["item"], false).unwrap();
            let creds = ("fixture", "synthetic");
            let result = first.execute(&agent, Method::Get, &target, creds, &[], 32);
            let listener = server.join().unwrap();
            if status == 404 {
                assert_eq!(result, Err(Error::Http(404)));
                continue;
            }
            assert_eq!(result, Err(Error::Cooldown(status)));
            let second = Endpoint(Url::parse(&format!("http://{address}/other/")).unwrap());
            assert_eq!(
                second.execute(&agent, Method::Get, &second.0, creds, &[], 32),
                Err(Error::Cooldown(status))
            );
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            let key = target.origin().ascii_serialization();
            let (until, _) = COOLDOWNS.lock().unwrap().remove(&key).unwrap();
            assert!(until.saturating_duration_since(Instant::now()) > Duration::from_secs(100));
        }
    }

    #[test]
    fn keeps_requests_under_https_root() {
        for url in [
            "http://example.com/",
            "https://a:b@example.com/",
            "https://example.com/?key=a",
            "https://example.com/#foo",
        ] {
            assert!(matches!(Endpoint::parse(url), Err(Error::Endpoint)));
        }
        let dav = Endpoint::parse("https://example.com/dav/team").unwrap();
        for segment in [
            "..",
            "%2f",
            "some/path",
            "some\\path",
            "/root",
            "https://example.org",
            "\r\n",
        ] {
            assert_eq!(dav.target(&[segment], false), Err(Error::Path));
        }
        assert_eq!(
            dav.target(&["objects", "01.chunk"], false)
                .unwrap()
                .as_str(),
            "https://example.com/dav/team/objects/01.chunk"
        );
    }
}
