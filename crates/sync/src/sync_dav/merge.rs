use super::{Error, LogError};
#[cfg(test)]
use super::{
    Method,
    bundle::{Bundle, Range, loose_after},
    code_bundle::{self, CodeBundle},
    code_marks,
};
#[cfg(test)]
use crate::sync_crypto::Keys;
#[cfg(test)]
use serde::{Deserialize, Serialize};

#[cfg(test)]
const MERGE_FANOUT: usize = 8;
#[cfg(test)]
const MERGE_MAX_INPUTS: usize = 16;
const MERGE_MAX_REQUESTS_PER_ROUND: usize = 24;
#[cfg(test)]
const CHECK_INTERVAL: i64 = 6 * 60 * 60;

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    Body,
    Code,
}

#[cfg(test)]
impl Stream {
    fn path<'a>(self, tail: &[&'a str]) -> Vec<&'a str> {
        match self {
            Self::Body => tail.to_vec(),
            Self::Code => std::iter::once(code_marks::ROOT)
                .chain(tail.iter().copied())
                .collect(),
        }
    }

    fn range(self, name: &str) -> Option<Range> {
        match self {
            Self::Body => Range::parse(name),
            Self::Code => code_bundle::parse_name(name),
        }
    }

    fn loose_start(self, name: &str) -> Option<i64> {
        match self {
            Self::Body => loose_after(name),
            Self::Code => code_bundle::record_seq(name).map(|seq| seq - 1),
        }
    }


}

#[derive(Default)]
pub(super) struct Budget {
    used: usize,
}

impl Budget {
    pub(super) fn remaining(&self) -> usize {
        MERGE_MAX_REQUESTS_PER_ROUND - self.used
    }

    pub(super) fn charge(&mut self) -> Result<(), LogError> {
        if self.remaining() == 0 {
            return Err(LogError::Dav(Error::Limit));
        }
        self.used += 1;
        Ok(())
    }
}

#[cfg(test)]
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct State {
    marked: bool,
    disabled: bool,
    delete_failures: u8,
    blocks: usize,
    checked_at: i64,
    backlog: bool,
    scan_from: i64,
}

#[cfg(test)]
impl State {
    fn record_delete_failure(&mut self, error: &LogError) {
        match error {
            LogError::Dav(Error::Http(403 | 405 | 501)) => self.disabled = true,
            LogError::Dav(Error::Cooldown(_)) | LogError::Paused => {}
            _ => {
                self.delete_failures = self.delete_failures.saturating_add(1);
                self.disabled = self.delete_failures >= 3;
            }
        }
    }

    fn due(&self, now: i64) -> bool {
        self.backlog
            || self.blocks >= MERGE_FANOUT
            || now.saturating_sub(self.checked_at) >= CHECK_INTERVAL
    }
}

#[cfg(test)]
enum Input {
    Body(Bundle),
    Code(CodeBundle),
}

#[cfg(test)]
impl Input {
    fn range(&self) -> Range {
        match self {
            Self::Body(bundle) => bundle.range,
            Self::Code(bundle) => bundle.range,
        }
    }

    fn open(
        stream: Stream,
        keys: &Keys,
        device: &str,
        range: Range,
        wire: Vec<u8>,
    ) -> Result<Self, LogError> {
        match stream {
            Stream::Body => {
                Bundle::open_for(keys, device, range, wire, false)
                    .map(Self::Body)
            }
            Stream::Code => CodeBundle::open(keys, device, range, wire).map(Self::Code),
        }
    }

    fn fits(&self) -> bool {
        match self {
            Self::Body(bundle) => bundle.fits(),
            Self::Code(bundle) => bundle.fits(),
        }
    }

    fn append(&mut self, other: &Self) -> bool {
        match (self, other) {
            (Self::Body(left), Self::Body(right)) => left.append(right),
            (Self::Code(left), Self::Code(right)) => left.append(right),
            _ => false,
        }
    }

    fn contains(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Body(left), Self::Body(right)) => left.contains(right),
            (Self::Code(left), Self::Code(right)) => left.contains(right),
            _ => false,
        }
    }

    fn seal(&self, keys: &Keys, device: &str) -> Result<Vec<u8>, LogError> {
        match self {
            Self::Body(bundle) => bundle.seal(keys, device),
            Self::Code(bundle) => bundle.seal(keys, device),
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct Plan<'a> {
    bundle: Option<Input>,
    inputs: Vec<&'a str>,
}

#[cfg(test)]
impl<'a> Plan<'a> {
    fn ready(&self) -> bool {
        self.inputs.len() >= MERGE_FANOUT
    }

    fn add(&mut self, name: &'a str, next: Option<Input>, head: i64) -> bool {
        let next = next.filter(|bundle| bundle.range().end < head && bundle.fits());
        if let Some(current) = &mut self.bundle
            && let Some(next) = &next
            && current.append(next)
        {
            self.inputs.push(name);
            return true;
        }
        if self.ready() {
            return false;
        }
        self.inputs.clear();
        if next.is_some() {
            self.inputs.push(name);
        }
        self.bundle = next;
        true
    }
}

#[cfg(test)]
fn verify_covered(
    published: &Input,
    inputs: &[&Entry],
    head: i64,
    mut read: impl FnMut(&Entry) -> Result<Input, LogError>,
) -> Result<(), LogError> {
    for entry in inputs {
        let input = read(entry)?;
        if !published.contains(&input) || input.range().end >= head {
            return Err(LogError::Diverged);
        }
    }
    Ok(())
}

#[cfg(test)]
fn verify_publication(
    keys: &Keys,
    device: &str,
    bundle: &Input,
    mut request: impl FnMut(Method<'_>, &str, &[u8]) -> Result<Vec<u8>, LogError>,
) -> Result<(), LogError> {
    let range = bundle.range();
    let (stream, name) = match bundle {
        Input::Body(_) => (Stream::Body, range.name()),
        Input::Code(_) => (Stream::Code, code_bundle::name(range)),
    };
    let sealed = bundle.seal(keys, device)?;
    created(request(Method::CreateFile, &name, &sealed))?;
    let bytes = request(Method::Get, &name, &[])?;
    let published = Input::open(stream, keys, device, range, bytes)?;
    if !published.contains(bundle) {
        return Err(LogError::Diverged);
    }
    Ok(())
}

#[cfg(test)]
fn all_capable(names: &[String], own: &str) -> bool {
    use std::collections::BTreeSet;
    let markers: BTreeSet<_> = names
        .iter()
        .filter_map(|name| name.strip_suffix(".bundle"))
        .collect();
    markers.contains(own)
        && names
            .iter()
            .filter_map(|name| name.strip_suffix(".head.enc"))
            .all(|device| markers.contains(device))
}

#[cfg(test)]
fn created(result: Result<Vec<u8>, LogError>) -> Result<(), LogError> {
    match result {
        Ok(_) | Err(LogError::Dav(Error::Http(412))) => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
struct Entry {
    start: i64,
    range: Option<Range>,
}

#[cfg(test)]
fn ordered_entries(stream: Stream, names: Vec<String>) -> Vec<Entry> {
    let mut entries: Vec<_> = names
        .into_iter()
        .filter_map(|name| {
            let range = stream.range(&name);
            let start = range
                .map(|r| r.start)
                .or_else(|| stream.loose_start(&name))?;
            Some(Entry { start, range })
        })
        .collect();
    entries.sort_unstable_by_key(|entry| {
        (
            entry.start,
            std::cmp::Reverse(entry.range.map(|range| range.end)),
        )
    });
    entries
}

#[cfg(test)]
fn pending_cleanup(
    entries: &[Entry],
    head: i64,
) -> Result<Option<(&Entry, Vec<&Entry>)>, LogError> {
    // 同起点先看最外层包。只清理经过认证且能逐帧证明被覆盖的输入。
    for (index, owner) in entries.iter().enumerate() {
        let Some(range) = owner.range else { continue };
        let mut covered = Vec::new();
        for input in entries[index + 1..]
            .iter()
            .take_while(|entry| range.covers(entry.start))
        {
            if range.end >= head || input.range.is_some_and(|inner| inner.end > range.end) {
                return Err(LogError::Diverged);
            }
            covered.push(input);
            if covered.len() > MERGE_MAX_INPUTS {
                return Err(LogError::Diverged);
            }
        }
        if !covered.is_empty() {
            return Ok(Some((owner, covered)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::bundle::test_blocks;
    use super::*;

    #[test]
    fn plans_only_contiguous_old_files_and_stops_after_a_ready_prefix() {
        let keys = Keys::expand(&[44; 32]).unwrap();
        let mut blocks = test_blocks(&keys, 9);
        let latest = blocks.pop().unwrap();
        let mut plan = Plan::default();
        let head = latest.range.end;
        for block in blocks {
            assert!(plan.add("old", Some(Input::Body(block)), head));
        }
        assert!(plan.ready());
        assert!(!plan.add("latest", Some(Input::Body(latest)), head));
        assert_eq!(plan.inputs.len(), MERGE_FANOUT);

        let mut plan = Plan::default();
        for (index, block) in test_blocks(&keys, 9).into_iter().enumerate() {
            assert!(plan.add("old", (index != 4).then_some(Input::Body(block)), i64::MAX));
        }
        assert!(!plan.ready());
        assert_eq!(plan.inputs.len(), 4);
    }

    #[test]
    fn existing_container_cleans_up_remaining_inputs_after_a_partial_delete() {
        let keys = Keys::expand(&[44; 32]).unwrap();
        let mut blocks = test_blocks(&keys, 9).into_iter();
        let mut published = blocks.next().unwrap();
        let mut names = vec![format!("{}.log.enc", published.range.start)];
        let mut remaining = Vec::new();
        for block in blocks.by_ref().take(7) {
            names.push(format!("{}.log.enc", block.range.start));
            assert!(published.append(&block));
            remaining.push(block);
        }
        let latest = blocks.next().unwrap();
        let head = latest.range.end;
        names.push(published.range.name());
        names.push(format!("{}.log.enc", latest.range.start));
        for removed in [0, 4, 8] {
            let entries = ordered_entries(Stream::Body, names[removed..].to_vec());
            let cleanup = pending_cleanup(&entries, head).unwrap();
            if removed == 8 {
                assert!(cleanup.is_none());
            } else {
                let (owner, covered) = cleanup.unwrap();
                assert_eq!(owner.range, Some(published.range));
                assert_eq!(covered.len(), 8 - removed);
                assert!(covered.iter().all(|input| input.start < latest.range.start));
                assert!(remaining.iter().all(|input| published.contains(input)));
            }
        }
        assert!(
            pending_cleanup(&ordered_entries(Stream::Body, names), published.range.end).is_err()
        );
    }

    #[test]
    fn condition_conflict_requires_an_authenticated_byte_identical_bundle() {
        let keys = Keys::expand(&[44; 32]).unwrap();
        let planned = test_blocks(&keys, 1).pop().unwrap();
        let different = test_blocks(&keys, 1).pop().unwrap();
        assert_eq!(planned.range, different.range);
        let planned = Input::Body(planned);
        let different = Input::Body(different);
        for (existing, matches) in [(&planned, true), (&different, false)] {
            let wire = existing.seal(&keys, "sender").unwrap();
            let mut calls = Vec::new();
            let result = verify_publication(&keys, "sender", &planned, |method, name, _| {
                assert_eq!(name, planned.range().name());
                match method {
                    Method::CreateFile => {
                        calls.push("put");
                        Err(LogError::Dav(Error::Http(412)))
                    }
                    Method::Get => {
                        calls.push("get");
                        Ok(wire.clone())
                    }
                    _ => panic!("only publication and readback"),
                }
            });
            assert_eq!(result.is_ok(), matches);
            assert_eq!(calls, ["put", "get"]);
        }
        assert!(matches!(
            verify_publication(&keys, "sender", &planned, |method, _, _| {
                assert!(matches!(method, Method::CreateFile));
                Err(LogError::Dav(Error::Cooldown(503)))
            }),
            Err(LogError::Dav(Error::Cooldown(503)))
        ));
    }

    #[test]
    fn unsupported_delete_disables_compaction_and_cooldown_preserves_the_failure_count() {
        for status in [403, 405, 501] {
            let mut state = State::default();
            state.record_delete_failure(&LogError::Dav(Error::Http(status)));
            let persisted = serde_json::to_string(&state).unwrap();
            assert!(serde_json::from_str::<State>(&persisted).unwrap().disabled);
        }
        let mut state = State::default();
        state.record_delete_failure(&LogError::Paused);
        state.record_delete_failure(&LogError::Dav(Error::Cooldown(429)));
        assert_eq!(state.delete_failures, 0);
        assert!(!state.disabled);
        for attempt in 1..=3 {
            state.record_delete_failure(&LogError::Dav(Error::Transport));
            assert_eq!(state.disabled, attempt == 3);
        }
    }

    #[test]
    fn code_plan_and_recovery_use_the_inclusive_sequence_range() {
        use super::super::code_bundle::test_record;
        let keys = Keys::expand(&[44; 32]).unwrap();
        let originals: Vec<_> = (1..=9).map(|seq| test_record(&keys, seq)).collect();
        let mut plan = Plan::default();
        for (index, original) in originals.iter().take(8).enumerate() {
            // 两份密文用于分别检验规划与回读时的逐字节一致性。
            let seq = index as i64 + 1;
            let record = test_record(&keys, seq);
            assert_eq!(original.range, record.range);
            assert!(plan.add("old", Some(Input::Code(record)), 9));
            assert_eq!(plan.ready(), seq == 8);
        }
        assert!(!plan.add("latest", Some(Input::Code(test_record(&keys, 9))), 9));
        assert_eq!(
            plan.bundle.as_ref().unwrap().range(),
            Range { start: 0, end: 8 }
        );

        let mut pack = test_record(&keys, 1);
        for original in originals.iter().take(8).skip(1) {
            assert!(pack.append(original));
        }
        let range = pack.range;
        let mut names: Vec<_> = (1..=9).map(|seq| seq.to_string()).collect();
        names.push(code_bundle::name(range));
        names.push("0.log.enc".into());
        let encoded = pack.seal(&keys, "sender").unwrap();
        let published = Input::Code(pack);
        for removed in [0, 3, 8] {
            let entries = ordered_entries(Stream::Code, names[removed..].to_vec());
            let recovery = pending_cleanup(&entries, 9).unwrap();
            if removed == 8 {
                assert!(recovery.is_none());
                continue;
            }
            let (owner, covered) = recovery.unwrap();
            assert_eq!(owner.range, Some(range));
            assert_eq!(covered.len(), 8 - removed);
            assert!(matches!(
                verify_covered(&published, &covered, 9, |_| {
                    Err(LogError::Dav(Error::Http(404)))
                }),
                Err(LogError::Dav(Error::Http(404)))
            ));
            let Input::Code(bundle) = &published else {
                unreachable!()
            };
            verify_covered(&published, &covered, 9, |entry| {
                let seq = entry.start + 1;
                let (_, wire) = bundle.records_from(seq)?.next().unwrap();
                CodeBundle::loose(&keys, "sender", seq, wire.to_vec()).map(Input::Code)
            })
            .unwrap();
        }
        assert!(
            ordered_entries(Stream::Body, names)
                .iter()
                .all(|entry| entry.range.is_none())
        );
        for (candidate, equal) in [(&published, true), (plan.bundle.as_ref().unwrap(), false)] {
            assert_eq!(
                verify_publication(&keys, "sender", candidate, |method, name, _| {
                    assert_eq!(name, "bundle-1-8.meta.enc");
                    match method {
                        Method::CreateFile => Err(LogError::Dav(Error::Http(412))),
                        Method::Get => Ok(encoded.clone()),
                        _ => panic!("only publication and readback"),
                    }
                })
                .is_ok(),
                equal
            );
        }
    }

    #[test]
    fn both_streams_consume_one_request_budget_and_use_distinct_paths() {
        let mut budget = Budget::default();
        for _ in 0..MERGE_MAX_REQUESTS_PER_ROUND - 4 {
            budget.charge().unwrap();
        }
        assert_eq!(budget.remaining(), 4);
        for _ in 0..4 {
            budget.charge().unwrap();
        }
        assert!(matches!(budget.charge(), Err(LogError::Dav(Error::Limit))));
        assert_eq!(
            Stream::Body.path(&["heads", "sender.bundle"]),
            ["heads", "sender.bundle"]
        );
        assert_eq!(
            Stream::Code.path(&["heads", "sender.bundle"]),
            ["code-meta-v1", "heads", "sender.bundle"]
        );
        let entries = ordered_entries(
            Stream::Code,
            vec!["bundle-1-9.meta.enc".into(), "bundle-8-11.meta.enc".into()],
        );
        assert!(pending_cleanup(&entries, 12).is_err());
    }

    #[test]
    fn capability_gate_and_local_check_thresholds() {
        let names = |values: &[&str]| {
            values
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
        };
        assert!(!all_capable(
            &names(&["sender.bundle", "other.head.enc"]),
            "sender"
        ));
        assert!(!all_capable(
            &names(&["other.bundle", "other.head.enc"]),
            "sender"
        ));
        assert!(all_capable(
            &names(&["sender.bundle", "other.bundle", "other.head.enc"]),
            "sender"
        ));
        let mut state = State {
            checked_at: 100,
            blocks: 7,
            ..State::default()
        };
        assert!(!state.due(100 + CHECK_INTERVAL - 1));
        assert!(state.due(100 + CHECK_INTERVAL));
        state.blocks = 8;
        assert!(state.due(100));
        state.blocks = 0;
        state.backlog = true;
        assert!(state.due(100));
    }
}
