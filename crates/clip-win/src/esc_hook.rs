#![allow(unsafe_op_in_unsafe_fn)]

//! 绳窗按键监听：处理 Esc、预览和绳窗快捷键。
//!
//! 覆盖层默认不抢焦点，通过现有 WH_KEYBOARD_LL 键盘钩子处理绳窗按键。
//! 只在绳子可见时生效，收起后吞掉这次 Esc，避免同一个按键再去影响前台程序。

use clip_store::settings::{Settings, Shortcut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_LWIN, VK_RWIN, VK_CONTROL, VK_INSERT, VK_MENU, VK_SHIFT, VK_V,
    VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
    VK_OEM_PLUS, VK_OEM_MINUS, VK_ADD, VK_SUBTRACT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW, IsWindowVisible, SetWindowsHookExW,
    TranslateMessage, WindowFromPoint, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::{hotkey, rope::{self, RopeEvent}};

type LocalBinding = Option<(u32, u32)>;
static SHORTCUTS: Mutex<[LocalBinding; Shortcut::LOCAL.len()]> = Mutex::new([None; Shortcut::LOCAL.len()]);
static SHORTCUT_HELD: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

/// 设置更新后一次编译组合键，钩子只比较虚拟键码和修饰位。
pub fn configure_shortcuts(settings: &Settings) {
    *SHORTCUTS.lock().unwrap() = Shortcut::LOCAL.map(|action| {
        let spec = action.binding(settings);
        if !validate_shortcut(action, spec, settings) {
            return None;
        }
        hotkey::parse(spec).map(|(mods, key)| (mods.0, key))
    });
}

/// 检查绳窗操作与呼出键、其他操作及当前粘贴槽位的重复绑定。
pub fn validate_shortcut(action: Shortcut, spec: &str, settings: &Settings) -> bool {
    let Some(binding) = hotkey::parse(spec) else { return false; };
    binding.0.0 != 0
        && binding.0.0.count_ones() as usize + 1 == spec.split('+').count()
        && Shortcut::ALL.iter().all(|other| *other == action || hotkey::parse(other.binding(settings)) != Some(binding))
        && (!settings.quick_paste || settings.quick_bindings().iter().all(|key| hotkey::parse(key) != Some(binding)))
}

/// 绳窗不抢前台。复用已有键盘钩子，在绳窗显示期间才接管匹配的组合键。
fn handle_rope_shortcut(key: u32, message: u32) -> bool {
    let Some(held) = SHORTCUT_HELD.get(key as usize) else { return false; };
    if matches!(message, WM_KEYUP | WM_SYSKEYUP) {
        return held.swap(false, Ordering::Relaxed);
    }
    if held.load(Ordering::Relaxed) {
        return true;
    }
    if !crate::win_frame::rope_intent_shown() || crate::hotkey_capture::is_capturing()
        || crate::hooks::preview::is_open() || MENU_OPEN.load(Ordering::Relaxed)
    {
        return false;
    }
    let raw = hotkey::line_hwnd();
    let foreground = unsafe { GetForegroundWindow().0 as isize };
    if raw == 0 || !unsafe { IsWindowVisible(HWND(raw as _)).as_bool() }
        || (foreground != raw && crate::win_frame::is_own_window_alive(foreground))
    {
        return false;
    }
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk.into()) < 0 };
    let mut mods = 0;
    for (pressed, flag) in [
        (down(VK_CONTROL.0), MOD_CONTROL),
        (down(VK_SHIFT.0), MOD_SHIFT),
        (down(VK_MENU.0), MOD_ALT),
        (down(VK_LWIN.0) || down(VK_RWIN.0), MOD_WIN),
    ] {
        if pressed {
            mods |= flag.0;
        }
    }
    if mods == 0 {
        return false;
    }
    let Ok(bindings) = SHORTCUTS.try_lock() else { return false; };
    let Some(index) = bindings.iter().position(|binding| *binding == Some((mods, key))) else { return false; };
    if rope::send(RopeEvent::Shortcut(Shortcut::LOCAL[index])) {
        held.store(true, Ordering::Relaxed);
        return true;
    }
    false
}

/// 空格预览请求：钩子线程置位，界面线程 300ms 轮询消费。
static PASTE_HELD: AtomicBool = AtomicBool::new(false);
static SPACE_HELD: AtomicBool = AtomicBool::new(false);
static TAB_HELD: AtomicBool = AtomicBool::new(false);
static SPACE_PREVIEW: AtomicBool = AtomicBool::new(false);
/// Esc 请求：钩子线程只置位，由界面线程按图层从最上层开始关闭。
static ESCAPE_PRESSED: AtomicBool = AtomicBool::new(false);
static ESCAPE_HELD: AtomicBool = AtomicBool::new(false);
static PAPER_HWND: AtomicIsize = AtomicIsize::new(0);
static PAPER_INTERACTING: AtomicBool = AtomicBool::new(false);

pub fn register_paper(hwnd: isize) {
    PAPER_INTERACTING.store(false, Ordering::Relaxed);
    PAPER_HWND.store(hwnd, Ordering::Relaxed);
}

pub fn unregister_paper(hwnd: isize) {
    let _ = PAPER_HWND.compare_exchange(hwnd, 0, Ordering::Relaxed, Ordering::Relaxed);
}

pub fn paper_interacting(interacting: bool) {
    PAPER_INTERACTING.store(interacting, Ordering::Relaxed);
}
/// 搜索框是否处于聚焦状态（由界面线程同步），聚焦时空格正常输入，不触发预览。
static SEARCH_FOCUSED: AtomicBool = AtomicBool::new(false);
static SEARCH_ACTIVE: AtomicBool = AtomicBool::new(false);
static HIT_STEPS: AtomicI32 = AtomicI32::new(0);

pub fn set_search_active(active: bool) {
    SEARCH_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn take_hit_steps() -> i32 {
    HIT_STEPS.swap(0, Ordering::Relaxed)
}
/// 右键菜单是否打开：打开期间 ↑↓ / ↵ / Del 归菜单，不再传给前台程序。
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// 菜单按键请求（虚拟键码，0 = 无）：钩子线程写入，界面线程在 render 里取走。
static MENU_KEY: AtomicI32 = AtomicI32::new(0);

/// 预览卡的缩放键请求（虚拟键码，0 = 无）：钩子线程写入，预览窗取走。
static PREVIEW_KEY: AtomicI32 = AtomicI32::new(0);

/// 取走一次预览卡的缩放键；没有就返回 None。
pub fn take_preview_key() -> Option<i32> {
    let key = PREVIEW_KEY.swap(0, Ordering::Relaxed);
    (key != 0).then_some(key)
}

/// 界面线程同步右键菜单开关（钩子线程据此决定要不要拦上下/回车/删除）。
pub fn set_menu_open(open: bool) {
    MENU_OPEN.store(open, Ordering::Relaxed);
}

/// 取走一次菜单按键（虚拟键码）；没有就返回 None。
pub fn menu_key_pending() -> bool {
    MENU_KEY.load(Ordering::Relaxed) != 0
}

pub fn take_menu_key() -> Option<i32> {
    let key = MENU_KEY.swap(0, Ordering::Relaxed);
    (key != 0).then_some(key)
}

/// 界面线程同步搜索框聚焦状态（钩子线程据此判断空格要不要吞掉）。
pub fn set_search_focused(focused: bool) {
    SEARCH_FOCUSED.store(focused, Ordering::Relaxed);
}

/// 取走一次 Esc 请求。
pub fn take_escape() -> bool {
    ESCAPE_PRESSED.swap(false, Ordering::Relaxed)
}

/// 直接收起绳子（Esc 关完所有浮层后由界面线程调用）。
pub fn hide_rope() {
    hide_rope_if_visible();
}

/// 取走一次空格预览请求。
pub fn take_space_preview() -> bool {
    SPACE_PREVIEW.swap(false, Ordering::Relaxed)
}

/// 鼠标是否正压在绳子窗口上（只在悬停绳子时响应空格，避免抢别的程序的空格）。
fn cursor_over_rope(hwnd: HWND) -> bool {
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return false;
        }
        WindowFromPoint(cursor) == hwnd
    }
}

/// 尝试收起绳子；返回是否真的收起了（用来决定要不要吞掉这次按键）。
fn hide_rope_if_visible() -> bool {
    let raw = hotkey::line_hwnd();
    if raw == 0 || !crate::win_frame::rope_intent_shown() {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        // 收起也走同一段动画（往上收），滑完才真正隐藏。
        crate::win_frame::hide_rope(hwnd);
        true
    }
}

/// 按图层和窗口状态分发匹配的按键，其余放行。
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let message = wparam.0 as u32;
    if code >= 0 && matches!(message, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP) {
        let key = (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode;
        if handle_rope_shortcut(key, message) {
            return LRESULT(1);
        }
    }
    if code >= 0 && matches!(wparam.0 as u32, WM_KEYDOWN | WM_KEYUP) {
        let key = (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode;
        let held = match key {
            0x20 => Some(&SPACE_HELD),
            0x09 => Some(&TAB_HELD),
            _ => None,
        };
        if let Some(held) = held.filter(|h| h.load(Ordering::Relaxed)) {
            if message == WM_KEYUP { held.store(false, Ordering::Relaxed); }
            return LRESULT(1);
        }
        if key == u32::from(VK_ESCAPE.0) && wparam.0 as u32 == WM_KEYUP
            && ESCAPE_HELD.swap(false, Ordering::Relaxed)
        {
            return LRESULT(1);
        }
        if key == u32::from(VK_V.0) || key == u32::from(VK_INSERT.0) {
            if wparam.0 as u32 == WM_KEYUP {
                PASTE_HELD.store(false, Ordering::Relaxed);
            } else if GetAsyncKeyState(VK_MENU.0.into()) >= 0 &&
                ((key == u32::from(VK_V.0) && GetAsyncKeyState(VK_CONTROL.0.into()) < 0)
                || (key == u32::from(VK_INSERT.0) && GetAsyncKeyState(VK_SHIFT.0.into()) < 0))
                && !PASTE_HELD.swap(true, Ordering::Relaxed) {
                // 只回馈粘贴快捷键，不吞键，不观察目标应用的内容。
                crate::hooks::notify::paste();
            }
        }
    }
    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN {
        if crate::tray::menu_has_focus() {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let paper = PAPER_HWND.load(Ordering::Relaxed);
        if paper != 0 && GetForegroundWindow().0 as isize == paper {
            if info.vkCode == VK_ESCAPE.0 as u32 {
                if ESCAPE_HELD.load(Ordering::Relaxed) || PAPER_INTERACTING.load(Ordering::Relaxed) {
                    ESCAPE_HELD.store(true, Ordering::Relaxed);
                    return LRESULT(1);
                }
                // 向 GPUI 交付一次原始按键，键盘自动重复不触发第二次放弃。
                ESCAPE_HELD.store(true, Ordering::Relaxed);
            }
            return CallNextHookEx(None, code, wparam, lparam);
        }
        if info.vkCode == VK_ESCAPE.0 as u32 {
            // 每次物理按下只关一层；不把同一个 Esc 交给输入框或前台程序。
            let hwnd = HWND(hotkey::line_hwnd() as *mut core::ffi::c_void);
            if ESCAPE_HELD.load(Ordering::Relaxed) {
                return LRESULT(1);
            }
            if crate::hooks::preview::is_open()
                || (crate::win_frame::rope_intent_shown() && IsWindowVisible(hwnd).as_bool())
            {
                ESCAPE_HELD.store(true, Ordering::Relaxed);
                ESCAPE_PRESSED.store(true, Ordering::Relaxed);
                crate::input_wake::post(hwnd.0 as isize);
                return LRESULT(1);
            }
        }
        // 空格：鼠标在绳子上且搜索框没聚焦时，请求预览并吞掉这次空格，
        // 避免空格同时被搜索框吃掉、给搜索词里塞空格。
        if info.vkCode == VK_SPACE.0 as u32 {
            if crate::hooks::preview::is_open() {
                SPACE_HELD.store(true, Ordering::Relaxed);
                SPACE_PREVIEW.store(true, Ordering::Relaxed);
                crate::input_wake::post(hotkey::line_hwnd());
                return LRESULT(1);
            }
            let raw = hotkey::line_hwnd();
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                unsafe {
                    if IsWindowVisible(hwnd).as_bool()
                        && cursor_over_rope(hwnd)
                        && !SEARCH_FOCUSED.load(Ordering::Relaxed)
                    {
                        SPACE_HELD.store(true, Ordering::Relaxed);
                        SPACE_PREVIEW.store(true, Ordering::Relaxed);
                        crate::input_wake::post(raw);
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    // 预览卡开着时：`=` / `-` / `0` 归它（缩放 / 回适应）。
    //
    // 预览窗不一定拿得到焦点（前台被别的程序占着时 Windows 不肯让它抢），
    // 所以缩放键和 Esc / 空格一样走低级键盘钩子，由预览卡自己去取。
    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN && crate::hooks::preview::is_open() {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = info.vkCode;
        let tab = vk == 0x09 && [0x10, 0x11, 0x12, 0x5B, 0x5C].into_iter().all(|k| GetAsyncKeyState(k) >= 0);
        if tab { TAB_HELD.store(true, Ordering::Relaxed); }
        if tab || vk == VK_OEM_PLUS.0 as u32
            || vk == VK_ADD.0 as u32
            || vk == VK_OEM_MINUS.0 as u32
            || vk == VK_SUBTRACT.0 as u32
            || vk == '0' as u32
            // 方向键：放大后平移（键盘是这扇窗唯一能稳定收到的手势，鼠标要抢焦点）。
            || vk == VK_LEFT.0 as u32
            || vk == VK_RIGHT.0 as u32
            || vk == VK_UP.0 as u32
            || vk == VK_DOWN.0 as u32
        {
            PREVIEW_KEY.store(vk as i32, Ordering::Relaxed);
            crate::input_wake::post(crate::hooks::preview::open_hwnd().unwrap_or_default());
            return LRESULT(1);
        }
    }
    // 右键菜单打开时：上下选行 / 回车执行 / Del 删除。
    // 绳子窗口不抢焦点，这几个键只能在这里拦，拦到的这一次也不再传给前台程序。
    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN && MENU_OPEN.load(Ordering::Relaxed) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = info.vkCode;
        if vk == VK_UP.0 as u32
            || vk == VK_DOWN.0 as u32
            || vk == VK_RETURN.0 as u32
            || vk == VK_LEFT.0 as u32
            || vk == VK_RIGHT.0 as u32
            || vk == VK_DELETE.0 as u32
        {
            MENU_KEY.store(vk as i32, Ordering::Relaxed);
            crate::input_wake::post(hotkey::line_hwnd());
            return LRESULT(1);
        }
    }
    if code >= 0 && wparam.0 as u32 == WM_KEYDOWN && SEARCH_ACTIVE.load(Ordering::Relaxed) {
        let vk = (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode;
        let hwnd = HWND(hotkey::line_hwnd() as *mut core::ffi::c_void);
        if (vk == VK_UP.0 as u32 || vk == VK_DOWN.0 as u32)
            && IsWindowVisible(hwnd).as_bool()
            && (SEARCH_FOCUSED.load(Ordering::Relaxed) || cursor_over_rope(hwnd))
            && GetAsyncKeyState(VK_CONTROL.0.into()) >= 0
            && GetAsyncKeyState(VK_SHIFT.0.into()) >= 0
            && GetAsyncKeyState(VK_MENU.0.into()) >= 0
        {
            HIT_STEPS.fetch_add(if vk == VK_UP.0 as u32 { -1 } else { 1 }, Ordering::Relaxed);
            crate::input_wake::post(hwnd.0 as isize);
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// 安装全局键盘钩子并跑消息循环；安装失败只打印日志。
pub fn install() {
    std::thread::spawn(|| unsafe {
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0) {
            Ok(_hook) => {
                // 钩子句柄必须活到消息循环结束。
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            Err(err) => eprintln!("安装全局键盘钩子失败：{err}"),
        }
    });
}