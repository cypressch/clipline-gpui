use super::{
    Endpoint, Error, HEAD_LIMIT, LogError, Method,
    bundle::{BUNDLE_MAX_BYTES, Bundle, Range, loose_after},
    code_bundle::{self, CODE_BUNDLE_MAX_BYTES, CodeBundle},
    code_marks,
};
use crate::{db::sync::SyncDbExt as _, sync_activity, sync_batch::valid_device, sync_crypto::Keys};
use clip_store::db::{self, sync_records};
use serde::{Deserialize, Serialize};

const MERGE_FANOUT: usize = 8;
const MERGE_MAX_INPUTS: usize = 16;
const MERGE_MAX_REQUESTS_PER_ROUND: usize = 40;
const CHECK_INTERVAL: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    Body,
    Code,
}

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

    fn limit(self) -> usize {
        match self {
            Self::Body => BUNDLE_MAX_BYTES,
            Self::Code => CODE_BUNDLE_MAX_BYTES,
        }
    }
}

#[derive(Default)]
pub(super) struct Budget {
    used: usize,
    cooling: bool,
}

impl Budget {
    fn remaining(&self) -> usize {
        MERGE_MAX_REQUESTS_PER_ROUND - self.used
    }

    fn charge(&mut self) -> Result<(), LogError> {
        if self.remaining() == 0 {
            return Err(LogError::Dav(Error::Limit));
        }
        self.used += 1;
        Ok(())
    }
}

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

fn save(key: &str, state: &State) -> Result<(), LogError> {
    let json = serde_json::to_string(state).map_err(|_| LogError::Diverged)?;
    db::with(|db| sync_records::write_dav_bundle_state(db.connection(), key, &json))
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)
}

impl Endpoint {
    pub(super) fn maintain_bundles(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &str,
        device: &str,
        activity: &sync_activity::Round,
        stream: Stream,
        published: usize,
        eligible: bool,
        budget: &mut Budget,
    ) {
        if !eligible && published == 0 {
            return;
        }
        let prefix = match stream {
            Stream::Body => "dav_bundle_v1",
            Stream::Code => "dav_code_bundle_v1",
        };
        let key = format!("{prefix}/{root}/{device}");
        let result = (|| {
            let json = db::with(|db| sync_records::read_dav_bundle_state(db.connection(), &key))
                .ok_or(LogError::DbUnavailable)?
                .map_err(LogError::Database)?;
            let mut state: State = json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| LogError::Diverged)?
                .unwrap_or_default();
            if state.disabled {
                return Ok(());
            }
            if published != 0 {
                state.blocks = state.blocks.saturating_add(published);
                save(&key, &state)?;
            }
            if !eligible
                || budget.cooling
                || budget.remaining() == 0
                || activity.maintenance_should_stop()
            {
                return Ok(());
            }
            let mut io = Maintenance {
                endpoint: self,
                credentials,
                keys,
                device,
                activity,
                stream,
                budget,
            };
            let result = io.run(&mut state);
            if matches!(result, Err(LogError::Dav(Error::Cooldown(_)))) {
                budget.cooling = true;
            }
            // 即使网络应答丢失，也保留积压和 DELETE 状态供下一轮恢复。
            save(&key, &state)?;
            result
        })();
        if result.is_err() && !matches!(result, Err(LogError::Paused)) {
            let message = match stream {
                Stream::Body => "WebDAV 日志包整理中止，已确认同步进度保留",
                Stream::Code => "WebDAV 代码标记日志包整理中止，已确认同步进度保留",
            };
            let _ = db::with(|db| db.dav_log("info", message));
        }
    }
}

struct Maintenance<'a> {
    endpoint: &'a Endpoint,
    credentials: (&'a str, &'a str),
    keys: &'a Keys,
    device: &'a str,
    activity: &'a sync_activity::Round,
    stream: Stream,
    budget: &'a mut Budget,
}

impl Maintenance<'_> {
    fn charge(&mut self) -> Result<(), LogError> {
        if self.activity.maintenance_should_stop() {
            return Err(LogError::Paused);
        }
        self.budget.charge()
    }

    fn request(
        &mut self,
        method: Method<'_>,
        path: &[&str],
        body: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, LogError> {
        self.charge()?;
        self.endpoint
            .request_bounded(method, path, self.credentials, body, limit)
            .map_err(LogError::Dav)
    }

    fn log(
        &mut self,
        method: Method<'_>,
        name: &str,
        body: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, LogError> {
        let path = self.stream.path(&["logs", self.device, name]);
        self.request(method, &path, body, limit)
    }

    fn run(&mut self, state: &mut State) -> Result<(), LogError> {
        if !state.marked {
            let name = format!("{}.bundle", self.device);
            let path = self.stream.path(&["heads", &name]);
            let mut create = self.request(Method::CreateFile, &path, &[], HEAD_LIMIT);
            if matches!(create, Err(LogError::Dav(Error::Http(404 | 409)))) {
                let heads = self.stream.path(&["heads"]);
                for dir in (1..=heads.len()).map(|len| &heads[..len]) {
                    match self.request(Method::CreateDirectory, dir, &[], HEAD_LIMIT) {
                        Ok(_) | Err(LogError::Dav(Error::Http(405))) => {}
                        Err(error) => return Err(error),
                    }
                }
                create = self.request(Method::CreateFile, &path, &[], HEAD_LIMIT);
            }
            created(create)?;
            state.marked = true;
        }
        let now = chrono::Utc::now().timestamp();
        if !state.due(now) {
            return Ok(());
        }
        self.charge()?;
        let heads = self
            .endpoint
            .list_files(self.credentials, &self.stream.path(&["heads"]), |name| {
                name.strip_suffix(".head.enc")
                    .or_else(|| name.strip_suffix(".bundle"))
                    .is_some_and(valid_device)
            })
            .map_err(LogError::Dav)?;
        if !all_capable(&heads, self.device) {
            state.checked_at = now;
            state.blocks = 0;
            // 积压仍保留，下一轮兼容门槛放行后继续。
            return Ok(());
        }
        self.charge()?;
        let head = match self.stream {
            Stream::Body => self
                .endpoint
                .head_cursor(self.credentials, self.keys, self.device)?,
            Stream::Code => self
                .endpoint
                .code_head(self.credentials, self.keys, self.device)?,
        };
        if head == 0 {
            state.checked_at = now;
            state.blocks = 0;
            state.backlog = false;
            return Ok(());
        }
        self.charge()?;
        let names = match self.stream {
            Stream::Body => self.endpoint.list_logs(self.credentials, self.device),
            Stream::Code => self.endpoint.list_code_logs(self.credentials, self.device),
        }
        .map_err(LogError::Dav)?;
        let entries = ordered_entries(self.stream, names);
        state.checked_at = now;
        state.blocks = 0;
        state.backlog = true;
        if let Some((owner, covered)) = pending_cleanup(&entries, head)? {
            if self.stream == Stream::Code && self.budget.remaining() < 1 + 2 * covered.len() {
                return Ok(());
            }
            let published = self.read(owner)?;
            verify_covered(&published, &covered, head, |entry| self.read(entry))?;
            return self.delete_inputs(state, covered.into_iter().map(|entry| entry.name.as_str()));
        }
        self.merge(state, &entries, head)
    }

    fn read(&mut self, entry: &Entry) -> Result<Input, LogError> {
        let limit = if self.stream == Stream::Code && entry.range.is_none() {
            code_marks::LIMIT
        } else {
            self.stream.limit()
        };
        let bytes = self.log(Method::Get, &entry.name, &[], limit)?;
        match (self.stream, entry.range) {
            (stream, Some(range)) => Input::open(stream, self.keys, self.device, range, bytes),
            (Stream::Body, None) => {
                Bundle::loose(self.keys, self.device, entry.start, bytes).map(Input::Body)
            }
            (Stream::Code, None) => {
                CodeBundle::loose(self.keys, self.device, entry.start + 1, bytes).map(Input::Code)
            }
        }
    }

    fn merge(&mut self, state: &mut State, entries: &[Entry], head: i64) -> Result<(), LogError> {
        let mut plan = Plan::default();
        let mut reads = 0;
        let scan_from = state.scan_from;
        for entry in entries.iter().filter(|entry| entry.start >= scan_from) {
            if entry.start >= head - i64::from(self.stream == Stream::Code) {
                break;
            }
            if plan
                .bundle
                .as_ref()
                .is_some_and(|current| entry.start < current.range().end)
            {
                return Err(LogError::Diverged);
            }
            // 正文保留原预留策略，代码标记按候选规模使用余额。
            let reserve = match self.stream {
                Stream::Body => MERGE_MAX_INPUTS,
                Stream::Code => MERGE_FANOUT.max(plan.inputs.len() + 1),
            };
            if reads == MERGE_MAX_INPUTS || self.budget.remaining() < 1 + 2 + reserve {
                state.scan_from = plan
                    .bundle
                    .as_ref()
                    .map_or(entry.start, |bundle| bundle.range().start);
                if !plan.ready() {
                    return Ok(());
                }
                break;
            }
            reads += 1;
            let next = match self.read(entry) {
                Ok(bundle) => Some(bundle),
                Err(LogError::Dav(Error::Limit)) => None,
                Err(error @ (LogError::Diverged | LogError::Head | LogError::HeadCrypto(_)))
                    if self.stream == Stream::Code =>
                {
                    // 失败轮次不写不删，下一轮从坏文件之后找新段。
                    state.scan_from = entry.range.map_or(entry.start + 1, |range| range.end);
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            if !plan.add(&entry.name, next, head) {
                break;
            }
        }
        let ready = plan.ready();
        let Some(bundle) = plan.bundle.filter(|_| ready) else {
            state.scan_from = 0;
            state.backlog = false;
            return Ok(());
        };
        state.scan_from = 0;
        let (keys, device) = (self.keys, self.device);
        verify_publication(keys, device, &bundle, |method, name, body| {
            self.log(method, name, body, self.stream.limit())
        })?;
        self.delete_inputs(state, plan.inputs.into_iter())
    }

    fn delete_inputs<'a>(
        &mut self,
        state: &mut State,
        inputs: impl Iterator<Item = &'a str>,
    ) -> Result<(), LogError> {
        for name in inputs {
            match self.log(Method::Delete, name, &[], HEAD_LIMIT) {
                Ok(_) if self.stream == Stream::Code => state.delete_failures = 0,
                Ok(_) => {}
                Err(error) => {
                    state.record_delete_failure(&error);
                    return Err(error);
                }
            }
        }
        state.delete_failures = 0;
        Ok(())
    }
}

enum Input {
    Body(Bundle),
    Code(CodeBundle),
}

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
            Stream::Body => Bundle::open(keys, device, range, wire).map(Self::Body),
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

#[derive(Default)]
struct Plan<'a> {
    bundle: Option<Input>,
    inputs: Vec<&'a str>,
}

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

fn created(result: Result<Vec<u8>, LogError>) -> Result<(), LogError> {
    match result {
        Ok(_) | Err(LogError::Dav(Error::Http(412))) => Ok(()),
        Err(error) => Err(error),
    }
}

struct Entry {
    name: String,
    start: i64,
    range: Option<Range>,
}

fn ordered_entries(stream: Stream, names: Vec<String>) -> Vec<Entry> {
    let mut entries: Vec<_> = names
        .into_iter()
        .filter_map(|name| {
            let range = stream.range(&name);
            let start = range
                .map(|r| r.start)
                .or_else(|| stream.loose_start(&name))?;
            Some(Entry { name, start, range })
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
        for _ in 0..36 {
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
