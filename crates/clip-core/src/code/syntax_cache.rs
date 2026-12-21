//! 检测与预览共用一份语法集。后台只在无解析借用时销毁整套语法。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use syntect::parsing::SyntaxSet;

const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const BORROW_RETRY: Duration = Duration::from_secs(1);

struct CachedSyntaxes {
    set: Arc<SyntaxSet>,
    last_used: Instant,
    reaper_running: bool,
}

impl CachedSyntaxes {
    fn next_check(&self, now: Instant) -> Option<Duration> {
        let until_idle = IDLE_TIMEOUT.saturating_sub(now.saturating_duration_since(self.last_used));
        if !until_idle.is_zero() {
            Some(until_idle)
        } else if Arc::strong_count(&self.set) > 1 {
            Some(BORROW_RETRY)
        } else {
            None
        }
    }
}

static CACHE: Mutex<Option<CachedSyntaxes>> = Mutex::new(None);

pub(super) fn syntax_set() -> Arc<SyntaxSet> {
    let mut cache = CACHE.lock().unwrap();
    let entry = cache.get_or_insert_with(|| CachedSyntaxes {
        set: Arc::new(two_face::syntax::extra_newlines()),
        last_used: Instant::now(),
        reaper_running: false,
    });
    entry.last_used = Instant::now();
    if !entry.reaper_running {
        entry.reaper_running = std::thread::Builder::new()
            .name("clipline-syntax-idle".into())
            .spawn(reap_when_idle)
            .is_ok();
    }
    entry.set.clone()
}

fn reap_when_idle() {
    loop {
        let delay = {
            let mut cache = CACHE.lock().unwrap();
            let Some(entry) = cache.as_ref() else { return };
            match entry.next_check(Instant::now()) {
                Some(delay) => delay,
                None => {
                    // 锁覆盖销毁，避免下一次加载和旧代回收重叠。
                    *cache = None;
                    return;
                }
            }
        };
        std::thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_cache_waits_for_parser_and_recent_access() {
        let start = Instant::now();
        let mut entry = CachedSyntaxes {
            set: Arc::new(SyntaxSet::new()),
            last_used: start,
            reaper_running: true,
        };
        assert_eq!(entry.next_check(start), Some(IDLE_TIMEOUT));
        let parser = entry.set.clone();
        let due = start + IDLE_TIMEOUT;
        assert_eq!(entry.next_check(due), Some(BORROW_RETRY));
        drop(parser);
        assert_eq!(entry.next_check(due), None);
        entry.last_used = due;
        assert_eq!(entry.next_check(due), Some(IDLE_TIMEOUT));
    }
}
