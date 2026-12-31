//! 同步日志块：从已固定的版本打包，密文与发送设备和起始水位绑定。
#![allow(dead_code)]

use crate::db::sync::SyncDbExt as _;
use clip_store::settings::SyncChunkSize;
use clip_store::db::Db;
use crate::db::sync::Change;
use crate::db::sync::JournalRow;
use super::sync_crypto;
use super::sync_crypto::Keys;
use super::sync_crypto::Kind;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const VERSION: u8 = 1;
const MAX_CHANGES: usize = 256;

#[derive(Debug)]
pub(super) enum Error {
    Db(rusqlite::Error),
    Json(serde_json::Error),
    Crypto(sync_crypto::Error),
    Invalid,
    Limit,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    v: u8,
    after: i64,
    changes: Vec<Change>,
    #[serde(skip)]
    sender: Option<String>,
}

impl Batch {
    pub fn fits_alone(
        change: &Change,
        after: i64,
        size: SyncChunkSize,
    ) -> Result<bool, serde_json::Error> {
        let empty = Self {
            v: VERSION,
            after,
            changes: Vec::new(),
            sender: None,
        };
        Ok(
            serde_json::to_vec(&empty)?.len() + Zeroizing::new(serde_json::to_vec(change)?).len()
                <= plain_limit(size),
        )
    }

    /// 按密文体积分页。返回错误时调用方不得跳过当前变更或推进水位。
    #[cfg(test)]
    pub fn read(db: &Db, after: i64, size: SyncChunkSize) -> Result<Option<Self>, Error> {
        Self::read_scope(db, after, size, false)
    }

    pub(super) fn read_outgoing(
        db: &Db,
        after: i64,
        size: SyncChunkSize,
    ) -> Result<Option<Self>, Error> {
        Self::read_scope(db, after, size, true)
    }

    fn read_scope(
        db: &Db,
        after: i64,
        size: SyncChunkSize,
        exclude_files: bool,
    ) -> Result<Option<Self>, Error> {
        if after < 0 {
            return Err(Error::Invalid);
        }
        let mut batch = Self {
            v: VERSION,
            after,
            changes: Vec::new(),
            sender: None,
        };
        let mut bytes = serde_json::to_vec(&batch).map_err(Error::Json)?.len();
        let cap = plain_limit(size);
        while batch.changes.len() < MAX_CHANGES {
            let change = match db
                .read_sync_change(batch.cursor(), cap, exclude_files)
                .map_err(Error::Db)?
            {
                Some(JournalRow::Change(change)) => change,
                Some(JournalRow::OverLimit) if batch.changes.is_empty() => {
                    return Err(Error::Limit);
                }
                Some(JournalRow::OverLimit) | None => break,
            };
            let encoded = Zeroizing::new(serde_json::to_vec(&change).map_err(Error::Json)?);
            let next_bytes = bytes + encoded.len() + usize::from(!batch.changes.is_empty());
            if next_bytes > cap {
                if batch.changes.is_empty() {
                    return Err(Error::Limit);
                }
                break;
            }
            bytes = next_bytes;
            batch.changes.push(change);
        }
        Ok((!batch.changes.is_empty()).then_some(batch))
    }

    pub(super) fn filter_lan(
        mut self,
        after: i64,
        mut allowed: impl FnMut(&Change) -> rusqlite::Result<bool>,
    ) -> rusqlite::Result<Self> {
        self.after = after;
        let mut accepted = Vec::with_capacity(self.changes.len());
        for change in self.changes {
            if allowed(&change)? {
                accepted.push(change);
            }
        }
        self.changes = accepted;
        Ok(self)
    }

    pub(super) fn cap_at(&mut self, seq: i64) {
        self.changes.truncate(self.changes.partition_point(|change| change.seq <= seq));
    }

    /// 返回可发送的连续前缀，不得跨过尚未支持的记录。
    pub(super) fn supported_prefix(mut self) -> Result<Self, crate::db::sync::incoming::Error> {
        for (index, change) in self.changes.iter().enumerate() {
            if let Err(error) = crate::db::sync::incoming::validate_payload(change) {
                if index == 0 {
                    return Err(error);
                }
                self.changes.truncate(index);
                break;
            }
        }
        Ok(self)
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.changes.truncate(len);
    }

    pub fn sender(&self) -> Option<&str> {
        self.sender.as_deref()
    }

    pub fn after(&self) -> i64 {
        self.after
    }

    pub fn cursor(&self) -> i64 {
        self.changes.last().map_or(self.after, |change| change.seq)
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    pub fn seal(&self, keys: &Keys, device: &str, size: SyncChunkSize) -> Result<Vec<u8>, Error> {
        let context = context(device, self.after)?;
        let plain = Zeroizing::new(serde_json::to_vec(self).map_err(Error::Json)?);
        keys.seal(Kind::Manifest, context.as_bytes(), &plain, wire_limit(size))
            .map_err(Error::Crypto)
    }

    pub fn open(
        keys: &Keys,
        device: &str,
        after: i64,
        size: SyncChunkSize,
        wire: &[u8],
    ) -> Result<Self, Error> {
        let context = context(device, after)?;
        let plain = Zeroizing::new(
            keys.open(Kind::Manifest, context.as_bytes(), wire, wire_limit(size))
                .map_err(Error::Crypto)?,
        );
        let mut batch: Self = serde_json::from_slice(&plain).map_err(Error::Json)?;
        if batch.v != VERSION
            || batch.after != after
            || batch.changes.is_empty()
            || batch.changes.len() > MAX_CHANGES
        {
            return Err(Error::Invalid);
        }
        let mut cursor = after;
        for change in &batch.changes {
            if change.seq <= cursor
                || change.origin_seq <= 0
                || change.origin_device.is_empty()
                || change.change_id != format!("{}:{}", change.origin_device, change.origin_seq)
            {
                return Err(Error::Invalid);
            }
            cursor = change.seq;
        }
        batch.sender = Some(device.to_owned());
        Ok(batch)
    }
}

fn context(device: &str, after: i64) -> Result<String, Error> {
    if after < 0 || !valid_device(device) {
        return Err(Error::Invalid);
    }
    Ok(format!("clipline/log/v1/{device}/{after}"))
}

pub(super) fn valid_device(device: &str) -> bool {
    !device.is_empty()
        && device.len() <= 96
        && device
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(super) fn wire_limit(size: SyncChunkSize) -> usize {
    size.wire_bytes().min(20_000_000)
}

fn plain_limit(size: SyncChunkSize) -> usize {
    wire_limit(size) - sync_crypto::OVERHEAD
}
