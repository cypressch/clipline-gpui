use std::time::{Duration, Instant};

pub(super) const CHANGE_QUIET: Duration = Duration::from_secs(30);

pub(super) fn auto_deadline(
    pending: Option<Instant>,
    last_success: Option<Instant>,
    interval: Duration,
    retry: Option<Instant>,
    now: Instant,
) -> Instant {
    if let Some(pending) = pending {
        return retry.map_or(pending, |retry| pending.max(retry));
    }
    retry.or_else(|| last_success.map(|last| last + interval)).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_change_quiet_period_replaces_periodic_deadline_and_respects_retry() {
        let now = Instant::now();
        let interval = Duration::from_secs(600);
        let due = now + CHANGE_QUIET;
        let later = due + Duration::from_secs(15);
        let retry = now + Duration::from_secs(60);
        assert_eq!(auto_deadline(Some(due), Some(now), interval, None, now), due);
        assert_eq!(auto_deadline(Some(later), Some(now), interval, None, now), later);
        assert_eq!(auto_deadline(Some(later), Some(now), interval, Some(retry), now), retry);
        assert_eq!(auto_deadline(None, Some(later), interval, None, later), later + interval);
        assert_eq!(auto_deadline(None, Some(now), interval, Some(retry), now), retry);
    }
}
