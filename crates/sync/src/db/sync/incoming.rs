//! 入站日志：业务写入、冲突留档与接收进度共用一个事务。
#![allow(dead_code)]

use super::SyncDbExt as _;
use super::{Change, MAX_ICON_BYTES};
use crate::sync_batch::Batch;
use crate::sync_batch::valid_device;
use crate::sync_files::FileObject;
use crate::sync_object::ImageObject;
use base64::Engine as _;
use clip_store::db::journal::card_streams;
use clip_store::db::journal::head_filter;
use clip_store::db::new_uid;
use clip_store::db::now_ms;
use clip_store::db::{Db, sync_records as records};
use image::ImageDecoder as _;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Deserialize;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Payload(serde_json::Error),
    Invalid,
    Unsupported,
    MissingDependency,
    Stale,
    Diverged,
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Payload(error)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Applied {
    pub changed: usize,
    pub conflicts: usize,
}

/// 手动收卡事务的结果。冲突留档需要刷新列表，但没有可出票的卡片。
#[derive(Default)]
pub(crate) struct ReceivedCards {
    pub uids: Vec<String>,
    pub refresh: bool,
}

/// 应用端同步操作，复用存储库的写连接。
pub(crate) trait IncomingDbExt {
    #[cfg(test)]
    fn sync_pull_cursor(&self, target: i64, sender: &str) -> Result<i64, Error>;
    #[cfg(test)]
    fn apply_sync_batch(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
    ) -> Result<Applied, Error>;
    #[cfg(test)]
    fn apply_sync_batch_with_images(
        &mut self,
        target: i64,
        sender: &str,
        batch: &Batch,
        images: &BTreeSet<ImageObject>,
    ) -> Result<Applied, Error>;
    fn cards_to_send(&self, ids: &[u64]) -> Result<Vec<SentCard>, Error>;
    fn receive_sent_cards(&mut self, peer: &str, cards: Vec<SentCard>) -> Result<ReceivedCards, Error>;
}

pub(crate) const CARD_SEND_LIMIT: usize = 100;
pub(crate) const CARD_SEND_BYTES: usize = 1_000_000;

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SentCard {
    uid: String,
    kind: i64,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_hash: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rev: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paste_count: Option<i64>,
}

impl SentCard {
    pub(crate) fn into_legacy(mut self) -> Self {
        self.content_hash = None;
        self.rev = None;
        self.source = None;
        self.paste_count = None;
        self
    }
}

mod conflict;
mod dedup;
mod legacy;
mod pictures;
mod receive;
pub(crate) mod upgrade;
pub use upgrade::adopt_archive;
pub(crate) mod v2;
#[cfg(test)]
mod tests;

pub(super) use conflict::recover_card_resolutions;
pub use conflict::{ConflictChoice, ConflictDbExt};
#[cfg(test)]
pub(crate) use pictures::image_object;
pub(super) use pictures::recover_imported_pictures;
#[cfg(test)]
pub(crate) use receive::{apply_lan_batch, existing_change, file_objects};
pub(crate) use receive::validate_payload;

use conflict::{
    Resolution, close_pair, decode, direct_conflict, has_child_conflict, matching_card_resolution,
    reconcile_card_resolution, write_resolved_payload,
};
use dedup::{card_uid, equivalent_change, matching_seed};
use legacy::{accept_new_card, skip_file_change};
use pictures::{
    Asset, Image, has_image_conflict, image_head, merge_imported_picture, resolution_image,
    update_image_refs, verify_image_file,
};
use receive::{Item, Payload, Source, insert_change, valid_change_id};
