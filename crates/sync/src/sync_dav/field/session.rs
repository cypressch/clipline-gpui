use std::{collections::BTreeMap, io::Seek as _, path::Path};

use clip_store::{
    db::{self, device_scope::Groups, sync_records, sync_v2::log},
    settings::{self, SyncChunkSize},
};
use serde::{Deserialize, Serialize};

use super::{
    super::{Endpoint, Error, LogError, pull::ensure_image},
    FieldDav, FieldFault, FieldOutcome, Seed,
};
#[cfg(test)]
use crate::db::sync::SyncDbExt as _;
use crate::{
    sync_activity::{DavStep, Phase, Round, Transport},
    sync_crypto::Keys,
    sync_object::{ImageObject, object_name},
    sync_v2::{Change, baseline, field_join},
};

#[derive(Serialize, Deserialize)]
struct Initial {
    seed: Seed,
    archive: BTreeMap<String, i64>,
    records: Option<Vec<Change>>,
}

pub(super) fn field_state(
    conn: &rusqlite::Connection,
    namespace: &str,
) -> rusqlite::Result<Option<String>> {
    sync_records::read_dav_bundle_state(conn, &format!("sync_dav_field_level:{namespace}"))
}

impl FieldDav<'_> {
    pub(super) fn upload_objects(
        &self,
        root: &Path,
        target: i64,
        size: SyncChunkSize,
        changes: &[Change],
        activity: &Round,
    ) -> Result<(), LogError> {
        for object in baseline::objects(changes).map_err(LogError::Database)? {
            activity.dav_step(DavStep::UploadAssets);
            self.upload_object(root, target, size, &object, activity)?;
        }
        Ok(())
    }

    pub(super) fn upload_object(
        &self,
        root: &Path,
        target: i64,
        size: SyncChunkSize,
        object: &ImageObject,
        activity: &Round,
    ) -> Result<(), LogError> {
        self.endpoint.push_object(
            self.credentials,
            self.keys,
            root,
            target,
            &object.sha,
            object.bytes,
            size,
            activity,
            true,
            |store| {
                let mut file = object.open_source(root)?;
                object.verify_format(&mut file)?;
                file.rewind().map_err(|_| crate::sync_crypto::Error::Io)?;
                store.stage(file, object.bytes, &object.sha)?;
                Ok(())
            },
        )
    }

    pub(super) fn restore_objects<'a>(
        &self,
        root: &Path,
        images: impl IntoIterator<Item = &'a ImageObject>,
        activity: &Round,
    ) -> Result<Vec<ImageObject>, LogError> {
        let mut missing = Vec::new();
        for object in images {
            if activity.stop_requested() {
                return Err(LogError::Paused);
            }
            let target = root.join(object.relative_path());
            object.reuse_local(root);
            let layout = if target.exists() {
                None
            } else {
                self.endpoint.object_layout(
                    self.credentials,
                    self.keys,
                    &object_name(self.keys, &object.sha),
                )?
            };
            let result = ensure_image(object, &target, layout, |size| {
                self.endpoint.pull_object(
                    self.credentials,
                    self.keys,
                    root,
                    &target,
                    object,
                    size,
                    activity,
                )
            });
            match result {
                Err(LogError::Dav(Error::Http(404))) => missing.push(object.clone()),
                result => result?,
            }
        }
        Ok(missing)
    }
}

impl Endpoint {
    #[cfg(test)]
    pub(crate) fn exit_compact_field(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        local: &str,
    ) -> Result<FieldOutcome, FieldFault> {
        self.exit_compact_field_inner(credentials, keys, local)
            .map_err(field_error)
    }

    #[cfg(test)]
    fn exit_compact_field_inner(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        local: &str,
    ) -> Result<FieldOutcome, LogError> {
        let namespace = self.namespace(keys, credentials.0);
        let key = format!("sync_dav_field_level:{namespace}");
        let bound = db::with(|db| {
            sync_records::read_dav_bundle_state(
                db.connection(),
                &format!("sync_v2_field_seed:{namespace}"),
            )
        })
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)?;
        let seed: Seed = serde_json::from_str(bound.as_deref().ok_or(LogError::Diverged)?)
            .map_err(|_| LogError::Diverged)?;
        let mut io = FieldDav::new(self, credentials, keys);
        io.require_seed(&seed)?;
        db::with(|db| sync_records::write_dav_bundle_state(db.connection(), &key, "field-exiting"))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        io.mark_left(&seed, local)?;
        if io
            .active_devices(&seed)?
            .iter()
            .any(|device| device != local)
        {
            db::with(|db| {
                sync_records::write_dav_bundle_state(db.connection(), &key, "field-detached")
            })
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
            return Ok(FieldOutcome::Detached);
        }
        db::with(|db| {
            let mut prefs = settings::read_settings_file().0;
            db.overlay_sync_settings(&mut prefs)?;
            let tx = db.connection().unchecked_transaction()?;
            db::sync_v2::cleanup::clear(&tx, false)?;
            crate::db::sync::reseed_v1(&tx, &prefs)?;
            sync_records::write_dav_bundle_state(&tx, &key, "left")?;
            tx.commit()
        })
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)?;
        Ok(FieldOutcome::Aborted)
    }

    pub(crate) fn enable_compact_field(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        local: &str,
        root: &Path,
    ) -> Result<FieldOutcome, FieldFault> {
        self.enable_compact_field_inner(credentials, keys, local, root)
            .map_err(field_error)
    }

    fn enable_compact_field_inner(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        local: &str,
        root: &Path,
    ) -> Result<FieldOutcome, LogError> {
        let namespace = self.namespace(keys, credentials.0);
        let initial_key = format!("sync_v2_field_initial:{namespace}");
        let flag = format!("sync_dav_field_level:{namespace}");
        let mut io = FieldDav::new(self, credentials, keys);
        // 选举会写云端，先核对旧水位和目录方向。
        let archive = self.v1_heads_snapshot(credentials, keys)?;
        let import = db::with(|db| {
            let conn = db.connection();
            Ok::<_, rusqlite::Error>((sync_records::has_legacy(conn)? || log::active(conn)?)
                && sync_records::dav_sync_state(conn, &namespace)?.3 != "push")
        }).ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        if import {
            self.import_archive(credentials, keys, &namespace, local, &archive)?;
        }
        let direction = db::with(|db| log::upgrade_direction(db.connection(), &namespace, local, &archive))
            .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?
            .ok_or(LogError::Diverged)?;
        let existing = io.seed()?;
        if direction == "pull" && existing.as_ref().is_none_or(|seed| seed.device == local)
            || direction == "push" && existing.as_ref().is_some_and(|seed| seed.device != local)
        {
            return Err(LogError::Diverged);
        }
        let Some(seed) = io.elect(local)? else {
            return Ok(FieldOutcome::Waiting);
        };
        let is_seed = seed.device == local;
        if (direction == "push" && !is_seed) || (direction == "pull" && is_seed) {
            return Err(LogError::Diverged);
        }
        if io.has_left(&seed, &seed.device)? && io.active_devices(&seed)?.is_empty() {
            return Err(LogError::Diverged);
        }
        let initial: Option<String> =
            db::with(|db| sync_records::read_dav_bundle_state(db.connection(), &initial_key))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?;
        let settings = settings::read_settings_file().0;
        let initial: Option<Initial> = initial
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| LogError::Diverged)?;
        let initial = match initial.filter(|saved| saved.seed.same_epoch(&seed) && seed.version >= saved.seed.version) {
            Some(saved) if saved.archive == archive => saved,
            Some(_) => return Err(LogError::Diverged),
            None => {

                db::with(|db| {
                    let conn = db.connection();
                    let tx = conn.unchecked_transaction()?;
                    // 已有字段日志时不能从 1 重新编号。新根以空基线起步，再沿独立游标发布。
                    let records = if is_seed && log::active(&tx)? {
                        Some(Vec::new())
                    } else if is_seed {
                        let snapshot = baseline::snapshot_metadata(&tx, &settings)?;
                        Some(baseline::narrow(
                            &snapshot,
                            Groups::from_publish(&settings.sync),
                        )?)
                    } else {
                        None
                    };
                    let initial = Initial {
                        seed: seed.clone(),
                        archive,
                        records,
                    };
                    let payload = serde_json::to_string(&initial)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?;
                    sync_records::write_dav_bundle_state(&tx, &initial_key, &payload)?;
                    tx.commit()?;
                    Ok::<_, rusqlite::Error>(initial)
                })
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
            }
        };
        if !initial.seed.same_epoch(&seed) || io.has_left(&seed, local)? {
            return Err(LogError::Diverged);
        }
        let activity = Round::begin(Transport::Dav);
        let records = match initial.records {
            Some(records) if is_seed => {
                activity.phase(Phase::Push);
                io.publish_base(
                    local,
                    &seed,
                    records.clone(),
                    || activity.stop_requested(),
                    |done, total| activity.chunks(Some((done as u64, total as u64))),
                )?;
                records
            }
            None if !is_seed => {
                activity.phase(Phase::Pull);
                let Some(records) = io.read_base(&seed)? else {
                    return Ok(FieldOutcome::Waiting);
                };
                records
            }
            _ => return Err(LogError::Diverged),
        };
        let defaults = Groups {
            settings: settings.sync.sync_allowed_settings,
            ..Groups::ALL
        };
        let groups = if is_seed {
            defaults
        } else {
            db::with(|db| db::device_scope::cloud_receive(db.connection(), &seed.device, defaults))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?
        };
        let verified = db::with(|db| field_join::prepare(db.connection(), &records, groups))
            .ok_or(LogError::DbUnavailable)?
            .map_err(|error| join_database_error("校验初始记录", error))?;
        let uploads = if is_seed {
            baseline::objects(&records).map_err(LogError::Database)?
        } else {
            Default::default()
        };
        if activity.stop_requested() {
            return Err(LogError::Paused);
        }
        io.require_seed(&seed)?;
        // 上传初始包期间旧设备可能写入。绑定前复核，保留断点供后续核对。
        if self.v1_heads_snapshot(credentials, keys)? != initial.archive {
            return Err(LogError::Diverged);
        }
        let archive = serde_json::to_string(&initial.archive).map_err(|_| LogError::Diverged)?;
        let epoch = seed.epoch_id();
        let base_ids = records
            .iter()
            .map(|change| change.head.id.clone())
            .collect::<Vec<_>>();
        let seed_json = serde_json::to_string(&seed).map_err(|_| LogError::Diverged)?;
        db::with(|db| {
            field_join::activate(
                db.connection(),
                root,
                &settings,
                &epoch,
                records,
                groups,
                is_seed,
                &verified,
                |tx, start| {
                    super::missing::remember_uploads(tx, &namespace, &uploads)?;
                    if !is_seed {
                        super::missing::remember(tx, &namespace, &verified.1)?;
                    }
                    let lane = log::dav_push_lane(&namespace, local);
                    if log::cursor(tx, &lane)? > start { return Err(rusqlite::Error::InvalidQuery); }
                    log::advance(tx, &lane, start)?;
                    log::bind_dav_archive(tx, &namespace, &archive)?;
                    sync_records::write_dav_bundle_state(
                        tx,
                        &format!("sync_v2_field_seed:{namespace}"),
                        &seed_json,
                    )?;
                    for plan in &verified.0 {
                        super::confirm_fields(tx, &namespace, &plan.accepted)?;
                    }
                    for id in &base_ids {
                        log::remember_field_seen(tx, &namespace, id)?;
                    }
                    sync_records::write_dav_bundle_state(tx, &flag, "field")?;
                    sync_records::delete_dav_bundle_state(tx, &initial_key)
                },
            )
        })
        .ok_or(LogError::DbUnavailable)?
        .map_err(|error| join_database_error("提交初始记录", error))?;
        clip_store::hooks::reload_from_disk();
        io.register_head(&seed, local)?;
        activity.complete();
        Ok(FieldOutcome::Active)
    }
}

fn join_database_error(stage: &str, error: rusqlite::Error) -> LogError {
    // 仅记录失败阶段和错误码，避免输出 SQL 参数或卡片内容。
    match &error {
        rusqlite::Error::SqliteFailure(code, _) => {
            eprintln!("WebDAV 字段级启用：{stage}失败（SQLite {}）", code.extended_code);
        }
        rusqlite::Error::InvalidQuery => {
            eprintln!("WebDAV 字段级启用：{stage}失败（记录校验未通过）");
        }
        _ => eprintln!("WebDAV 字段级启用：{stage}失败（数据库读写）"),
    }
    LogError::Database(error)
}

fn field_error(error: LogError) -> FieldFault {
    match error {
        LogError::Paused => FieldFault::Pending,
        LogError::Dav(Error::Http(_) | Error::Cooldown(_) | Error::Transport) => {
            FieldFault::Connection
        }
        LogError::DbUnavailable | LogError::Database(_) => FieldFault::LocalState,
        _ => FieldFault::Authority,
    }
}
