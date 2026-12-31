//! WebDAV 请求边界：仅 HTTPS、固定目录、有界响应和限流冷却。

mod bundle;
mod client;
pub(crate) use client::{CLEANUP_ROOTS, CloudCleanup};
mod code_bundle;
mod code_marks;
mod code_pull;
pub(crate) mod field;
mod merge;
mod objects;
mod pull;
mod push;
mod round;

use crate::{sync_batch, sync_crypto};
use url::Url;

pub use client::Method;
pub use field::{FieldFault, FieldOutcome};
#[cfg(test)]
pub(super) use pull::walk_logs;
#[cfg(test)]
pub(super) use push::{publish_log_checked, publish_log_with};

const HEAD_LIMIT: usize = 4096;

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

#[derive(Clone)]
pub struct Endpoint(Url);

#[derive(Debug, PartialEq, Eq)]
pub enum ProbeResult {
    FolderReachable,
    NoKeyFile,
    KeyVerified,
}

pub static RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug)]
pub(super) enum LogError {
    Paused,
    Dav(Error),
    Batch(sync_batch::Error),
    Head,
    HeadCrypto(sync_crypto::Error),
    Object(sync_crypto::Error),
    Attachment(Box<LogError>),
    CodeMarksWaiting,
    CodeMarksCheckFailed,
    Stage(&'static str, &'static str, Box<LogError>),
    DbUnavailable,
    Database(rusqlite::Error),
    Apply(crate::db::sync::incoming::Error),
    Diverged,
}

impl LogError {
    fn at(self, zh: &'static str, en: &'static str) -> Self {
        Self::Stage(zh, en, Box::new(self))
    }
}
