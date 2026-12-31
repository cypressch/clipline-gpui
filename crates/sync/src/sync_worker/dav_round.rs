use super::*;

pub(super) fn run_round_locked(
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
    if !webdav_field_level() {
        use crate::sync_dav::{FieldFault, FieldOutcome};
        match field_level::upgrade_locked() {
            Ok(FieldOutcome::Active) => {}
            Err(FieldFault::UnresolvedConflict(_)) => return Err("请先在冲突窗口处理未决记录"),
            Err(FieldFault::Authority | FieldFault::CleanupRequired) => return Err("请核对旧设备水位和同步目录后继续"),
            Err(FieldFault::LocalBlocked) => return Err("请先完成局域网挂起批次"),
            _ => return Err(FIELD_PAUSED),
        }
    }
    let (state, task, through, code_only) = db::with(|db| {
        let mut state = db
            .dav_sync_state(&config.namespace)
            .inspect_err(|_| set_dav_badge(None))?;
        state.2 = db::sync_records::local_sync_stream(db.connection())?;
        state.1 = db::sync_v2::log::cursor(
            db.connection(), &db::sync_v2::log::dav_push_lane(&config.namespace, &state.2),
        )?;
        let code_only = request.map(|request| db::sync_v2::log::code_only_selection(
            db.connection(), &request.ids,
        )).transpose()?.unwrap_or(false);
        let through = if let Some(request) = request {
            if state.3 == "pull" {
                return Err(rusqlite::Error::InvalidQuery);
            }
            if code_only {
                Some(state.1)
            } else {
                let prefs = clip_store::settings::read_settings_file().0.sync;
                let groups = db::device_scope::Groups::from_publish(&prefs);
                let ids = request
                    .ids
                    .iter()
                    .copied()
                    .map(i64::try_from)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                Some(crate::sync_v2::manual::prepare(
                    db.connection(),
                    &request.task,
                    &ids,
                    groups,
                )?)
            }
        } else {
            None
        };
        if !code_only && already_uploaded(through, state.1) {
            return Ok(Some((state, None, through, code_only)));
        }
        // 恢复该目录的上次成功记录；本批次进度另由 active 发布。
        set_dav_badge(db.dav_badge(state.0)?);
        let task = db.begin_dav_round(state.0, &state.3)?;
        Ok::<_, rusqlite::Error>(Some((state, Some(task), through, code_only)))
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
    let activity = Round::begin_dav(manual_size.is_some() && request.is_none());
    let result = (|| {
        let _ = db::with(|db| db.dav_log("info", "开始 WebDAV 同步，读取云端密钥"));
        let keys = endpoint
            .unlock_cached(credentials, &config.sync_password)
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
        let wire_lane = format!("dav:field:wire:{}:{}", config.namespace, state.2);
        let wire_progress = || db::with(|db| db::sync_v2::log::cursor(db.connection(), &wire_lane))
            .and_then(Result::ok).ok_or("无法读取云端发送进度");
        let mut wire_before = if through.is_some() { wire_progress()? } else { 0 };
        let result = loop {
            let round = endpoint
                .sync_once(
                    credentials,
                    &keys,
                    size,
                    operation,
                    state.clone(),
                    &activity,
                    (through, &mut temp_files, request.map(|request| (request.ids.as_slice(), code_only))),
                )
                .map_err(|err| {
                    if matches!(err, LogError::Paused) {
                        return if activity.stop_requested() { PAUSED } else { FIELD_PAUSED };
                    }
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
            let after = db::with(|db| {
                db::sync_v2::log::cursor(
                    db.connection(), &db::sync_v2::log::dav_push_lane(&config.namespace, &state.2),
                )
            })
            .and_then(Result::ok)
            .ok_or("无法读取本机上传进度")?;
            let wire_after = wire_progress()?;
            if after >= through {
                let marks_pending = if let Some(request) = request {
                    db::with(|db| db::sync_v2::log::selected_code_sequences(
                        db.connection(), &config.namespace, &request.ids,
                    )).and_then(Result::ok).ok_or("无法读取代码标识上传进度")?.len()
                } else { 0 };
                if marks_pending == 0 || wire_after <= wire_before { break result; }
                wire_before = wire_after;
                continue;
            }
            if after <= state.1 && wire_after <= wire_before {
                return Err("本机上传进度未推进");
            }
            state.1 = after;
            wire_before = wire_after;
        };
        if result.is_ok() {
            activity.dav_step(crate::sync_activity::DavStep::Finalize);
            endpoint.clean_head_temps(credentials, temp_files, &activity);
            endpoint.complete_dav_round();
            activity.complete();
        }
        result
    })();
    db::with(|db| {
        db.finish_dav_round(task, result.is_err())?;
        set_dav_badge(db.dav_badge(target)?);
        let _ = db.dav_log(
            if result.is_ok() { "info" } else { "error" },
            if result.is_ok() {
                "WebDAV 同步完成"
            } else {
                "WebDAV 同步未完成"
            },
        );
        Ok::<_, rusqlite::Error>(())
    })
    .ok_or("无法打开本机数据库")?
    .map_err(|_| "无法保存本机同步任务")?;
    result
}
