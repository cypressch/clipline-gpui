//! 查询屏幕刷新率并计算原生动画的帧间隔。

use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
    HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
};
use windows::core::PCWSTR;

use clip_core::cadence::frame_interval;

/// 查询窗口所在屏幕的刷新率。
pub fn window_hz(window: &(impl raw_window_handle::HasWindowHandle + ?Sized)) -> Option<u32> {
    crate::win_frame::hwnd_of(window).ok().and_then(screen_hz)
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

/// 原生窗口动画不走 GPUI；开始时用实际落位屏幕取一次当前模式。
pub fn native_interval(hwnd: HWND) -> Duration {
    frame_interval(screen_hz(hwnd))
}

pub fn monitor_interval(monitor: HMONITOR) -> Duration {
    frame_interval(monitor_hz(monitor))
}
