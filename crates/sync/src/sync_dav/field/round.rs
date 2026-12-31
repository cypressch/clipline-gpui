use std::{collections::BTreeMap, path::Path};

use clip_store::{
    db::{self, device_scope::Groups, sync_records, sync_v2::log},
    settings::{self, SyncChunkSize},
};

use super::{FieldDav, LogError, Seed, session::field_state};
use crate::{
    sync_activity::{DavStep, Phase, Round},
    sync_crypto::Keys,
    sync_dav::{Endpoint, merge::Budget, round::SyncRound},
    sync_v2::{ChangeBatchV2, outgoing::outgoing, receive},
    sync_worker::Transfer,
};

impl Endpoint {
    pub(in crate::sync_dav) fn compact_field_round(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        size: SyncChunkSize,
        operation: Transfer,
        (target, device, direction, through): (i64, &str, &str, Option<i64>),
        selection: Option<(&[u64], bool)>,
        activity: &Round,
    ) -> Result<SyncRound, LogError> {
        activity.dav_step(DavStep::VerifyFolder);
        let namespace = self.namespace(keys, credentials.0);
        let mut io = FieldDav::new(self, credentials, keys);
        let (seed, archive) = db::with(|db| {
            let conn = db.connection();
            if field_state(conn, &namespace)?.as_deref() != Some("field") {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let seed = sync_records::read_dav_bundle_state(
                conn,
                &format!("sync_v2_field_seed:{namespace}"),
            )?;
            Ok::<_, rusqlite::Error>((seed, log::dav_archive(conn, &namespace)?))
        })
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)?;
        let seed: Seed = serde_json::from_str(seed.as_deref().ok_or(LogError::Diverged)?)
            .map_err(|_| LogError::Diverged)?;
        io.require_seed(&seed)?;
        let archived: BTreeMap<String, i64> =
            serde_json::from_str(archive.as_deref().ok_or(LogError::Diverged)?)
                .map_err(|_| LogError::Diverged)?;
        let latest = self.v1_heads_snapshot(credentials, keys)?;
        if latest != archived && direction != "push" && operation != Transfer::Push
            && !activity.stop_requested() && latest.get(device)==archived.get(device)
            && archived.iter().all(|(k,v)|latest.get(k).is_some_and(|n|n>=v))
             {
            self.import_archive(credentials,keys,&namespace,device,&latest)?;
            let updated=serde_json::to_string(&latest).map_err(|_|LogError::Diverged)?;
            let changed=db::with(|db|db.connection().execute(
                "UPDATE meta SET value=?1 WHERE key='sync_v2_dav_archive:'||?2 AND value=?3",
                rusqlite::params![updated,namespace,archive])).ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
            if changed!=1 {return Err(LogError::Diverged);}
        } else if latest != archived {
            return Err(LogError::Diverged.at(
                "旧设备日志已变化，请核对目录和旧设备后继续",
                "Legacy logs changed. Check the folder and older devices before resuming.",
            ));
        }
        let push = direction != "pull" && operation != Transfer::Pull;
        let pull = direction != "push" && operation != Transfer::Push;
        let prefs = settings::read_settings_file().0.sync;
        let root = clip_store::paths::data_dir();
        // 已登记的接收端也需要声明协议能力。声明不携带卡片或发送水位。
        if pull && !push && !activity.stop_requested() {
            let _ = io.advertise_code_marks(&seed, device);
        }
        let pushed = if push && !activity.stop_requested() {
            activity.phase(Phase::Push);
            activity.dav_step(DavStep::ScanLocal);
            io.push_next_field(
                &seed,
                &namespace,
                &root,
                (target, device, size, through),
                Groups::from_publish(&prefs),
                selection,
                activity,
            )
        } else {
            Ok(false)
        };
        let pulled = if pull && !activity.stop_requested() && pushed.is_ok() {
            activity.phase(Phase::Pull);
            activity.dav_step(DavStep::ScanCloud);
            io.active_devices(&seed)
                .map_err(|error| match error {
                    LogError::Dav(dav) => dav,
                    _ => super::Error::Listing,
                })
                .map(|devices| {
                    let groups = Groups {
                        settings: prefs.sync_allowed_settings,
                        ..Groups::ALL
                    };
                    devices
                        .into_iter()
                        .filter(|peer| peer != device)
                        .map(|peer| {
                            let result = db::with(|db| {
                                db::device_scope::cloud_receive(db.connection(), &peer, groups)
                            })
                            .ok_or(LogError::DbUnavailable)
                            .and_then(|result| result.map_err(LogError::Database))
                            .and_then(|receive| {
                                io.pull_field(&seed, &namespace, &root, &peer, receive, target, activity)
                            });
                            (peer, result)
                        })
                        .collect()
                })
        } else {
            Ok(Vec::new())
        };
        if !activity.stop_requested() {
            let changed = db::with(|db| crate::sync_v2::initial_image::retry(db.connection(), &root))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?;
            if changed {
                clip_store::hooks::reload_from_disk();
            }
        }
        let code_marks = if through.is_none() && pull && !activity.stop_requested() {
            self.migrate_code_marks(credentials, keys, &io, &seed, &namespace, activity)
        } else {
            Ok(())
        };
        if through.is_none() && pushed.is_ok() && code_marks.is_ok() && !activity.stop_requested() {
            if push {
                activity.phase(Phase::Push);
                io.retry_baseline_upload(&namespace, &root, target, size, activity)?;
            }
            if pull && !activity.stop_requested() {
                activity.phase(Phase::Pull);
                io.retry_missing(&namespace, &root, activity)?;
            }
        }
        if through.is_none()
            && pushed.is_ok()
            && code_marks.is_ok()
            && !activity.maintenance_should_stop()
        {
            if pull && pulled.is_ok() {
                io.repair_receipts(&seed, &namespace, activity)?;
            }
            let mut budget = Budget::default();
            if push {
                let key = format!("sync_v2_field_bundle:{namespace}:{device}");
                let counter =
                    db::with(|db| sync_records::read_dav_bundle_state(db.connection(), &key))
                        .and_then(Result::ok)
                        .flatten();
                if counter
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .is_some_and(|value| value >= 8)
                {
                    let cursor =
                        db::with(|db| log::cursor(db.connection(), &wire_lane(&namespace, device)))
                            .and_then(Result::ok)
                            .unwrap_or(0);
                    activity.dav_step(DavStep::CompactLogs);
                    let result = io.compact_logs(&seed, device, cursor, activity, &mut budget);
                    if result.is_ok()
                        || matches!(
                            result,
                            Err(LogError::Dav(super::Error::Http(403 | 405 | 501)))
                        )
                    {
                        let new = if result.is_ok() { "0" } else { "unsupported" };
                        let _ = db::with(|db| {
                            sync_records::write_dav_bundle_state(db.connection(), &key, new)
                        });
                    }
                    if matches!(result, Err(LogError::Dav(super::Error::Cooldown(_)))) {
                        return Ok(SyncRound {
                            pushed,
                            pulled,
                            code_marks,
                        });
                    }
                }
            }
        }
        let pushed = if push && operation == Transfer::Push && pushed.is_ok() && !activity.stop_requested() {
            io.check_code_mark_upload(&namespace).and(pushed)
        } else {
            pushed
        };
        Ok(SyncRound {
            pushed,
            pulled,
            code_marks,
        })
    }
}

impl Endpoint {
    fn migrate_code_marks(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        io: &FieldDav<'_>,
        seed: &Seed,
        namespace: &str,
        activity: &Round,
    ) -> Result<(), LogError> {
        let needed = db::with(|db| clip_store::db::code_marks::legacy(db.connection()))
            .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        if !needed { return Ok(()); }
        activity.dav_step(DavStep::ImportMarks);
        let verified = self.import_code_marks(credentials, keys, namespace, activity, |peer| {
            io.code_marks_supported(seed, peer)
        })? && io.code_marks_ready(seed)?;
        if verified {
            db::with(|db| clip_store::db::code_marks::mark_verified(db.connection(), "webdav", namespace))
                .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        }
        Ok(())
    }
}

impl FieldDav<'_> {
    fn check_code_mark_upload(&self, namespace: &str) -> Result<(), LogError> {
        let key = format!("code_marks_blocked:{namespace}");
        let state = db::with(|db| sync_records::read_dav_bundle_state(db.connection(), &key))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        match state.as_deref() {
            Some("1") => Err(LogError::CodeMarksWaiting),
            Some("check_failed") => Err(LogError::CodeMarksCheckFailed),
            _ => Ok(()),
        }
    }

    fn push_next_field(
        &mut self,
        seed: &Seed,
        namespace: &str,
        root: &Path,
        (target, device, size, through): (i64, &str, SyncChunkSize, Option<i64>),
        groups: Groups,
        selection: Option<(&[u64], bool)>,
        activity: &Round,
    ) -> Result<bool, LogError> {
        let lane = log::dav_push_lane(namespace, device);
        let wire_lane = wire_lane(namespace, device);
        let already_shared = db::with(|db| db.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_dav_confirmed WHERE root=?1 AND family='item.code_mark')",
            [namespace], |row| row.get::<_, bool>(0),
        )).ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        if already_shared { self.protect_code_mark_history(seed)?; }
        let marks_pending = db::with(|db| db.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_entity_head h JOIN sync_field_change ch USING(change_id)
             JOIN item i ON i.uid=ch.uid AND i.kind=0 AND i.deleted_at IS NULL
             WHERE h.entity='item.code_mark' AND h.uid=i.uid||':'||code_digest(i.text)
             AND NOT EXISTS(SELECT 1 FROM sync_dav_confirmed s
                 WHERE s.root=?1 AND s.change_id=h.change_id AND s.family='item.code_mark'))",
            [namespace], |row| row.get::<_, bool>(0),
        )).ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        let advertised = self.advertise_code_marks(seed, device);
        let capability = if marks_pending {
            advertised.and_then(|()| self.code_marks_ready(seed))
        } else {
            Ok(false)
        };
        let (code_marks, blocked) = match capability {
            Ok(true) => (true, "0"),
            Ok(false) if marks_pending => (false, "1"),
            Ok(false) => (false, "0"),
            Err(_) => (false, "check_failed"),
        };
        let code_only = selection.is_some_and(|(_, only)| only);
        let selected = if let Some((ids, _)) = selection {
            db::with(|db| log::selected_code_sequences(db.connection(), namespace, ids))
                .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?
        } else {
            Vec::new()
        };
        db::with(|db| sync_records::write_dav_bundle_state(db.connection(),
            &format!("code_marks_blocked:{namespace}"),
            blocked))
            .ok_or(LogError::DbUnavailable)?.map_err(LogError::Database)?;
        if code_only && !selected.is_empty() && !code_marks {
            return self.check_code_mark_upload(namespace).map(|()| false);
        }
        let (local_after, wire_after, local_scan_end, pending) = db::with(|db| {
            let conn = db.connection();
            let local_after = log::cursor(conn, &lane).map_err(LogError::Database)?;
            let wire_after = log::cursor(conn, &wire_lane).map_err(LogError::Database)?;
            let changes = if code_only { None } else { outgoing(
                conn,
                local_after,
                groups,
                SyncChunkSize::Mb20,
                through,
                true,
                code_marks,
            )? };
            let mut pending = Vec::new();
            if code_marks {
                for &seq in &selected {
                    let batch = outgoing(conn, seq - 1, groups, size, Some(seq), true, true)?
                        .ok_or(LogError::Diverged)?;
                    pending.push((local_after, batch.changes()[0].clone()));
                }
            }
            if code_marks && through.is_none() {
                let mut stmt = conn.prepare(
                    "SELECT ch.seq FROM sync_field_change ch JOIN sync_field f USING(change_id)
                     WHERE ch.seq<=?1 AND f.family='item.code_mark'
                       AND NOT EXISTS(SELECT 1 FROM sync_dav_confirmed s WHERE s.root=?2 AND s.change_id=f.change_id AND s.family='item.code_mark')
                     ORDER BY ch.seq LIMIT 32",
                ).map_err(LogError::Database)?;
                let seqs = stmt.query_map(rusqlite::params![local_after, namespace], |row| row.get::<_, i64>(0))
                    .map_err(LogError::Database)?;
                for seq in seqs {
                    let seq = seq.map_err(LogError::Database)?;
                    let batch = outgoing(conn, seq - 1, groups, size, Some(seq), true, true)?
                        .ok_or(LogError::Diverged)?;
                    pending.push((local_after, batch.changes()[0].clone()));
                }
            }
            if !pending.is_empty() && through.is_none() {
                return Ok((local_after, wire_after, local_after, pending));
            }
            if let Some(batch) = &changes {
                for (index, change) in batch.changes().iter().enumerate() {
                    let wanted = if change.head.code_digest.is_some() {
                        code_marks && through.is_none()
                            && !log::dav_family_confirmed(conn, namespace, &change.head.id, "item.code_mark")
                                .map_err(LogError::Database)?
                    } else {
                        !log::field_seen(conn, namespace, &change.head.id).map_err(LogError::Database)?
                    };
                    if wanted {
                        pending.push((local_after + index as i64 + 1, change.clone()));
                    }
                }
            }
            Ok::<_, LogError>((local_after, wire_after, changes.map_or(local_after, |batch| batch.end()), pending))
        })
        .ok_or(LogError::DbUnavailable)??;
        if local_scan_end == local_after && pending.is_empty() {
            if code_only { return Ok(true); }
            if self.head(seed, device)?.is_none() {
                self.register_head(seed, device)?;
            }
            return Ok(false);
        };
        let batches = ChangeBatchV2::pack_field(
            wire_after,
            pending.iter().map(|(_, change)| change.clone()).collect(),
        )
        .map_err(|_| LogError::Diverged)?;
        let wire_end = if let Some(batch) = batches.first() {
            let objects = FieldDav::new(self.endpoint, self.credentials, self.keys);
            activity.dav_step(DavStep::Publish);
            self.publish_log(seed, device, batch, |records| {
                objects.upload_objects(root, target, size, records, activity)
                    .map_err(|error| LogError::Attachment(Box::new(error)))?;
                activity.dav_step(DavStep::Publish);
                Ok(())
            })?;
            batch.end()
        } else {
            wire_after
        };
        let local_end = if batches.len() > 1 {
            pending[(wire_end - wire_after) as usize - 1].0
        } else {
            local_scan_end
        };
        activity.dav_step(DavStep::SaveProgress);
        db::with(|db| {
            let tx = db.connection().unchecked_transaction()?;
            if log::cursor(&tx, &lane)? != local_after
                || log::cursor(&tx, &wire_lane)? != wire_after
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
            log::advance(&tx, &lane, local_end)?;
            log::advance(&tx, &wire_lane, wire_end)?;
            for (_, change) in pending.iter().take((wire_end - wire_after) as usize) {
                super::confirm_fields(&tx, namespace, change)?;
                log::remember_field_seen(&tx, namespace, &change.head.id)?;
            }
            if wire_end != wire_after {
                let key = format!("sync_v2_field_bundle:{namespace}:{device}");
                match sync_records::read_dav_bundle_state(&tx, &key)?.as_deref() {
                    Some("unsupported") => {}
                    value => {
                        let count = value
                            .and_then(|value| value.parse::<u64>().ok())
                            .unwrap_or(0);
                        sync_records::write_dav_bundle_state(
                            &tx,
                            &key,
                            &count.saturating_add(1).to_string(),
                        )?;
                    }
                }
            }
            tx.commit()
        })
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)?;
        if wire_end != wire_after {
            clip_store::hooks::reload_from_disk();
            activity.committed(Phase::Push);
        }
        Ok(local_end != local_after || wire_end != wire_after)
    }

    fn pull_field(
        &self,
        seed: &Seed,
        namespace: &str,
        root: &Path,
        peer: &str,
        groups: Groups,
        target:i64,
        activity: &Round,
    ) -> Result<i64, LogError> {
        activity.dav_step(DavStep::ScanCloud);
        let head = self.head(seed, peer)?.ok_or(LogError::Head)?;
        let lane = format!("dav:field:pull:{namespace}:{peer}");
        let mut after = db::with(|db| log::cursor(db.connection(), &lane))
            .ok_or(LogError::DbUnavailable)?
            .map_err(LogError::Database)?;
        if after > head {
            return Err(LogError::Diverged);
        }
        while after < head {
            if activity.stop_requested() {
                return Err(LogError::Paused);
            }
            activity.dav_step(DavStep::ReadBatch);
            let batch = self.read_log(seed, peer, after, head)?;
            let (plans, images) =
                db::with(|db| receive::prepare_business(db.connection(), &lane, &batch, groups))
                    .ok_or(LogError::DbUnavailable)?
                    .map_err(|_| LogError::Diverged)?;
            if !images.is_empty() {
                activity.dav_step(DavStep::DownloadAssets);
            }
            let missing = self.restore_objects(root, &images, activity)?;
            self.require_seed(seed)?;
            activity.dav_step(DavStep::ApplyBatch);
            let mut rows = Vec::new();
            after = db::with(|db| {
                let conn = db.connection();
                let (current, _) = receive::prepare_business(conn, &lane, &batch, groups)
                    .map_err(|_| LogError::Diverged)?;
                if plans != current {
                    return Err(LogError::Diverged);
                }
                receive::commit_business_with(conn, root, &lane, &batch, plans, &images, |tx| {
                    super::missing::remember(tx, namespace, &missing)?;
                    for plan in &current {
                        super::confirm_fields(tx, namespace, &plan.accepted)?;
                    }
                    for change in batch.changes() {
                        log::remember_field_seen(tx, namespace, &change.head.id)?;
                    }
                    Ok(())
                }, |change| {
                    rows.extend(crate::sync_worker::DavRow::applied(change)?);
                    Ok(())
                })
                .map_err(LogError::Database)
            })
            .ok_or(LogError::DbUnavailable)??;
            clip_store::hooks::reload_from_disk();
            activity.record_field_pull(target,rows.into_iter());
            activity.committed(Phase::Pull);
        }
        Ok(after)
    }
}

fn wire_lane(namespace: &str, device: &str) -> String {
    format!("dav:field:wire:{namespace}:{device}")
}
