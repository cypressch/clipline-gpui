//! 产品动效共用的出帧节奏；输入、首帧显示和业务定时器不受影响。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{Context, Window};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
    HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
};
use windows::core::PCWSTR;

use clip_store::settings::DEFAULT_FPS;
static LIMIT: AtomicU16 = AtomicU16::new(DEFAULT_FPS);

/// 0 跟随屏幕；无法识别的旧值回落 60。
pub fn normalize(value: u16) -> u16 {
    match value {
        0 | 60 | 90 | 120 => value,
        _ => DEFAULT_FPS,
    }
}

pub fn configure(value: u16) {
    LIMIT.store(normalize(value), Ordering::Relaxed);
}

fn screen_hz(hwnd: HWND) -> Option<u32> {
    monitor_hz(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

fn monitor_hz(monitor: HMONITOR) -> Option<u32> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool()
            && EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode)
                .as_bool()
            && mode.dmDisplayFrequency > 1
        {
            return Some(mode.dmDisplayFrequency);
        }
    }
    None
}

fn interval(limit: u16, screen: Option<u32>) -> Duration {
    let hz = match normalize(limit) {
        0 => screen.unwrap_or(u32::from(DEFAULT_FPS)),
        fixed => screen.map_or(u32::from(fixed), |hz| hz.min(u32::from(fixed))),
    };
    Duration::from_nanos(1_000_000_000_u64.div_ceil(u64::from(hz)))
}

/// 原生窗口动画不走 GPUI；开始时用实际落位屏幕取一次当前模式。
pub fn native_interval(hwnd: HWND) -> Duration {
    interval(LIMIT.load(Ordering::Relaxed), screen_hz(hwnd))
}

pub fn monitor_interval(monitor: HMONITOR) -> Duration {
    interval(LIMIT.load(Ordering::Relaxed), monitor_hz(monitor))
}

pub fn window_interval(window: &Window) -> Duration {
    let hz = crate::platform::win_frame::hwnd_of(window).ok().and_then(screen_hz);
    interval(LIMIT.load(Ordering::Relaxed), hz)
}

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
    pub fn request<T: 'static>(&self, window: &Window, cx: &Context<T>) {
        let mut state = self.0.take();
        let pending = state.pending;
        state.pending = true;
        self.0.set(state);
        if !pending {
            wake(window, self.0.clone(), cx.weak_entity());
        }
    }
}

fn wake<T: 'static>(window: &Window, clock: Rc<Cell<FrameState>>, view: gpui_kit::WeakEntity<T>) {
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        let mut state = clock.take();
        let (sampled, hz) = state.screen
            .filter(|(at, _)| now - *at < Duration::from_secs(1))
            .unwrap_or_else(|| (now, crate::platform::win_frame::hwnd_of(window).ok().and_then(screen_hz)));
        state.screen = Some((sampled, hz));
        let period = interval(LIMIT.load(Ordering::Relaxed), hz);
        let due = state.cadence.admit(now, period);
        state.pending = !due;
        clock.set(state);
        if due {
            let _ = view.update(cx, |_, cx| cx.notify());
        } else if view.upgrade().is_some() {
            wake(window, clock, view);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_mode_accepts_240_and_falls_back_to_60() {
        assert_eq!(interval(0, Some(240)), Duration::from_nanos(4_166_667));
        assert_eq!(interval(0, None), interval(60, Some(240)));
        assert_eq!(interval(120, Some(75)), interval(0, Some(75)));
        assert_eq!(interval(999, Some(240)), interval(60, Some(240)));
    }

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
