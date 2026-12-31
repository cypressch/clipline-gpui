use super::*;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Weak};

const PENALTIES: [u64; 5] = [60, 120, 300, 900, 1800];
const REQUEST_SPACING: Duration = Duration::from_millis(500);
static STRIKES: LazyLock<Mutex<BTreeMap<String, usize>>> = LazyLock::new(Mutex::default);
static NEXT_REQUEST: LazyLock<Mutex<BTreeMap<String, Instant>>> = LazyLock::new(Mutex::default);
type Gates = BTreeMap<String, Weak<Mutex<()>>>;
static GATES: LazyLock<Mutex<Gates>> = LazyLock::new(Mutex::default);

pub(super) fn origin_gate(origin: &str) -> Arc<Mutex<()>> {
    let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
    gates.retain(|_, gate| gate.strong_count() != 0);
    if let Some(gate) = gates.get(origin).and_then(Weak::upgrade) { return gate; }
    let gate = Arc::new(Mutex::new(()));
    gates.insert(origin.into(), Arc::downgrade(&gate));
    gate
}

pub(super) fn cooldown(origin: &str) -> Result<(), Error> {
    let mut limits = COOLDOWNS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    limits.retain(|_, (until, _)| *until > now);
    match limits.get(origin) {
        Some((_, status)) => Err(Error::Cooldown(*status)),
        None => Ok(()),
    }
}

fn reserve_request(origin: &str, now: Instant) -> Duration {
    let mut next = NEXT_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    next.retain(|_, until| *until > now);
    let send_at = next.get(origin).copied().unwrap_or(now);
    next.insert(origin.into(), send_at + REQUEST_SPACING);
    send_at.saturating_duration_since(now)
}

// 调用端持有同源请求锁，等待期间其他请求不能插到前面。
pub(super) fn pace_request(origin: &str) {
    let delay = reserve_request(origin, Instant::now());
    if !delay.is_zero() { std::thread::sleep(delay); }
}

pub(super) fn penalize(origin: &str, status: u32, retry_after: Duration) -> Duration {
    let mut strikes = STRIKES.lock().unwrap_or_else(|e| e.into_inner());
    let step = strikes.entry(origin.into()).or_default();
    let delay = retry_after.max(Duration::from_secs(PENALTIES[*step]));
    *step = (*step + 1).min(PENALTIES.len() - 1);
    COOLDOWNS.lock().unwrap_or_else(|e| e.into_inner())
        .insert(origin.into(), (Instant::now() + delay, status));
    delay
}

struct CachedRoot {
    endpoint: Url,
    fingerprint: [u8; 32],
    keys: Keys,
    loaded: Instant,
}

static ROOT: Mutex<Option<CachedRoot>> = Mutex::new(None);

impl Endpoint {
    pub(crate) fn unlock_cached(&self, credentials: (&str, &str), password: &str) -> Result<Keys, Error> {
        cooldown(&self.0.origin().ascii_serialization())?;
        let mut hash = Sha256::new();
        for value in [credentials.0, credentials.1, password] {
            hash.update(value.len().to_le_bytes());
            hash.update(value.as_bytes());
        }
        let fingerprint = hash.finalize().into();
        {
            let mut slot = ROOT.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(saved) = slot.as_ref().filter(|saved| saved.endpoint == self.0
                && saved.fingerprint == fingerprint && saved.loaded.elapsed() < Duration::from_secs(2700))
            {
                return Ok(saved.keys.clone());
            }
            *slot = None;
        }
        let keys = self.unlock_existing(credentials, password)?;
        *ROOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedRoot {
            endpoint: self.0.clone(), fingerprint, keys: keys.clone(), loaded: Instant::now(),
        });
        Ok(keys)
    }

    pub(super) fn invalidate_cached_keys(&self) {
        let mut slot = ROOT.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|saved| saved.endpoint == self.0) { *slot = None; }
    }

    pub(crate) fn complete_dav_round(&self) {
        let origin = self.0.origin().ascii_serialization();
        let _gate = origin_gate(&origin);
        let _guard = _gate.lock().unwrap_or_else(|e| e.into_inner());
        if cooldown(&origin).is_ok() {
            STRIKES.lock().unwrap_or_else(|e| e.into_inner()).remove(&origin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_spaced_per_origin_before_a_limit() {
        let now = Instant::now();
        let a = "https://pace-fixture-a.invalid";
        let b = "https://pace-fixture-b.invalid";
        assert_eq!(reserve_request(a, now), Duration::ZERO);
        assert_eq!(reserve_request(a, now + Duration::from_millis(100)), Duration::from_millis(400));
        assert_eq!(reserve_request(b, now + Duration::from_millis(100)), Duration::ZERO);
    }

    #[test]
    fn repeated_limits_extend_cooldown_and_success_resets_it() {
        let endpoint = Endpoint::loopback_fixture("127.0.0.1:39317".parse().unwrap());
        let origin = endpoint.0.origin().ascii_serialization();
        for (index, seconds) in [60, 120, 300, 900, 1800, 1800].into_iter().enumerate() {
            let status = if index % 2 == 0 { 429 } else { 503 };
            assert_eq!(penalize(&origin, status, Duration::ZERO), Duration::from_secs(seconds));
            // 端点没有监听器，错误必须在尝试连接前返回。
            assert!(matches!(endpoint.unlock_cached(("fixture", "synthetic"), "test-pass"),
                Err(Error::Cooldown(received)) if received == status));
            COOLDOWNS.lock().unwrap().remove(&origin);
        }
        endpoint.complete_dav_round();
        assert_eq!(penalize(&origin, 429, Duration::from_secs(75)), Duration::from_secs(75));
        COOLDOWNS.lock().unwrap().remove(&origin);
        endpoint.complete_dav_round();
    }
}
