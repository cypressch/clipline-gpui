use super::{
    Error, LogError,
    bundle::Range,
    code_bundle::{CODE_BUNDLE_MAX_FRAMES, CodeBundle, parse_name},
    code_marks::open_code_record,
};
use crate::sync_crypto::Keys;
use clip_store::db::code_marks::CodeMark;

pub(super) fn pull_records(
    keys: &Keys,
    sender: &str,
    mut after: i64,
    head: i64,
    steps: usize,
    mut paused: impl FnMut() -> bool,
    mut loose: impl FnMut(i64) -> Result<CodeMark, LogError>,
    mut list: impl FnMut() -> Result<Vec<String>, Error>,
    mut get: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    mut apply: impl FnMut(i64, &CodeMark) -> Result<(), LogError>,
) -> Result<(), LogError> {
    if after < 0 || head < after {
        return Err(LogError::Diverged);
    }
    let mut directory = Directory::default();
    for loose_count in 0..steps {
        if after == head || paused() {
            break;
        }
        let seq = after + 1;
        let mark = match loose(seq) {
            Err(LogError::Dav(Error::Http(404))) => {
                match directory.find(seq, &mut loose, &mut list, &mut get)? {
                    Source::Record(mark) => mark,
                    Source::Bundle(range, wire) => {
                        let bundle = CodeBundle::open(keys, sender, range, wire)?;
                        if bundle.range.end > head {
                            return Err(LogError::Diverged);
                        }
                        let remaining = CODE_BUNDLE_MAX_FRAMES.saturating_sub(loose_count);
                        for (seq, wire) in bundle.records_from(seq)?.take(remaining) {
                            if paused() {
                                break;
                            }
                            if after.checked_add(1) != Some(seq) {
                                return Err(LogError::Diverged);
                            }
                            let mark = open_code_record(keys, sender, seq, wire)?;
                            apply(seq, &mark)?;
                            after = seq;
                        }
                        return Ok(());
                    }
                }
            }
            result => result?,
        };
        apply(seq, &mark)?;
        after = seq;
    }
    Ok(())
}

enum Source {
    Record(CodeMark),
    Bundle(Range, Vec<u8>),
}

#[derive(Default)]
struct Directory {
    names: Option<Vec<String>>,
    refreshed: bool,
}

impl Directory {
    fn find(
        &mut self,
        seq: i64,
        mut loose: impl FnMut(i64) -> Result<CodeMark, LogError>,
        mut list: impl FnMut() -> Result<Vec<String>, Error>,
        mut get: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Source, LogError> {
        let mut retried_loose = false;
        let mut missing_bundle: Option<String> = None;
        let mut bundle_gets = 0;
        loop {
            let cached = self.names.is_some();
            if !cached {
                let mut names = list().map_err(LogError::Dav)?;
                names.sort_unstable();
                self.names = Some(names);
            }
            let names = self.names.as_deref().unwrap_or_default();
            let mut stale = false;
            if !retried_loose && names.binary_search(&seq.to_string()).is_ok() {
                retried_loose = true;
                match loose(seq) {
                    Err(LogError::Dav(Error::Http(404))) => stale = true,
                    result => return result.map(Source::Record),
                }
            }
            let missed = missing_bundle.as_deref();
            let candidates = |retry_missing| {
                names.iter().filter_map(move |name| {
                    if (missed == Some(name.as_str())) != retry_missing {
                        return None;
                    }
                    parse_name(name)
                        .filter(|range| range.covers(seq - 1))
                        .map(|range| (name, range))
                })
            };
            let mut missing_on_this_list = None;
            for (name, range) in candidates(false).chain(candidates(true)) {
                if bundle_gets == 2 {
                    break;
                }
                bundle_gets += 1;
                match get(name) {
                    Ok(wire) => return Ok(Source::Bundle(range, wire)),
                    Err(Error::Http(404)) => {
                        stale = true;
                        missing_on_this_list = Some(name.clone());
                        if !self.refreshed {
                            break;
                        }
                    }
                    Err(error) => return Err(LogError::Dav(error)),
                }
            }
            if self.refreshed || !(stale || cached) || bundle_gets == 2 {
                return Err(LogError::Dav(Error::Http(404)));
            }
            self.refreshed = true;
            self.names = None;
            missing_bundle = missing_on_this_list;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::code_bundle::{name, test_mark, test_record};
    use super::*;
    use std::cell::Cell;

    fn pack(keys: &Keys, first: i64, last: i64) -> CodeBundle {
        let mut result = test_record(keys, first);
        for seq in first + 1..=last {
            assert!(result.append(&test_record(keys, seq)));
        }
        result
    }

    fn missing<T>() -> Result<T, LogError> {
        Err(LogError::Dav(Error::Http(404)))
    }

    #[test]
    fn loose_code_records_keep_eight_direct_requests_and_do_not_list() {
        let keys = Keys::expand(&[33; 32]).unwrap();
        let mut applied = Vec::new();
        let mut requested = Vec::new();
        pull_records(
            &keys,
            "sender",
            0,
            12,
            8,
            || false,
            |seq| {
                requested.push(seq);
                Ok(test_mark(seq))
            },
            || panic!("loose hit must not list"),
            |_| panic!("loose hit must not download a bundle"),
            |seq, _| {
                applied.push(seq);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(applied, (1..=8).collect::<Vec<_>>());
        assert_eq!(requested, applied);
    }

    #[test]
    fn can_resume_at_bundle_start_middle_and_end_and_commit_each_record() {
        let keys = Keys::expand(&[33; 32]).unwrap();
        let pack = pack(&keys, 1, 12);
        let wire = pack.seal(&keys, "sender").unwrap();
        for after in [0, 6, 11] {
            let db = crate::open_sync_test_db(std::path::Path::new(":memory:")).unwrap();
            for seq in 1..=after {
                db.receive_code_mark("test-stream", seq, &test_mark(seq))
                    .unwrap();
            }
            let mut applied = Vec::new();
            pull_records(
                &keys,
                "sender",
                after,
                13,
                8,
                || false,
                |seq| {
                    assert_eq!(seq, after + 1);
                    missing()
                },
                || Ok(vec![name(pack.range)]),
                |_| Ok(wire.clone()),
                |seq, mark| {
                    assert_eq!(db.code_mark_cursor("test-stream").unwrap(), seq - 1);
                    assert_eq!(*mark, test_mark(seq));
                    db.receive_code_mark("test-stream", seq, mark)
                        .map_err(LogError::Database)?;
                    applied.push(seq);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(applied, (after + 1..=12).collect::<Vec<_>>());
            assert_eq!(db.code_mark_cursor("test-stream").unwrap(), 12);
        }
    }

    #[test]
    fn stale_listing_refreshes_once_and_invalid_bundle_does_not_advance() {
        let keys = Keys::expand(&[33; 32]).unwrap();
        let pack = pack(&keys, 1, 4);
        let wire = pack.seal(&keys, "sender").unwrap();
        for (recovers, head, corrupt) in [
            (true, 5, false),
            (false, 5, false),
            (true, 3, false),
            (true, 5, true),
        ] {
            let lists = Cell::new(0);
            let gets = Cell::new(0);
            let mut applied = 0;
            let result = pull_records(
                &keys,
                "sender",
                0,
                head,
                8,
                || false,
                |_| missing(),
                || {
                    lists.set(lists.get() + 1);
                    Ok(vec![name(pack.range)])
                },
                |_| {
                    gets.set(gets.get() + 1);
                    if !recovers || gets.get() == 1 {
                        return Err(Error::Http(404));
                    }
                    let mut wire = wire.clone();
                    if corrupt {
                        *wire.last_mut().unwrap() ^= 1;
                    }
                    Ok(wire)
                },
                |seq, _| {
                    applied = seq;
                    Ok(())
                },
            );
            let success = recovers && head == 5 && !corrupt;
            assert_eq!(result.is_ok(), success);
            assert_eq!(applied, if success { 4 } else { 0 });
            assert_eq!((lists.get(), gets.get()), (2, 2));
        }
    }

    #[test]
    fn recovers_a_loose_file_that_reappears_and_stops_at_last_committed_mark() {
        let keys = Keys::expand(&[33; 32]).unwrap();
        let reads = Cell::new(0);
        let result = pull_records(
            &keys,
            "sender",
            0,
            1,
            8,
            || false,
            |seq| {
                reads.set(reads.get() + 1);
                if reads.get() == 1 {
                    missing()
                } else {
                    Ok(test_mark(seq))
                }
            },
            || Ok(vec!["1".into()]),
            |_| panic!("loose file reappeared"),
            |_, _| Ok(()),
        );
        assert!(result.is_ok());
        assert_eq!(reads.get(), 2);

        let pack = pack(&keys, 1, 4);
        let wire = pack.seal(&keys, "sender").unwrap();
        let applied = Cell::new(0);
        pull_records(
            &keys,
            "sender",
            0,
            5,
            8,
            || applied.get() == 2,
            |_| missing(),
            || Ok(vec![name(pack.range)]),
            |_| Ok(wire.clone()),
            |seq, _| {
                applied.set(seq);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(applied.get(), 2);
    }
}
