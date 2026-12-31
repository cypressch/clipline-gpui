//! 代码标记日志包的认证域和头格式独立于正文日志包。
use super::{LogError, bundle::Range, code_marks::open_code_record};
use crate::sync_crypto::{Keys, Kind};
#[cfg(test)]
use crate::sync_crypto::OVERHEAD;
use serde::{Deserialize, Serialize};

pub(super) const CODE_BUNDLE_MAX_BYTES: usize = 1_048_576;
pub(super) const CODE_BUNDLE_MAX_FRAMES: usize = 1024;
const HEADER_MIN: usize = 4096;
const HEADER_MAX: usize = 65_536;
const PREFIX: usize = 4;

// 整理规划使用 (start, end]，即 [first - 1, last] 的边界坐标。
pub(super) fn record_seq(name: &str) -> Option<i64> {
    let seq = name.parse::<i64>().ok()?;
    (seq > 0 && seq.to_string() == name).then_some(seq)
}

pub(super) fn parse_name(name: &str) -> Option<Range> {
    let (first, last) = name
        .strip_prefix("bundle-")?
        .strip_suffix(".meta.enc")?
        .split_once('-')?;
    let (first, last) = (record_seq(first)?, record_seq(last)?);
    (first < last).then_some(Range {
        start: first - 1,
        end: last,
    })
}

#[cfg(test)]
pub(super) fn name(range: Range) -> String {
    format!("bundle-{}-{}.meta.enc", range.start + 1, range.end)
}

fn context(device: &str, range: Range) -> String {
    format!(
        "code-meta/bundle/v1/{device}/{}-{}",
        range.start + 1,
        range.end
    )
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Frame {
    seq: i64,
    len: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    v: u8,
    first: i64,
    last: i64,
    frames: Vec<Frame>,
}

pub(super) struct CodeBundle {
    pub range: Range,
    frames: Vec<Frame>,
    data: Vec<u8>,
}

impl CodeBundle {
    #[cfg(test)]
    pub(super) fn loose(
        keys: &Keys,
        device: &str,
        seq: i64,
        data: Vec<u8>,
    ) -> Result<Self, LogError> {
        open_code_record(keys, device, seq, &data)?;
        Ok(Self {
            range: Range {
                start: seq - 1,
                end: seq,
            },
            frames: vec![Frame {
                seq,
                len: data.len(),
            }],
            data,
        })
    }

    pub(super) fn open(
        keys: &Keys,
        device: &str,
        range: Range,
        mut wire: Vec<u8>,
    ) -> Result<Self, LogError> {
        if wire.len() > CODE_BUNDLE_MAX_BYTES {
            return Err(LogError::Diverged);
        }
        let prefix = wire.get(..PREFIX).ok_or(LogError::Diverged)?;
        let len = u32::from_be_bytes(prefix.try_into().map_err(|_| LogError::Diverged)?) as usize;
        if !(HEADER_MIN..=HEADER_MAX).contains(&len) {
            return Err(LogError::Diverged);
        }
        let sealed = wire.get(PREFIX..PREFIX + len).ok_or(LogError::Diverged)?;
        let plain = keys
            .open(
                Kind::Manifest,
                context(device, range).as_bytes(),
                sealed,
                HEADER_MAX,
            )
            .map_err(LogError::HeadCrypto)?;
        let header: Header = serde_json::from_slice(&plain).map_err(|_| LogError::Diverged)?;
        if header.v != 1
            || header.first != range.start + 1
            || header.last != range.end
            || !(2..=CODE_BUNDLE_MAX_FRAMES).contains(&header.frames.len())
        {
            return Err(LogError::Diverged);
        }
        let data = wire.split_off(PREFIX + len);
        let mut rest = data.as_slice();
        let mut after = range.start;
        for frame in &header.frames {
            if after.checked_add(1) != Some(frame.seq) {
                return Err(LogError::Diverged);
            }
            let (bytes, tail) = rest.split_at_checked(frame.len).ok_or(LogError::Diverged)?;
            open_code_record(keys, device, frame.seq, bytes)?;
            after = frame.seq;
            rest = tail;
        }
        if after != range.end || !rest.is_empty() {
            return Err(LogError::Diverged);
        }
        Ok(Self {
            range,
            frames: header.frames,
            data,
        })
    }

    #[cfg(test)]
    fn header(&self, next: Option<&Self>) -> Option<Vec<u8>> {
        let (last, extra_frames, extra_bytes) = next.map_or((self.range.end, 0, 0), |part| {
            (part.range.end, part.frames.len(), part.data.len())
        });
        if self.frames.len() + extra_frames > CODE_BUNDLE_MAX_FRAMES {
            return None;
        }
        let frames = self
            .frames
            .iter()
            .chain(next.into_iter().flat_map(|part| &part.frames))
            .copied()
            .collect();
        let mut plain = serde_json::to_vec(&Header {
            v: 1,
            first: self.range.start + 1,
            last,
            frames,
        })
        .ok()?;
        plain.resize(plain.len().max(HEADER_MIN - OVERHEAD), b' ');
        let length = plain.len() + OVERHEAD;
        (length <= HEADER_MAX
            && PREFIX + length + self.data.len() + extra_bytes <= CODE_BUNDLE_MAX_BYTES)
            .then_some(plain)
    }

    #[cfg(test)]
    pub(super) fn fits(&self) -> bool {
        self.header(None).is_some()
    }

    #[cfg(test)]
    pub(super) fn append(&mut self, next: &Self) -> bool {
        if self.range.end != next.range.start || self.header(Some(next)).is_none() {
            return false;
        }
        self.frames.extend_from_slice(&next.frames);
        self.data.extend_from_slice(&next.data);
        self.range.end = next.range.end;
        true
    }

    #[cfg(test)]
    pub(super) fn seal(&self, keys: &Keys, device: &str) -> Result<Vec<u8>, LogError> {
        if self.frames.len() < 2 {
            return Err(LogError::Diverged);
        }
        let plain = self.header(None).ok_or(LogError::Diverged)?;
        let sealed = keys
            .seal(
                Kind::Manifest,
                context(device, self.range).as_bytes(),
                &plain,
                HEADER_MAX,
            )
            .map_err(LogError::HeadCrypto)?;
        let mut wire = Vec::with_capacity(PREFIX + sealed.len() + self.data.len());
        wire.extend_from_slice(&(sealed.len() as u32).to_be_bytes());
        wire.extend_from_slice(&sealed);
        wire.extend_from_slice(&self.data);
        Ok(wire)
    }

    fn index(&self, seq: i64) -> Result<usize, LogError> {
        let index = seq
            .checked_sub(self.range.start + 1)
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&index| index < self.frames.len())
            .ok_or(LogError::Diverged)?;
        Ok(index)
    }

    fn offset(&self, index: usize) -> usize {
        self.frames[..index].iter().map(|frame| frame.len).sum()
    }

    pub(super) fn records_from(
        &self,
        seq: i64,
    ) -> Result<impl Iterator<Item = (i64, &[u8])>, LogError> {
        let index = self.index(seq)?;
        let mut rest = &self.data[self.offset(index)..];
        Ok(self.frames[index..].iter().map(move |frame| {
            let (record, tail) = rest.split_at(frame.len);
            rest = tail;
            (frame.seq, record)
        }))
    }

    #[cfg(test)]
    pub(super) fn contains(&self, other: &Self) -> bool {
        let Ok(index) = self.index(other.range.start + 1) else {
            return false;
        };
        self.frames[index..].starts_with(&other.frames)
            && self.data[self.offset(index)..].starts_with(&other.data)
    }
}

#[cfg(test)]
pub(super) fn test_mark(seq: i64) -> clip_store::db::code_marks::CodeMark {
    use clip_store::db::code_marks::{CodeChoice, CodeMark};
    CodeMark {
        uid: format!("card-{seq}"),
        digest: "a".repeat(64),
        clock: seq,
        author: "sender".into(),
        choice: CodeChoice::Code(Some("rust".into())),
    }
}

#[cfg(test)]
pub(super) fn test_record(keys: &Keys, seq: i64) -> CodeBundle {
    let wire = keys
        .seal(
            Kind::Manifest,
            format!("code-meta/v1/log/sender/{seq}").as_bytes(),
            &serde_json::to_vec(&test_mark(seq)).unwrap(),
            super::code_marks::LIMIT,
        )
        .unwrap();
    CodeBundle::loose(keys, "sender", seq, wire).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_bundle_roundtrip_authenticates_all_frames_and_preserves_nested_ciphertext() {
        let keys = Keys::expand(&[33; 32]).unwrap();
        let mut prefix = test_record(&keys, 1);
        let second = test_record(&keys, 2);
        assert!(prefix.append(&second));
        let mut suffix = test_record(&keys, 3);
        assert!(suffix.append(&test_record(&keys, 4)));
        let suffix = CodeBundle::open(
            &keys,
            "sender",
            suffix.range,
            suffix.seal(&keys, "sender").unwrap(),
        )
        .unwrap();
        assert!(prefix.append(&suffix));
        let range = prefix.range;
        let wire = prefix.seal(&keys, "sender").unwrap();
        let opened = CodeBundle::open(&keys, "sender", range, wire.clone()).unwrap();
        assert!(opened.contains(&prefix));
        assert!(opened.contains(&second));
        assert!(opened.contains(&suffix));
        assert!(!opened.contains(&test_record(&keys, 2)));
        assert_eq!(
            opened
                .records_from(2)
                .unwrap()
                .map(|(seq, _)| seq)
                .collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert!(opened.records_from(5).is_err());

        for index in [0, PREFIX + 24, wire.len() - 1] {
            let mut changed = wire.clone();
            changed[index] ^= 1;
            assert!(CodeBundle::open(&keys, "sender", range, changed).is_err());
        }
        assert!(CodeBundle::open(&keys, "other", range, wire.clone()).is_err());
        assert!(
            CodeBundle::open(&keys, "sender", Range { start: 0, end: 5 }, wire.clone()).is_err()
        );
        assert!(super::super::bundle::Bundle::open(&keys, "sender", range, wire).is_err());
        let mut body = super::super::bundle::test_blocks(&keys, 2).into_iter();
        let mut body_pack = body.next().unwrap();
        assert!(body_pack.append(&body.next().unwrap()));
        let body_wire = body_pack.seal(&keys, "sender").unwrap();
        assert!(CodeBundle::open(&keys, "sender", body_pack.range, body_wire).is_err());
        let body_record = super::super::bundle::test_blocks(&keys, 1).pop().unwrap();
        let body_wire = body_record.seal(&keys, "sender").unwrap();
        let header_len = u32::from_be_bytes(body_wire[..PREFIX].try_into().unwrap()) as usize;
        let body_frame = &body_wire[PREFIX + header_len..];
        assert!(open_code_record(&keys, "sender", 1, body_frame).is_err());
        let (_, code_frame) = opened.records_from(1).unwrap().next().unwrap();
        assert!(
            crate::sync_batch::Batch::open(
                &keys,
                "sender",
                0,
                clip_store::settings::SyncChunkSize::Mb20,
                code_frame,
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_noncanonical_paths_bad_records_and_invalid_frame_chain() {
        for name in ["0", "-1", "01", "+1", "1.log.enc"] {
            assert!(record_seq(name).is_none());
        }
        for name in [
            "bundle-1-1.meta.enc",
            "bundle-01-2.meta.enc",
            "bundle-1-2.log.enc",
            "bundle-0-2.meta.enc",
        ] {
            assert!(parse_name(name).is_none());
        }
        let range = parse_name("bundle-1-2.meta.enc").unwrap();
        assert_eq!(name(range), "bundle-1-2.meta.enc");
        let keys = Keys::expand(&[33; 32]).unwrap();
        let mut mark = test_mark(1);
        mark.clock = 0;
        let invalid = keys
            .seal(
                Kind::Manifest,
                b"code-meta/v1/log/sender/1",
                &serde_json::to_vec(&mark).unwrap(),
                4096,
            )
            .unwrap();
        assert!(CodeBundle::loose(&keys, "sender", 1, invalid).is_err());
        for frames in [
            Vec::new(),
            vec![Frame { seq: 1, len: 0 }, Frame { seq: 3, len: 0 }],
            vec![Frame { seq: 1, len: 0 }; CODE_BUNDLE_MAX_FRAMES + 1],
        ] {
            let mut plain = serde_json::to_vec(&Header {
                v: 1,
                first: 1,
                last: 2,
                frames,
            })
            .unwrap();
            plain.resize(plain.len().max(HEADER_MIN - OVERHEAD), b' ');
            let sealed = keys
                .seal(
                    Kind::Manifest,
                    context("sender", range).as_bytes(),
                    &plain,
                    HEADER_MAX,
                )
                .unwrap();
            let mut wire = (sealed.len() as u32).to_be_bytes().to_vec();
            wire.extend(sealed);
            assert!(CodeBundle::open(&keys, "sender", range, wire).is_err());
        }
        assert!(
            CodeBundle::open(&keys, "sender", range, vec![0; CODE_BUNDLE_MAX_BYTES + 1]).is_err()
        );
    }

    #[test]
    fn append_obeys_frame_and_byte_caps_and_never_crosses_a_gap() {
        let make = |first: i64, count: usize, len: usize| CodeBundle {
            range: Range {
                start: first - 1,
                end: first + count as i64 - 1,
            },
            frames: (first..first + count as i64)
                .map(|seq| Frame { seq, len })
                .collect(),
            data: vec![0; count * len],
        };
        let mut bytes = make(1, 1, CODE_BUNDLE_MAX_BYTES - HEADER_MIN - PREFIX - 1);
        assert!(bytes.append(&make(2, 1, 1)));
        assert!(!bytes.append(&make(3, 1, 1)));
        let mut frames = make(1, CODE_BUNDLE_MAX_FRAMES - 1, 1);
        assert!(frames.append(&make(1024, 1, 1)));
        assert!(!frames.append(&make(1025, 1, 1)));
        assert!(!make(1, 1, 1).append(&make(3, 1, 1)));
    }
}
