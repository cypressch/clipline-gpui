//! 全局左键点击监听：点击「晾衣绳窗口之外」的空白区域也收起绳子。
//!
//! 用 WH_MOUSE_LL 低级鼠标钩子（独立线程 + 消息循环）。只在绳子可见时生效，
//! 并且会跳过落在本进程其它窗口（例如设置窗口）上的点击，避免误关。

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, SetWindowsHookExW, ShowWindow, TranslateMessage, WindowFromPoint,
    MSLLHOOKSTRUCT, MSG, SW_HIDE, WH_MOUSE_LL, WM_LBUTTONDOWN,
};

use crate::platform::hotkey;

/// 处理一次全局左键按下：判断是否点在绳子窗口之外。
fn handle_click(point: POINT) {
    let raw = hotkey::line_hwnd();
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        // 绳子已经收起时无需处理。
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        // 点在绳子窗口矩形内：交给窗口内部的「空白区域」逻辑处理。
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.bottom
        {
            return;
        }
        // 点在本进程的其它窗口（设置窗口等）上：保持绳子打开。
        let target = WindowFromPoint(point);
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return;
        }
        // 其余情况视为点到了绳子之外的空白/其它程序，收起绳子。
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// 单击复制要等多久才能确认「不是双击」。
///
/// 取系统的双击间隔（GET_DOUBLE_CLICK_TIME），但上限压在 300ms：
/// 系统把它调到 500–900（某些无障碍设置）时，等那么久才复制会显得卡；
/// 下限 120ms 防止手滑设置成极短值导致双击仍会顺序触发复制。
pub fn double_click_ms() -> u64 {
    clamp_double_click(unsafe { GetDoubleClickTime() } as u64)
}

/// 把系统双击间隔钳制到 [120, 300]；拆出来方便单测。
fn clamp_double_click(raw: u64) -> u64 {
    raw.clamp(120, 300)
}

/// 低级鼠标钩子回调：只关心左键按下，其余一律放行。
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == WM_LBUTTONDOWN {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        handle_click(info.pt);
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 在后台线程安装全局鼠标钩子并跑消息循环；安装失败只打印日志。
pub fn install() {
    std::thread::spawn(|| unsafe {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) {
            Ok(_hook) => {
                // 钩子句柄必须活到消息循环结束。
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            Err(err) => eprintln!("安装全局鼠标钩子失败：{err}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::clamp_double_click;

    /// 系统双击间隔必须被钳制到 [120, 300]：太小双击会连出两次复制，太大单击像卡住。
    #[test]
    fn double_click_is_clamped() {
        assert_eq!(clamp_double_click(0), 120);
        assert_eq!(clamp_double_click(500), 300);
        assert_eq!(clamp_double_click(900), 300);
        assert_eq!(clamp_double_click(220), 220);
    }
}
