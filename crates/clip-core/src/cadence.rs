//! 原生和界面动画共用的帧率设置与间隔换算。

use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

/// 默认动画帧率。
pub const DEFAULT_FPS: u16 = 60;

static LIMIT: AtomicU16 = AtomicU16::new(DEFAULT_FPS);

/// 0 跟随屏幕；无法识别的旧值回落 60。
pub fn normalize(value: u16) -> u16 {
    match value {
        0 | 60 | 90 | 120 => value,
        _ => DEFAULT_FPS,
    }
}

/// 更新当前动画帧率设置。
pub fn configure(value: u16) {
    LIMIT.store(normalize(value), Ordering::Relaxed);
}

/// 按当前屏幕刷新率计算给定档位的帧间隔。
pub fn interval(limit: u16, screen: Option<u32>) -> Duration {
    let hz = match normalize(limit) {
        0 => screen.unwrap_or(u32::from(DEFAULT_FPS)),
        fixed => screen.map_or(u32::from(fixed), |hz| hz.min(u32::from(fixed))),
    };
    Duration::from_nanos(1_000_000_000_u64.div_ceil(u64::from(hz)))
}

/// 用当前设置和屏幕刷新率计算帧间隔。
pub fn frame_interval(screen: Option<u32>) -> Duration {
    interval(LIMIT.load(Ordering::Relaxed), screen)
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
}
