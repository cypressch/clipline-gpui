use std::time::{Duration, Instant};

pub(super) fn auto_deadline(
    last_success: Option<Instant>,
    interval: Duration,
    retry: Option<Instant>,
    now: Instant,
) -> Instant {
    retry.or_else(|| last_success.map(|last| last + interval.max(Duration::from_secs(300)))).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_sync_respects_minimum_interval_and_recovery_deadline() {
        let now = Instant::now();
        let interval = Duration::from_secs(600);
        let retry = now + Duration::from_secs(900);
        assert_eq!(auto_deadline(Some(now), interval, None, now), now + interval);
        assert_eq!(auto_deadline(Some(now), Duration::from_secs(60), None, now), now + Duration::from_secs(300));
        assert_eq!(auto_deadline(Some(now), interval, Some(retry), now), retry);
    }
}
