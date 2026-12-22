#![allow(unsafe_op_in_unsafe_fn)]

//! 托盘图标与右键菜单。
//!
//! 独立线程 + 隐藏窗口 + Shell_NotifyIcon：左键显示/隐藏绳子，右键弹菜单。
//! 右键坐标提交给界面线程，在光标所在显示器打开主题菜单。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW,
    RegisterClassW, TranslateMessage, IDI_APPLICATION, WM_APP, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW,
};

use crate::hotkey;

/// 托盘回调消息号。
const WM_TRAY: u32 = WM_APP + 1;
/// 把字符串转成以 NUL 结尾的 UTF-16。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 显示 / 隐藏绳子窗口。
fn toggle_rope() {
    if crate::rope::send(crate::rope::RopeEvent::Toggle) {
        return;
    }
    let raw = hotkey::line_hwnd();
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    if crate::win_frame::rope_intent_shown() {
        crate::win_frame::hide_rope(hwnd);
    } else {
        crate::win_frame::show_rope(hwnd);
    }
}

/// 托盘窗口过程：左键切绳子，右键弹菜单。
unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            // 右键弹菜单，左键直接切换绳子。
            let event = lparam.0 as u32;
            if event == WM_RBUTTONUP {
                let mut cursor = POINT::default();
                if GetCursorPos(&mut cursor).is_ok() {
                    crate::rope::send(crate::rope::RopeEvent::TrayMenu(cursor.x, cursor.y));
                }
            } else if event == WM_LBUTTONUP {
                toggle_rope();
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 安装托盘图标；失败只打日志，不影响主功能。
pub fn install(tip: &str) {
    let tip = tip.to_string();
    std::thread::spawn(move || unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = wide("ClipLineTray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            eprintln!("创建托盘窗口失败");
            return;
        };
        let mut icon = crate::app_icon::app_icon();
        if icon.0.is_null() {
            icon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        }
        TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        // 提示文字最多 127 个字符 + NUL。
        for (slot, code) in data.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *slot = code;
        }
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            eprintln!("添加托盘图标失败");
            return;
        }
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    });
}

/// 可见菜单的句柄，用于让键盘钩子优先放行菜单输入。
static MENU_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn set_menu_hwnd(raw: isize) {
    MENU_HWND.store(raw, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn menu_has_focus() -> bool {
    let raw = MENU_HWND.load(std::sync::atomic::Ordering::Relaxed);
    raw != 0 && unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize == raw
    }
}

/// 托盘窗口句柄：用于设置里切换强调色后刷新图标。
static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// 按强调色刷新托盘图标（NIM_MODIFY）。
pub fn refresh_icon(accent: &str) {
    let raw = TRAY_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    let icon = crate::app_icon::app_icon_for(accent);
    if icon.0.is_null() {
        return;
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void),
        uID: 1,
        uFlags: NIF_ICON,
        hIcon: icon,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
    let _ = &mut data;
}
