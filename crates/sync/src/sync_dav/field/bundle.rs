use super::{Error, FieldDav, HEAD_LIMIT, LogError, Method, Seed};
use crate::{
    sync_activity::Round,
    sync_dav::{
        bundle::{BUNDLE_MAX_BYTES, Bundle, Range, loose_after},
        merge::Budget,
    },
    sync_v2::{ChangeBatchV2, field_batch::FIELD_WIRE_LIMIT},
};

const INPUTS: usize = 8;

impl FieldDav<'_> {
    fn list_logs(&self, device: &str) -> Result<Vec<String>, LogError> {
        self.endpoint
            .list_files(self.credentials, &["field", "logs", device], |name| {
                loose_after(name).is_some() || Range::parse(name).is_some()
            })
            .map_err(LogError::Dav)
    }

    fn open_bundle(
        &self,
        seed: &Seed,
        device: &str,
        range: Range,
        wire: Vec<u8>,
    ) -> Result<Bundle, LogError> {
        let context = Self::stream_context(seed, "bundle", device, &range.name());
        Bundle::open_with(self.keys, &context, range, wire, true, |after, data| {
            let context = Self::stream_context(seed, "log", device, &after.to_string());
            ChangeBatchV2::open_field(self.keys, &context, after, data)
                .map(|batch| batch.end())
                .map_err(|_| LogError::Diverged)
        })
    }

    pub(super) fn field_bundle_frame(
        &self,
        seed: &Seed,
        device: &str,
        after: i64,
        head: i64,
    ) -> Result<Vec<u8>, LogError> {
        let names = self.list_logs(device)?;
        let (name, range) = names
            .iter()
            .filter_map(|name| Some((name, Range::parse(name)?)))
            .filter(|(_, range)| range.covers(after))
            .max_by_key(|(_, range)| range.end)
            .ok_or(LogError::Dav(Error::Http(404)))?;
        let wire = self
            .get_wire(&["field", "logs", device, name], BUNDLE_MAX_BYTES)?
            .ok_or(LogError::Dav(Error::Http(404)))?;
        let bundle = self.open_bundle(seed, device, range, wire)?;
        bundle.check_head(head)?;
        Ok(bundle.frame(after)?.to_vec())
    }

    /// 仅整理本机已发布的散块。已存在包的剩余散块须逐个比对后才删除。
    pub(in crate::sync_dav) fn compact_logs(
        &mut self,
        seed: &Seed,
        local: &str,
        head: i64,
        activity: &Round,
        budget: &mut Budget,
    ) -> Result<(), LogError> {
        if budget.remaining() < 2 * INPUTS + 6 || activity.maintenance_should_stop() {
            return Ok(());
        }
        budget.charge()?;
        let names = self.list_logs(local)?;
        let mut loose = names
            .iter()
            .filter_map(|name| Some((loose_after(name)?, name.as_str())))
            .filter(|(after, _)| *after < head)
            .collect::<Vec<_>>();
        loose.sort_unstable();
        let ranges = names
            .iter()
            .filter_map(|name| Some((name.as_str(), Range::parse(name)?)))
            .collect::<Vec<_>>();
        if let Some((name, range)) = ranges
            .iter()
            .copied()
            .find(|(_, range)| loose.iter().any(|(after, _)| range.covers(*after)))
        {
            budget.charge()?;
            let wire = self
                .get_wire(&["field", "logs", local, name], BUNDLE_MAX_BYTES)?
                .ok_or(LogError::Paused)?;
            let bundle = self.open_bundle(seed, local, range, wire)?;
            bundle.check_head(head)?;
            for (after, input) in loose
                .into_iter()
                .filter(|(after, _)| range.covers(*after))
                .take(INPUTS)
            {
                budget.charge()?;
                let saved = self
                    .get_wire(&["field", "logs", local, input], FIELD_WIRE_LIMIT)?
                    .ok_or(LogError::Paused)?;
                if bundle.frame(after)? != saved {
                    return Err(LogError::Diverged);
                }
                self.delete_input(local, input, activity, budget)?;
            }
            return Ok(());
        }
        if loose.len() < INPUTS {
            return Ok(());
        }
        let mut plan: Option<Bundle> = None;
        let mut inputs = Vec::new();
        for (after, name) in loose.into_iter().take(INPUTS) {
            budget.charge()?;
            let wire = self
                .get_wire(&["field", "logs", local, name], FIELD_WIRE_LIMIT)?
                .ok_or(LogError::Paused)?;
            let context = Self::stream_context(seed, "log", local, &after.to_string());
            let batch = ChangeBatchV2::open_field(self.keys, &context, after, &wire)
                .map_err(|_| LogError::Diverged)?;
            if batch.end() > head {
                return Err(LogError::Diverged);
            }
            let piece = Bundle::loose_decoded(after, batch.end(), wire, true);
            if let Some(current) = plan.as_mut() {
                if !current.append(&piece) {
                    break;
                }
            } else if piece.fits() {
                plan = Some(piece);
            } else {
                continue;
            }
            inputs.push(name);
        }
        let Some(bundle) = plan.filter(|_| inputs.len() >= 2) else {
            return Ok(());
        };
        let range = bundle.range;
        if ranges
            .iter()
            .any(|(_, previous)| previous.start < range.end && previous.end > range.start)
        {
            return Err(LogError::Diverged);
        }
        let name = range.name();
        let path = ["field", "logs", local, &name];
        let context = Self::stream_context(seed, "bundle", local, &name);
        budget.charge()?;
        self.require_seed(seed)?;
        budget.charge()?;
        let written = self
            .endpoint
            .request_bounded(
                Method::Put,
                &path,
                self.credentials,
                &bundle.seal_with(self.keys, &context)?,
                BUNDLE_MAX_BYTES,
            )
            .map_err(LogError::Dav);
        budget.charge()?;
        let saved = match self.get_wire(&path, BUNDLE_MAX_BYTES)? {
            Some(saved) => saved,
            None => {
                written?;
                return Err(LogError::Paused);
            }
        };
        let confirmed = self.open_bundle(seed, local, range, saved)?;
        for name in &inputs {
            let after = loose_after(name).ok_or(LogError::Diverged)?;
            if confirmed.frame(after)? != bundle.frame(after)? {
                return Err(LogError::Diverged);
            }
        }
        budget.charge()?;
        self.require_seed(seed)?;
        for name in inputs {
            self.delete_input(local, name, activity, budget)?;
        }
        Ok(())
    }

    fn delete_input(
        &self,
        local: &str,
        name: &str,
        activity: &Round,
        budget: &mut Budget,
    ) -> Result<(), LogError> {
        if activity.maintenance_should_stop() {
            return Err(LogError::Paused);
        }
        budget.charge()?;
        self.endpoint
            .request_bounded(
                Method::Delete,
                &["field", "logs", local, name],
                self.credentials,
                &[],
                HEAD_LIMIT,
            )
            .map(|_| ())
            .map_err(LogError::Dav)
    }
}
