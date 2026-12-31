use serde::{Deserialize, Serialize};

use super::{Error, FieldDav, HEAD_LIMIT, LogError, Seed, valid_device};
use crate::sync_v2::{Change, ChangeBatchV2, field_batch::FIELD_WIRE_LIMIT};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    cursor: i64,
}

impl FieldDav<'_> {
    pub(in crate::sync_dav) fn head(
        &self,
        seed: &Seed,
        device: &str,
    ) -> Result<Option<i64>, LogError> {
        Self::validate_device(device)?;
        let name = format!("{device}.head.enc");
        let context = Self::stream_context(seed, "head", device, "");
        let head: Option<Head> =
            self.read_record(&["field", "heads", &name], &context, HEAD_LIMIT)?;
        match head {
            Some(Head { cursor }) if cursor < 0 => Err(LogError::Head),
            _ => Ok(head.map(|head| head.cursor)),
        }
    }

    pub(in crate::sync_dav) fn active_devices(&self, seed: &Seed) -> Result<Vec<String>, LogError> {
        let devices = self
            .endpoint
            .list_stream_heads(self.credentials, &["field", "heads"])
            .map_err(LogError::Dav)?;
        let left = match self
            .endpoint
            .list_files(self.credentials, &["field", "left"], |name| {
                name.strip_suffix(".enc").is_some_and(valid_device)
            }) {
            Ok(names) => names.into_iter().collect::<std::collections::BTreeSet<_>>(),
            Err(Error::Http(404)) => Default::default(),
            Err(error) => return Err(LogError::Dav(error)),
        };
        let mut active = Vec::with_capacity(devices.len());
        for device in devices {
            if left.contains(&format!("{device}.enc")) && self.has_left(seed, &device)? {
                continue;
            }
            active.push(device);
        }
        Ok(active)
    }

    pub(in crate::sync_dav) fn has_left(
        &self,
        seed: &Seed,
        device: &str,
    ) -> Result<bool, LogError> {
        Self::validate_device(device)?;
        let name = format!("{device}.enc");
        let context = Self::stream_context(seed, "left", device, "");
        match self.read_record::<String>(&["field", "left", &name], &context, HEAD_LIMIT)? {
            Some(saved) if saved == device => Ok(true),
            Some(_) => Err(LogError::Diverged),
            None => Ok(false),
        }
    }

    #[cfg(test)]
    pub(in crate::sync_dav) fn mark_left(
        &mut self,
        seed: &Seed,
        local: &str,
    ) -> Result<(), LogError> {
        self.require_seed(seed)?;
        if !self.has_left(seed, local)? {
            let name = format!("{local}.enc");
            let context = Self::stream_context(seed, "left", local, "");
            self.write_record(
                &["field", "left", &name],
                &context,
                &local.to_owned(),
                HEAD_LIMIT,
            )?;
        }
        self.require_seed(seed)
    }

    pub(in crate::sync_dav) fn register_head(
        &mut self,
        seed: &Seed,
        local: &str,
    ) -> Result<(), LogError> {
        self.require_seed(seed)?;
        if self.head(seed, local)?.is_none() {
            self.write_head(seed, local, 0)?;
        }
        self.require_seed(seed)
    }

    pub(super) fn advertise_code_marks(&mut self, seed: &Seed, device: &str) -> Result<(), LogError> {
        Self::validate_device(device)?;
        let file = format!("{device}.code.enc");
        let context = Self::stream_context(seed, "code-capability", device, "");
        let path = ["field", "heads", &file];
        let supported = self.read_record::<u8>(&path, &context, HEAD_LIMIT)?;
        if supported != Some(1) {
            self.write_record(&path, &context, &1u8, HEAD_LIMIT)?;
        }
        Ok(())
    }

    pub(super) fn code_marks_supported(&self, seed: &Seed, device: &str) -> Result<bool, LogError> {
        Self::validate_device(device)?;
        let file = format!("{device}.code.enc");
        let context = Self::stream_context(seed, "code-capability", device, "");
        Ok(self.read_record::<u8>(&["field", "heads", &file], &context, HEAD_LIMIT)? == Some(1))
    }

    pub(super) fn code_marks_ready(&self, seed: &Seed) -> Result<bool, LogError> {
        for device in self.active_devices(seed)? {
            if !self.code_marks_supported(seed, &device)? { return Ok(false); }
        }
        Ok(true)
    }

    pub(in crate::sync_dav) fn publish_log(
        &mut self,
        seed: &Seed,
        local: &str,
        batch: &ChangeBatchV2,
        publish_objects: impl FnOnce(&[Change]) -> Result<(), LogError>,
    ) -> Result<(), LogError> {
        self.require_seed(seed)?;
        let code_marks = batch.changes().iter().any(|change| change.head.code_digest.is_some());
        let protected;
        let seed = if code_marks {
            if !self.code_marks_ready(seed)? {
                return Err(LogError::Diverged);
            }
            self.protect_code_mark_history(seed)?;
            protected = Seed { version: super::CODE_MARK_VERSION, ..seed.clone() };
            &protected
        } else {
            seed
        };
        let previous = self.head(seed, local)?.unwrap_or(0);
        if previous != batch.after() && previous != batch.end() {
            return Err(LogError::Diverged);
        }
        let name = format!("{}.log.enc", batch.after());
        let path = ["field", "logs", local, &name];
        let context = Self::stream_context(seed, "log", local, &batch.after().to_string());
        let wire = match self.get_wire(&path, FIELD_WIRE_LIMIT)? {
            Some(wire) => wire,
            None if previous == batch.end() => return Err(LogError::Diverged),
            None => {
                publish_objects(batch.changes())?;
                let wire = batch
                    .seal_field(self.keys, &context, code_marks)
                    .map_err(|_| LogError::Diverged)?;
                let written = self.put_wire(&path, &wire, FIELD_WIRE_LIMIT);
                match self.get_wire(&path, FIELD_WIRE_LIMIT)? {
                    Some(wire) => wire,
                    None => {
                        written?;
                        return Err(LogError::Paused);
                    }
                }
            }
        };
        let confirmed = ChangeBatchV2::open_field(self.keys, &context, batch.after(), &wire)
            .map_err(|_| LogError::Diverged)?;
        if &confirmed != batch {
            return Err(LogError::Diverged);
        }
        self.require_seed(seed)?;
        if previous != batch.end() {
            self.write_head(seed, local, batch.end())?;
        }
        self.require_seed(seed)
    }

    pub(in crate::sync_dav) fn read_log(
        &self,
        seed: &Seed,
        device: &str,
        after: i64,
        head: i64,
    ) -> Result<ChangeBatchV2, LogError> {
        Self::validate_device(device)?;
        let name = format!("{after}.log.enc");
        let context = Self::stream_context(seed, "log", device, &after.to_string());
        let wire = match self.get_wire(&["field", "logs", device, &name], FIELD_WIRE_LIMIT)? {
            Some(wire) => wire,
            None => self.field_bundle_frame(seed, device, after, head)?,
        };
        let batch = ChangeBatchV2::open_field(self.keys, &context, after, &wire)
            .map_err(|_| LogError::Diverged)?;
        if batch.end() > head {
            return Err(LogError::Diverged);
        }
        Ok(batch)
    }

    fn write_head(&mut self, seed: &Seed, local: &str, cursor: i64) -> Result<(), LogError> {
        let name = format!("{local}.head.enc");
        let context = Self::stream_context(seed, "head", local, "");
        self.write_record(
            &["field", "heads", &name],
            &context,
            &Head { cursor },
            HEAD_LIMIT,
        )
    }

    pub(super) fn stream_context(seed: &Seed, kind: &str, device: &str, suffix: &str) -> String {
        format!(
            "clipline/field/{kind}/{}/{device}/{suffix}",
            seed.epoch_id()
        )
    }

    fn validate_device(device: &str) -> Result<(), LogError> {
        if valid_device(device) {
            Ok(())
        } else {
            Err(LogError::Dav(Error::Path))
        }
    }
}
