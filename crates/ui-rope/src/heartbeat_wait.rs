use std::{future::{Future, poll_fn}, pin::pin, task::Poll, time::{Duration, Instant}};

pub(super) struct Heartbeat {
    fuse: Instant,
}

impl Heartbeat {
    /// 输入唤醒不推迟保险丝。
    pub(super) fn new(now: Instant) -> Self {
        Self { fuse: now + Duration::from_secs(1) }
    }

    pub(super) fn delay(&self, now: Instant, menu_open: bool) -> Duration {
        let fuse = self.fuse.saturating_duration_since(now);
        if menu_open { fuse.min(Duration::from_millis(100)) } else { fuse }
    }

    pub(super) fn advance(&mut self, now: Instant) {
        if now >= self.fuse {
            self.fuse = now + Duration::from_secs(1);
        }
    }
}

/// 等输入或到期。保险丝优先，避免连续输入饿死到期任务。
pub(super) async fn wait(wake: Option<&async_channel::Receiver<()>>, timer: impl Future<Output = ()>) -> bool {
    let mut timer = pin!(timer);
    let mut recv = pin!(async {
        match wake {
            Some(wake) => wake.recv().await.is_err(),
            None => std::future::pending().await,
        }
    });
    poll_fn(|cx| {
        if timer.as_mut().poll(cx).is_ready() { Poll::Ready(false) } else { recv.as_mut().poll(cx) }
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_wake_runs_one_tick_without_waiting_for_timer() {
        let (tx, rx) = async_channel::bounded(1);
        let mut waiting = pin!(wait(Some(&rx), std::future::pending()));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Pending);
        tx.try_send(()).unwrap();
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(false));
        let mut next = pin!(wait(Some(&rx), std::future::pending()));
        assert_eq!(next.as_mut().poll(&mut cx), Poll::Pending);
    }

    #[test]
    fn dropped_wake_is_recovered_at_original_fuse_deadline() {
        let now = Instant::now();
        let mut heartbeat = Heartbeat::new(now);
        let almost_due = now + Duration::from_millis(999);
        heartbeat.advance(almost_due);
        assert_eq!(heartbeat.delay(almost_due, false), Duration::from_millis(1));
        let due = now + Duration::from_secs(1);
        assert_eq!(heartbeat.delay(due, false), Duration::ZERO);
        // 状态已写入，故意不发送唤醒，由到期分支驱动这一拍。
        let (_tx, rx) = async_channel::bounded(1);
        let mut waiting = pin!(wait(Some(&rx), std::future::ready(())));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(false));
        heartbeat.advance(due);
        assert_eq!(heartbeat.delay(due, false), Duration::from_secs(1));
        assert_eq!(heartbeat.delay(due, true), Duration::from_millis(100));
    }
}
