//! 查询屏幕刷新率并计算原生与界面动画的帧间隔。

use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;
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

pub fn screen_hz(hwnd: HWND) -> Option<u32> {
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

pub fn interval(limit: u16, screen: Option<u32>) -> Duration {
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
