//! 浮窗的显示器工作区和 DPI，坐标为物理像素。

use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Clone, Debug)]
pub struct Monitor {
    pub raw: u64,
    pub id: String,
    pub work: (i32, i32, i32, i32),
    pub scale: f32,
}

fn describe(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of_val(&info) as u32;
    if !unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let (mut x, mut y) = (96, 96);
    let _ = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    let work = info.monitorInfo.rcWork;
    let end = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
    Some(Monitor {
        raw: handle.0 as u64,
        id: String::from_utf16_lossy(&info.szDevice[..end]),
        work: (work.left, work.top, work.right - work.left, work.bottom - work.top),
        scale: x.max(1) as f32 / 96.,
    })
}

pub fn at_point((x, y): (i32, i32)) -> Option<Monitor> {
    describe(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

pub fn for_window(raw: isize) -> Option<Monitor> {
    let hwnd = windows::Win32::Foundation::HWND(raw as *mut _);
    describe(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

pub fn by_id(id: &str) -> Option<Monitor> {
    unsafe extern "system" fn collect(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        monitors.extend(describe(handle));
        true.into()
    }
    let mut monitors: Vec<Monitor> = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut monitors as *mut Vec<Monitor> as isize))
    };
    monitors.into_iter().find(|monitor| monitor.id == id)
}
