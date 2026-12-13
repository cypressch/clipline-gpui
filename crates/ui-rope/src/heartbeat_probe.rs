//! 仅在 dev 构建中统计实际主心跳与绳窗绘制。

use std::cell::RefCell;
use std::time::Instant;

thread_local! {
    static PROBE: RefCell<Option<Probe>> = RefCell::new(
        std::env::var_os("CLIPLINE_HEARTBEAT_PROBE").filter(|v| v == "1").map(|_| Probe {
            since: Instant::now(), samples: Vec::new(), segments: [0; 6],
            notify: 0, frames: 0, idle: 0, in_tick: false,
        })
    );
}

struct Probe {
    since: Instant,
    samples: Vec<u64>,
    segments: [u64; 6],
    notify: u64,
    frames: u64,
    idle: usize,
    in_tick: bool,
}

pub(super) struct Tick {
    start: Instant,
    mark: Instant,
    segments: [u64; 5],
    notify_before: u64,
    input: bool,
    notify_time: u64,
    active: bool,
}

impl Tick {
    pub(super) fn begin() -> Option<Self> {
        PROBE.with_borrow(|probe| probe.as_ref().map(|probe| {
            let now = Instant::now();
            Self { start: now, mark: now, segments: [0; 5], notify_before: probe.notify, input: false, notify_time: probe.segments[5], active: false }
        }))
    }

    pub(super) fn input(&mut self, had_input: bool) {
        self.input |= had_input;
        self.segment(0);
    }

    pub(super) fn activate(&mut self) {
        self.active = true;
        PROBE.with_borrow_mut(|probe| {
            if let Some(probe) = probe { probe.in_tick = true; }
        });
    }

    pub(super) fn reset_mark(&mut self) {
        self.mark = Instant::now();
        self.notify_time = PROBE.with_borrow(|probe| probe.as_ref().map_or(0, |probe| probe.segments[5]));
    }

    pub(super) fn segment(&mut self, index: usize) {
        let now = Instant::now();
        let notify_time = PROBE.with_borrow(|probe| probe.as_ref().map_or(0, |probe| probe.segments[5]));
        self.segments[index] += ((now - self.mark).as_nanos() as u64).saturating_sub(notify_time - self.notify_time);
        self.notify_time = notify_time;
        self.mark = now;
    }
}

impl Drop for Tick {
    fn drop(&mut self) {
        PROBE.with_borrow_mut(|probe| {
            let Some(probe) = probe else { return };
            if self.active { probe.in_tick = false; }
            probe.samples.push(self.start.elapsed().as_nanos() as u64);
            for (sum, time) in probe.segments.iter_mut().zip(self.segments) {
                *sum += time;
            }
            probe.idle += usize::from(!self.input && probe.notify == self.notify_before);
            let seconds = probe.since.elapsed().as_secs_f64();
            if seconds < 1.0 { return; }
            probe.samples.sort_unstable();
            let n = probe.samples.len();
            let total = probe.samples.iter().sum::<u64>() as f64;
            let percentile = |percent: usize| probe.samples[(n * percent).div_ceil(100) - 1] as f64 / 1000.;
            let shares = probe.segments.map(|ns| 100. * ns as f64 / total.max(1.));
            eprintln!("ROPE_PROBE seconds={seconds:.3} ticks={n} p50_us={:.3} p95_us={:.3} max_us={:.3} total_us={:.3} shares_pct={shares:.3?} notify={} frames={} notify_hz={:.3} frame_hz={:.3} idle={}",
                percentile(50), percentile(95), percentile(100), total / 1000., probe.notify, probe.frames,
                probe.notify as f64 / seconds, probe.frames as f64 / seconds, probe.idle);
            probe.samples.clear();
            probe.segments.fill(0);
            probe.notify = 0;
            probe.frames = 0;
            probe.idle = 0;
            probe.since = Instant::now();
        });
    }
}

pub(super) fn notify(cx: &mut gpui_kit::Context<super::LineView>) {
    // 只计主心跳发出的通知，其他重绘仍计入窗口绘制数。
    let start = PROBE.with_borrow(|probe| probe.as_ref().filter(|p| p.in_tick).map(|_| Instant::now()));
    cx.notify();
    if let Some(start) = start {
        let elapsed = start.elapsed().as_nanos() as u64;
        PROBE.with_borrow_mut(|probe| {
            if let Some(probe) = probe {
                probe.notify += 1;
                probe.segments[5] += elapsed;
            }
        });
    }
}

pub(super) fn frame() {
    PROBE.with_borrow_mut(|probe| {
        if let Some(probe) = probe { probe.frames += 1; }
    });
}
