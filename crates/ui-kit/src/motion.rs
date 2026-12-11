//! 产品动效共用的出帧节奏；输入、首帧显示和业务定时器不受影响。

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Window};
pub use clip_core::cadence::{configure, frame_interval, interval, normalize};

#[derive(Default)]
struct Cadence {
    next: Option<Instant>,
    period: Option<Duration>,
}

impl Cadence {
    fn admit(&mut self, now: Instant, period: Duration) -> bool {
        // 给垂直同步时钟少量误差空间，否则 240 Hz 可能因为微小抖动隔帧。
        let tolerance = period / 8;
        if let Some(next) = self.next.filter(|_| self.period == Some(period)) {
            if now + tolerance < next {
                return false;
            }
            // 保持目标节拍，不把较晚的垂直同步一再累加；长卡顿直接跳到当前帧。
            self.next = Some(if now >= next + period { now } else { next } + period);
        } else {
            self.next = Some(now + period);
        }
        self.period = Some(period);
        true
    }
}

#[derive(Default)]
struct FrameState {
    pending: bool,
    screen: Option<(Instant, Option<u32>)>,
    cadence: Cadence,
}

/// 每个有动效的视图最多挂一个回调；无动效时不挂下一帧，也不轮询显示器。
#[derive(Default)]
pub struct FrameClock(Rc<Cell<FrameState>>);

impl FrameClock {
    /// 按需请求下一帧，每秒最多重新查询一次窗口刷新率。
    pub fn request<T: 'static>(
        &self,
        window: &Window,
        cx: &Context<T>,
        screen_hz: fn(&Window) -> Option<u32>,
    ) {
        let mut state = self.0.take();
        let pending = state.pending;
        state.pending = true;
        self.0.set(state);
        if !pending {
            wake(window, self.0.clone(), cx.weak_entity(), screen_hz);
        }
    }
}

/// 回调到期时刷新视图，节拍未到时继续等下一帧。
fn wake<T: 'static>(
    window: &Window,
    clock: Rc<Cell<FrameState>>,
    view: gpui_kit::WeakEntity<T>,
    screen_hz: fn(&Window) -> Option<u32>,
) {
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        let mut state = clock.take();
        let (sampled, hz) = state.screen
            .filter(|(at, _)| now - *at < Duration::from_secs(1))
            .unwrap_or_else(|| (now, screen_hz(window)));
        state.screen = Some((sampled, hz));
        let period = frame_interval(hz);
        let due = state.cadence.admit(now, period);
        state.pending = !due;
        clock.set(state);
        if due {
            let _ = view.update(cx, |_, cx| cx.notify());
        } else if view.upgrade().is_some() {
            wake(window, clock, view, screen_hz);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_target_cadence_on_240_hz_ticks() {
        for (limit, expected) in [(0, 240), (60, 60), (90, 90), (120, 120)] {
            let start = Instant::now();
            let mut cadence = Cadence::default();
            let count = (0..240).filter(|i| {
                cadence.admit(start + Duration::from_nanos(i * 1_000_000_000 / 240), interval(limit, Some(240)))
            }).count();
            assert_eq!(count, expected);
        }
    }
}
