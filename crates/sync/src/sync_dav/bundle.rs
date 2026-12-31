use super::LogError;
use crate::{
    sync_batch::Batch,
    sync_crypto::{Keys, Kind, OVERHEAD},
};
use clip_store::settings::SyncChunkSize;
use serde::{Deserialize, Serialize};

pub(super) const BUNDLE_MAX_BYTES: usize = 1_048_576;
pub(super) const BUNDLE_MAX_FRAMES: usize = 1024;
const HEADER_MIN: usize = 4096;
const HEADER_LIMIT: usize = 65_536;
const PREFIX: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Range {
    pub start: i64,
    pub end: i64,
}

impl Range {
    pub(super) fn parse(name: &str) -> Option<Self> {
        let (start, end) = name
            .strip_prefix("bundle-")?
            .strip_suffix(".log.enc")?
            .split_once('-')?;
        let (start, end) = (watermark(start)?, watermark(end)?);
        (start < end).then_some(Self { start, end })
    }

    pub(super) fn name(self) -> String {
        format!("bundle-{}-{}.log.enc", self.start, self.end)
    }

    pub(super) fn covers(self, after: i64) -> bool {
        self.start <= after && after < self.end
    }

    fn context(self, device: &str) -> String {
        format!("clipline/bundle/v1/{device}/{}-{}", self.start, self.end)
    }

    fn context_for(self, device: &str, v2: bool) -> String {
        if v2 {
            format!("clipline/bundle/v2/{device}/{}-{}", self.start, self.end)
        } else {
            self.context(device)
        }
    }
}

pub(super) fn loose_after(name: &str) -> Option<i64> {
    watermark(name.strip_suffix(".log.enc")?)
}

fn watermark(value: &str) -> Option<i64> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: i64 = value.parse().ok()?;
    (number.to_string() == value).then_some(number)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Frame {
    after: i64,
    cursor: i64,
    len: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    v: u8,
    start: i64,
    end: i64,
    frames: Vec<Frame>,
}

pub(super) struct Bundle {
    pub range: Range,
    frames: Vec<Frame>,
    data: Vec<u8>,
    v2: bool,
}

impl Bundle {
    #[cfg(test)]
    pub(super) fn loose(
        keys: &Keys,
        device: &str,
        after: i64,
        data: Vec<u8>,
    ) -> Result<Self, LogError> {
        Self::loose_for(keys, device, after, data, false)
    }

    #[cfg(test)]
    pub(super) fn loose_for(
        keys: &Keys,
        device: &str,
        after: i64,
        data: Vec<u8>,
        v2: bool,
    ) -> Result<Self, LogError> {
        let end = frame_end(keys, device, after, &data, v2)?;
        Ok(Self::loose_decoded(after, end, data, v2))
    }

    pub(super) fn loose_decoded(after: i64, end: i64, data: Vec<u8>, v2: bool) -> Self {
        Self {
            range: Range { start: after, end },
            frames: vec![Frame {
                after,
                cursor: end,
                len: data.len(),
            }],
            data,
            v2,
        }
    }

    pub(super) fn open(
        keys: &Keys,
        device: &str,
        range: Range,
        wire: Vec<u8>,
    ) -> Result<Self, LogError> {
        Self::open_for(keys, device, range, wire, false)
    }

    pub(super) fn open_for(
        keys: &Keys,
        device: &str,
        range: Range,
        wire: Vec<u8>,
        v2: bool,
    ) -> Result<Self, LogError> {
        Self::open_with(keys, &range.context_for(device, v2), range, wire, v2, |after, data| {
            frame_end(keys, device, after, data, v2)
        })
    }

    pub(super) fn open_with(
        keys: &Keys, context: &str, range: Range, mut wire: Vec<u8>, v2: bool,
        frame_end: impl Fn(i64, &[u8]) -> Result<i64, LogError>,
    ) -> Result<Self, LogError> {
        if wire.len() > BUNDLE_MAX_BYTES {
            return Err(LogError::Diverged);
        }
        let prefix = wire.get(..PREFIX).ok_or(LogError::Diverged)?;
        let len = u32::from_be_bytes(prefix.try_into().map_err(|_| LogError::Diverged)?) as usize;
        if !(HEADER_MIN..=HEADER_LIMIT).contains(&len) {
            return Err(LogError::Diverged);
        }
        let sealed = wire.get(PREFIX..PREFIX + len).ok_or(LogError::Diverged)?;
        let plain = keys
            .open(
                Kind::Manifest,
                context.as_bytes(),
                sealed,
                HEADER_LIMIT,
            )
            .map_err(LogError::HeadCrypto)?;
        let header: Header = serde_json::from_slice(&plain).map_err(|_| LogError::Diverged)?;
        if header.v != 1 + u8::from(v2)
            || header.start != range.start
            || header.end != range.end
            || header.frames.is_empty()
            || header.frames.len() > BUNDLE_MAX_FRAMES
        {
            return Err(LogError::Diverged);
        }
        let mut after = range.start;
        let data = wire.split_off(PREFIX + len);
        let mut rest = data.as_slice();
        for frame in &header.frames {
            if frame.after != after || frame.cursor <= after {
                return Err(LogError::Diverged);
            }
            let (bytes, tail) = rest.split_at_checked(frame.len).ok_or(LogError::Diverged)?;
            if frame_end(after, bytes)? != frame.cursor {
                return Err(LogError::Diverged);
            }
            rest = tail;
            after = frame.cursor;
        }
        if after != range.end || !rest.is_empty() {
            return Err(LogError::Diverged);
        }
        Ok(Self {
            range,
            frames: header.frames,
            data,
            v2,
        })
    }

    fn header(&self, next: Option<&Self>) -> Option<Vec<u8>> {
        let (end, added_frames, added_bytes) = next.map_or((self.range.end, 0, 0), |next| {
            (next.range.end, next.frames.len(), next.data.len())
        });
        if self.frames.len() + added_frames > BUNDLE_MAX_FRAMES {
            return None;
        }
        let frames = self
            .frames
            .iter()
            .chain(next.into_iter().flat_map(|part| &part.frames))
            .copied()
            .collect();
        let mut plain = serde_json::to_vec(&Header {
            v: 1 + u8::from(self.v2),
            start: self.range.start,
            end,
            frames,
        })
        .ok()?;
        // 填充合法 JSON 尾部空白，使小包的密封头也满足格式下限。
        plain.resize(plain.len().max(HEADER_MIN - OVERHEAD), b' ');
        let sealed_len = plain.len() + OVERHEAD;
        (sealed_len <= HEADER_LIMIT
            && PREFIX + sealed_len + self.data.len() + added_bytes <= BUNDLE_MAX_BYTES)
            .then_some(plain)
    }

    pub(super) fn fits(&self) -> bool {
        self.header(None).is_some()
    }

    pub(super) fn append(&mut self, next: &Self) -> bool {
        if self.v2 != next.v2
            || self.range.end != next.range.start
            || self.header(Some(next)).is_none()
        {
            return false;
        }
        self.frames.extend_from_slice(&next.frames);
        self.data.extend_from_slice(&next.data);
        self.range.end = next.range.end;
        true
    }

    #[cfg(test)]
    pub(super) fn seal(&self, keys: &Keys, device: &str) -> Result<Vec<u8>, LogError> {
        self.seal_with(keys, &self.range.context_for(device, self.v2))
    }

    pub(super) fn seal_with(&self, keys: &Keys, context: &str) -> Result<Vec<u8>, LogError> {
        let plain = self.header(None).ok_or(LogError::Diverged)?;
        let head = keys
            .seal(
                Kind::Manifest,
                context.as_bytes(),
                &plain,
                HEADER_LIMIT,
            )
            .map_err(LogError::HeadCrypto)?;
        let mut wire = Vec::with_capacity(PREFIX + head.len() + self.data.len());
        wire.extend_from_slice(&(head.len() as u32).to_be_bytes());
        wire.extend_from_slice(&head);
        wire.extend_from_slice(&self.data);
        Ok(wire)
    }

    fn offset(&self, index: usize) -> usize {
        self.frames[..index].iter().map(|frame| frame.len).sum()
    }

    fn index(&self, after: i64) -> Result<usize, LogError> {
        self.frames
            .binary_search_by_key(&after, |frame| frame.after)
            .map_err(|_| LogError::Diverged)
    }

    pub(super) fn check_head(&self, head: i64) -> Result<(), LogError> {
        if head < self.range.end {
            self.index(head)?;
        }
        Ok(())
    }

    pub(super) fn batch(&self, keys: &Keys, device: &str, after: i64) -> Result<Batch, LogError> {
        if self.v2 {
            return Err(LogError::Diverged);
        }
        open_batch(keys, device, after, self.frame(after)?)
    }

    pub(super) fn frame(&self, after: i64) -> Result<&[u8], LogError> {
        let index = self.index(after)?;
        let offset = self.offset(index);
        Ok(&self.data[offset..offset + self.frames[index].len])
    }

    #[cfg(test)]
    pub(super) fn contains(&self, other: &Self) -> bool {
        let Ok(index) = self.index(other.range.start) else {
            return false;
        };
        self.v2 == other.v2
            && self.frames[index..].starts_with(&other.frames)
            && self.data[self.offset(index)..].starts_with(&other.data)
    }
}

fn frame_end(
    keys: &Keys,
    device: &str,
    after: i64,
    bytes: &[u8],
    v2: bool,
) -> Result<i64, LogError> {
    if v2 {
        return crate::sync_v2::ChangeBatchV2::open(
            keys,
            device,
            after,
            SyncChunkSize::Mb20,
            bytes,
        )
        .map(|batch| batch.end())
        .map_err(|_| LogError::Diverged);
    }
    open_batch(keys, device, after, bytes).map(|batch| batch.cursor())
}

fn open_batch(keys: &Keys, device: &str, after: i64, bytes: &[u8]) -> Result<Batch, LogError> {
    Batch::open(keys, device, after, SyncChunkSize::Mb20, bytes).map_err(LogError::Batch)
}

#[cfg(test)]
pub(super) fn test_blocks(keys: &Keys, count: i64) -> Vec<Bundle> {
    use crate::db::sync::SyncDbExt as _;
    use clip_core::model::{ClipItem, Kind};
    let mut db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
    db.start_sync_journal().unwrap();
    let mut after = 0;
    (1..=count)
        .map(|id| {
            for id in [id * 2 - 1, id * 2] {
                let mut item = ClipItem::fresh(
                    u64::try_from(id).unwrap(),
                    Kind::Text,
                    id.to_string(),
                    None,
                    vec![],
                    id,
                    None,
                    None,
                );
                db.insert_item(&mut item, &id.to_string()).unwrap();
            }
            let batch = Batch::read(&db, after, SyncChunkSize::Mb20)
                .unwrap()
                .unwrap();
            let wire = batch.seal(keys, "sender", SyncChunkSize::Mb20).unwrap();
            let block = Bundle::loose(keys, "sender", after, wire).unwrap();
            after = batch.cursor();
            block
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_bundles_keep_every_frame_and_authenticate_header_and_body() {
        let keys = Keys::expand(&[44; 32]).unwrap();
        let mut blocks = test_blocks(&keys, 4).into_iter();
        let mut first = blocks.next().unwrap();
        let second = blocks.next().unwrap();
        assert!(first.append(&second));
        let mut third = blocks.next().unwrap();
        assert!(!first.append(blocks.as_slice().first().unwrap()));
        assert!(third.append(&blocks.next().unwrap()));
        assert!(first.append(&third));
        let bytes = first.seal(&keys, "sender").unwrap();
        let open = |bytes| Bundle::open(&keys, "sender", first.range, bytes);
        let decoded = open(bytes.clone()).unwrap();
        assert!(decoded.contains(&first));
        assert!(decoded.contains(&second));
        assert!(decoded.contains(&third));
        assert_eq!(decoded.data, first.data);
        let frame = first.frames[0];
        let mut different = Bundle {
            range: Range {
                start: frame.after,
                end: frame.cursor,
            },
            frames: vec![frame],
            data: first.data[..frame.len].to_vec(),
            v2: false,
        };
        different.data[0] ^= 1;
        assert!(!decoded.contains(&different));
        different.data[0] ^= 1;
        assert!(decoded.contains(&different));

        for index in [0, PREFIX + 24, bytes.len() - 1] {
            let mut tampered = bytes.clone();
            tampered[index] ^= 1;
            assert!(open(tampered).is_err());
        }
        assert!(open(bytes[..bytes.len() - 1].to_vec()).is_err());
        assert!(
            Bundle::open(
                &keys,
                "sender",
                Range {
                    start: 0,
                    end: first.range.end + 1
                },
                bytes
            )
            .is_err()
        );
    }

    #[test]
    fn format_rejects_invalid_names_payload_lengths_and_frame_counts() {
        for name in [
            "bundle-0-0.log.enc",
            "bundle--1-2.log.enc",
            "bundle-00-2.log.enc",
            "bundle-0-9223372036854775808.log.enc",
            "nested/bundle-0-2.log.enc",
        ] {
            assert!(Range::parse(name).is_none(), "{name}");
        }
        assert_eq!(
            Range::parse("bundle-0-2.log.enc"),
            Some(Range { start: 0, end: 2 })
        );
        assert_eq!(loose_after("0.log.enc"), Some(0));
        assert_eq!(loose_after("00.log.enc"), None);
        let keys = Keys::expand(&[44; 32]).unwrap();
        let range = Range { start: 0, end: 1 };
        for frames in [
            Vec::new(),
            vec![Frame {
                after: 0,
                cursor: 1,
                len: 1,
            }],
            vec![Frame {
                after: 1,
                cursor: 2,
                len: 1,
            }],
            vec![
                Frame {
                    after: 0,
                    cursor: 1,
                    len: 1
                };
                BUNDLE_MAX_FRAMES + 1
            ],
        ] {
            let mut plain = serde_json::to_vec(&Header {
                v: 1,
                start: 0,
                end: 1,
                frames,
            })
            .unwrap();
            plain.resize(plain.len().max(HEADER_MIN - OVERHEAD), b' ');
            let sealed = keys
                .seal(
                    Kind::Manifest,
                    range.context("sender").as_bytes(),
                    &plain,
                    HEADER_LIMIT,
                )
                .unwrap();
            let mut wire = (sealed.len() as u32).to_be_bytes().to_vec();
            wire.extend(sealed);
            assert!(Bundle::open(&keys, "sender", range, wire).is_err());
        }
        assert!(Bundle::open(&keys, "sender", range, vec![0; BUNDLE_MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn append_stops_at_byte_and_frame_limits_without_changing_the_prefix() {
        let make = |start, count, size| Bundle {
            v2: false,
            range: Range {
                start,
                end: start + count as i64,
            },
            frames: (start..start + count as i64)
                .map(|after| Frame {
                    after,
                    cursor: after + 1,
                    len: size,
                })
                .collect(),
            data: vec![0; count * size],
        };
        let mut bytes = make(0, 1, BUNDLE_MAX_BYTES - HEADER_MIN - PREFIX);
        assert!(bytes.fits());
        assert!(!bytes.append(&make(1, 1, 1)));
        assert_eq!(bytes.range.end, 1);
        assert!(!make(0, 1, BUNDLE_MAX_BYTES).fits());
        let mut frames = make(0, BUNDLE_MAX_FRAMES - 1, 1);
        assert!(frames.append(&make(1023, 1, 1)));
        assert!(!frames.append(&make(1024, 1, 1)));
        assert_eq!(frames.frames.len(), BUNDLE_MAX_FRAMES);
    }
}
