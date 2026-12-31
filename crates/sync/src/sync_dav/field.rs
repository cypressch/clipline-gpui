//! WebDAV 字段级同步的首发与紧凑初始包。
mod base;
mod bundle;
pub(crate) mod missing;
mod receipts;
mod round;
mod session;
mod stream;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

use super::{Endpoint, Error, HEAD_LIMIT, LogError, Method};
use crate::{
    sync_batch::valid_device,
    sync_crypto::{Keys, Kind},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldFault {
    Busy,
    Connection,
    Pending,
    Authority,
    LocalState,
    UnresolvedConflict(u64),
    LocalBlocked,
    CleanupRequired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldOutcome {
    Waiting,
    Active,
    Aborted,
    Detached,
}

const VERSION: u8 = 1;
const CODE_MARK_VERSION: u8 = 2;
const SEED_PATH: [&str; 2] = ["field", "seed.enc"];
const ENABLE_DIR: [&str; 2] = ["field", "enable"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Seed {
    version: u8,
    device: String,
    epoch: [u8; 16],
}

impl Seed {
    fn valid(&self) -> bool {
        matches!(self.version, VERSION | CODE_MARK_VERSION) && valid_device(&self.device)
    }

    fn same_epoch(&self, other: &Self) -> bool {
        self.device == other.device && self.epoch == other.epoch
    }

    fn epoch_id(&self) -> String {
        self.epoch
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

pub(super) struct FieldDav<'a> {
    endpoint: &'a Endpoint,
    credentials: (&'a str, &'a str),
    keys: &'a Keys,
    directories: BTreeSet<Vec<String>>,
}

impl Endpoint {
    /// 开启字段级同步前记录云端 v1 水位，用于发现旧端继续写入。
    pub(super) fn v1_heads_snapshot(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
    ) -> Result<BTreeMap<String, i64>, LogError> {
        let mut heads = BTreeMap::new();
        for device in self.list_heads(credentials).map_err(LogError::Dav)? {
            let cursor = self.head_cursor(credentials, keys, &device)?;
            heads.insert(device, cursor);
        }
        Ok(heads)
    }
}

impl<'a> FieldDav<'a> {
    pub(super) fn new(
        endpoint: &'a Endpoint,
        credentials: (&'a str, &'a str),
        keys: &'a Keys,
    ) -> Self {
        Self {
            endpoint,
            credentials,
            keys,
            directories: BTreeSet::new(),
        }
    }

    pub(super) fn seed(&self) -> Result<Option<Seed>, LogError> {
        let seed = self.read_record::<Seed>(&SEED_PATH, "clipline/field/seed", HEAD_LIMIT)?;
        if seed.as_ref().is_some_and(|seed| !seed.valid()) {
            return Err(LogError::Diverged);
        }
        Ok(seed)
    }

    pub(super) fn elect(&mut self, local: &str) -> Result<Option<Seed>, LogError> {
        if !valid_device(local) {
            return Err(LogError::Dav(Error::Path));
        }
        if let Some(seed) = self.seed()? {
            return Ok(Some(seed));
        }
        let name = format!("{local}.enc");
        let path = ["field", "enable", &name];
        let context = format!("clipline/field/enable/{local}");
        match self.read_record::<String>(&path, &context, HEAD_LIMIT)? {
            Some(saved) if saved == local => {}
            Some(_) => return Err(LogError::Diverged),
            None => self.write_record(&path, &context, &local.to_owned(), HEAD_LIMIT)?,
        }
        let names = self
            .endpoint
            .list_files(self.credentials, &ENABLE_DIR, |name| {
                name.strip_suffix(".enc").is_some_and(valid_device)
            })
            .map_err(LogError::Dav)?;
        for contender in names.iter().filter_map(|name| name.strip_suffix(".enc")) {
            if contender < local {
                let name = format!("{contender}.enc");
                let context = format!("clipline/field/enable/{contender}");
                if self
                    .read_record::<String>(&["field", "enable", &name], &context, HEAD_LIMIT)?
                    .as_deref()
                    == Some(contender)
                {
                    return self.seed();
                }
            }
        }
        if let Some(seed) = self.seed()? {
            return Ok(Some(seed));
        }
        let mut epoch = [0; 16];
        getrandom::fill(&mut epoch)
            .map_err(|_| LogError::HeadCrypto(crate::sync_crypto::Error::Random))?;
        let seed = Seed {
            version: VERSION,
            device: local.to_owned(),
            epoch,
        };
        let wire = self.seal_record("clipline/field/seed", &seed, HEAD_LIMIT)?;
        let written = self.put_wire(&SEED_PATH, &wire, HEAD_LIMIT);
        if let Some(current) = self.seed()? {
            return Ok(Some(current));
        }
        written?;
        Err(LogError::Paused)
    }

    fn require_seed(&self, expected: &Seed) -> Result<(), LogError> {
        if self.seed()?.is_some_and(|current| current.same_epoch(expected) && current.version >= expected.version) {
            Ok(())
        } else {
            Err(LogError::Paused)
        }
    }

    fn protect_code_mark_history(&mut self, expected: &Seed) -> Result<(), LogError> {
        let mut current = self.seed()?.filter(|seed| seed.same_epoch(expected)
            && seed.version >= expected.version).ok_or(LogError::Paused)?;
        if current.version < CODE_MARK_VERSION {
            // 先提高加入门槛，再写首个新枚举。原纪元和历史认证上下文保持不变。
            current.version = CODE_MARK_VERSION;
            self.write_record(&SEED_PATH, "clipline/field/seed", &current, HEAD_LIMIT)?;
        }
        self.require_seed(&current)
    }

    fn get_wire(&self, path: &[&str], limit: usize) -> Result<Option<Vec<u8>>, LogError> {
        match self
            .endpoint
            .request_bounded(Method::Get, path, self.credentials, &[], limit)
        {
            Ok(data) => Ok(Some(data)),
            Err(Error::Http(404)) => Ok(None),
            Err(error) => Err(LogError::Dav(error)),
        }
    }

    fn put_wire(&mut self, path: &[&str], wire: &[u8], limit: usize) -> Result<(), LogError> {
        for end in 1..path.len() {
            let parent = &path[..end];
            let key = parent
                .iter()
                .map(|part| (*part).to_owned())
                .collect::<Vec<_>>();
            if !self.directories.contains(&key) {
                match self.endpoint.request_bounded(
                    Method::CreateDirectory,
                    parent,
                    self.credentials,
                    &[],
                    HEAD_LIMIT,
                ) {
                    Ok(_) | Err(Error::Http(405)) => {
                        self.directories.insert(key);
                    }
                    Err(error) => return Err(LogError::Dav(error)),
                }
            }
        }
        self.endpoint
            .request_bounded(Method::Put, path, self.credentials, wire, limit)
            .map(|_| ())
            .map_err(LogError::Dav)
    }

    fn read_record<T: DeserializeOwned>(
        &self,
        path: &[&str],
        context: &str,
        limit: usize,
    ) -> Result<Option<T>, LogError> {
        let Some(wire) = self.get_wire(path, limit)? else {
            return Ok(None);
        };
        let bytes = Zeroizing::new(
            self.keys
                .open(Kind::Manifest, context.as_bytes(), &wire, limit)
                .map_err(LogError::HeadCrypto)?,
        );
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| LogError::Diverged)
    }

    fn seal_record(
        &self,
        context: &str,
        record: &impl Serialize,
        limit: usize,
    ) -> Result<Vec<u8>, LogError> {
        let bytes = Zeroizing::new(serde_json::to_vec(record).map_err(|_| LogError::Diverged)?);
        self.keys
            .seal(Kind::Manifest, context.as_bytes(), &bytes, limit)
            .map_err(LogError::HeadCrypto)
    }

    fn write_record<T: Serialize + DeserializeOwned + PartialEq>(
        &mut self,
        path: &[&str],
        context: &str,
        record: &T,
        limit: usize,
    ) -> Result<(), LogError> {
        let wire = self.seal_record(context, record, limit)?;
        let written = self.put_wire(path, &wire, limit);
        if self.read_record::<T>(path, context, limit)?.as_ref() == Some(record) {
            return Ok(());
        }
        written?;
        Err(LogError::Diverged)
    }
}

fn confirm_fields(
    tx: &rusqlite::Transaction<'_>, root: &str, change: &crate::sync_v2::Change,
) -> rusqlite::Result<()> {
    use clip_store::db::sync_v2::log::confirm_dav_family;
    if change.head.op == crate::sync_v2::Op::Del {
        confirm_dav_family(tx, root, &change.head.id, "")?;
    }
    for field in change.fields.keys() {
        let name = serde_json::to_value(field).map_err(|_| rusqlite::Error::InvalidQuery)?;
        confirm_dav_family(tx, root, &change.head.id, name.as_str().ok_or(rusqlite::Error::InvalidQuery)?)?;
    }
    Ok(())
}
