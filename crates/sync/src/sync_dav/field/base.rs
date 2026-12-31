use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{FieldDav, LogError, Seed};
use crate::sync_v2::{Change, ChangeBatchV2, Op, field_batch::FIELD_WIRE_LIMIT};

const DONE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Done {
    epoch: [u8; 16],
    end: i64,
    blocks: Vec<Block>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    after: i64,
    end: i64,
    digest: [u8; 32],
}

impl Seed {
    fn base_context(&self, entry: &str) -> String {
        let epoch = self.epoch_id();
        format!("clipline/field/base/{}/{epoch}/{entry}", self.device)
    }

    fn check_base(&self, batch: &ChangeBatchV2) -> Result<(), LogError> {
        for (index, change) in batch.changes().iter().enumerate() {
            let head = &change.head;
            if head.origin_device != self.device
                || head.origin_seq != batch.after() + index as i64 + 1
                || head.parent.is_some()
                || head.other_parent.is_some()
                || head.op == Op::Resolve
            {
                return Err(LogError::Diverged);
            }
        }
        Ok(())
    }
}

impl FieldDav<'_> {
    /// 调用方提供可跨轮次重读的同一份本机快照。
    pub(in crate::sync_dav) fn publish_base(
        &mut self,
        local: &str,
        seed: &Seed,
        changes: Vec<Change>,
        stopped: impl Fn() -> bool,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<(), LogError> {
        if local != seed.device {
            return Err(LogError::Diverged);
        }
        self.require_seed(seed)?;
        let batches = ChangeBatchV2::pack_field(0, changes).map_err(|_| LogError::Diverged)?;
        let mut done = Done {
            epoch: seed.epoch,
            end: 0,
            blocks: Vec::new(),
        };
        let total = batches.len();
        progress(0, total);
        for batch in batches {
            if stopped() {
                return Err(LogError::Paused);
            }
            seed.check_base(&batch)?;
            self.require_seed(seed)?;
            let wire = self.publish_base_block(seed, &batch)?;
            done.blocks.push(Block {
                after: batch.after(),
                end: batch.end(),
                digest: Sha256::digest(wire).into(),
            });
            done.end = batch.end();
            progress(done.blocks.len(), total);
        }
        if stopped() {
            return Err(LogError::Paused);
        }
        self.require_seed(seed)?;
        let path = ["field", "base", &seed.device, "done.enc"];
        let context = seed.base_context("done");
        match self.read_record::<Done>(&path, &context, DONE_LIMIT)? {
            Some(saved) if saved == done => {}
            Some(_) => return Err(LogError::Diverged),
            None => self.write_record(&path, &context, &done, DONE_LIMIT)?,
        }
        self.require_seed(seed)
    }

    fn publish_base_block(
        &mut self,
        seed: &Seed,
        batch: &ChangeBatchV2,
    ) -> Result<Vec<u8>, LogError> {
        let name = format!("{}.log.enc", batch.after());
        let path = ["field", "base", &seed.device, &name];
        let context = seed.base_context(&batch.after().to_string());
        let wire = match self.get_wire(&path, FIELD_WIRE_LIMIT)? {
            Some(saved) => saved,
            None => {
                let wire = batch
                    .seal_field(self.keys, &context, false)
                    .map_err(|_| LogError::Diverged)?;
                let written = self.put_wire(&path, &wire, FIELD_WIRE_LIMIT);
                match self.get_wire(&path, FIELD_WIRE_LIMIT)? {
                    Some(saved) => saved,
                    None => {
                        written?;
                        return Err(LogError::Paused);
                    }
                }
            }
        };
        let saved = ChangeBatchV2::open_field(self.keys, &context, batch.after(), &wire)
            .map_err(|_| LogError::Diverged)?;
        if &saved != batch {
            return Err(LogError::Diverged);
        }
        Ok(wire)
    }

    pub(in crate::sync_dav) fn read_base(
        &self,
        seed: &Seed,
    ) -> Result<Option<Vec<Change>>, LogError> {
        self.require_seed(seed)?;
        let path = ["field", "base", &seed.device, "done.enc"];
        let context = seed.base_context("done");
        let Some(done) = self.read_record::<Done>(&path, &context, DONE_LIMIT)? else {
            return Ok(None);
        };
        if done.epoch != seed.epoch {
            return Err(LogError::Diverged);
        }
        let mut after = 0;
        let mut changes = Vec::new();
        for block in done.blocks {
            if block.after != after || block.end <= after {
                return Err(LogError::Diverged);
            }
            let name = format!("{after}.log.enc");
            let path = ["field", "base", &seed.device, &name];
            let wire = self
                .get_wire(&path, FIELD_WIRE_LIMIT)?
                .ok_or(LogError::Paused)?;
            if <[u8; 32]>::from(Sha256::digest(&wire)) != block.digest {
                return Err(LogError::Diverged);
            }
            let context = seed.base_context(&after.to_string());
            let batch = ChangeBatchV2::open_field(self.keys, &context, after, &wire)
                .map_err(|_| LogError::Diverged)?;
            seed.check_base(&batch)?;
            if batch.end() != block.end {
                return Err(LogError::Diverged);
            }
            after = block.end;
            changes.extend_from_slice(batch.changes());
        }
        if after != done.end {
            return Err(LogError::Diverged);
        }
        self.require_seed(seed)?;
        Ok(Some(changes))
    }
}
