#![allow(unsafe_op_in_unsafe_fn)]

//! 临时全局键盘钩子：设置页「改键」时抓取下一次组合键。
//!
//! 钩子只安装一次并常驻；不在抓取状态时原样放行，抓到时吞掉这次按键。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// 是否处于抓取状态。
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// 抓到的组合键（如 "Ctrl+Alt+F9"）。
static CAPTURED: Mutex<Option<String>> = Mutex::new(None);
/// 钩子是否已安装，避免重复安装。
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// 开始抓取一次组合键；重复调用会被忽略。
pub fn start() {
    *CAPTURED.lock().unwrap() = None;
    CAPTURING.store(true, Ordering::SeqCst);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| unsafe {
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0) {
            Ok(_hook) => {
                // 钩子句柄必须活到线程结束，这里一直跑消息循环。
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            Err(err) => {
                eprintln!("安装改键钩子失败：{err}");
                INSTALLED.store(false, Ordering::SeqCst);
                CAPTURING.store(false, Ordering::SeqCst);
            }
        }
    });
}

/// 读取抓取结果；没抓到返回 None。
pub fn poll() -> Option<String> {
    CAPTURED.lock().unwrap().clone()
}

/// 当前是否还在等按键（按 Esc 会取消，设置页据此退出等待状态）。
pub fn cancel() {
    CAPTURING.store(false, Ordering::SeqCst);
}

pub fn is_capturing() -> bool {
    CAPTURING.load(Ordering::SeqCst)
}

/// 把虚拟键码转成组合键里用的键名；不支持的键返回 None。
fn key_name(vk: u32) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) {
        return Some((vk as u8 as char).to_string());
    }
    if (0x30..=0x39).contains(&vk) {
        return Some((vk as u8 as char).to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("F{}", vk - 0x6F));
    }
    None
}

/// 低级键盘钩子：抓到一次组合键就写入结果。
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let key_down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
    if code >= 0 && key_down && CAPTURING.load(Ordering::SeqCst) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = info.vkCode;
        // Esc 取消抓取，避免用户点了「改键」又去干别的时把 Ctrl+S 这类组合吞掉。
        if vk == 0x1B {
            CAPTURING.store(false, Ordering::SeqCst);
            return LRESULT(1);
        }
        // 修饰键本身按下时继续等真正的按键。
        let is_modifier = matches!(vk, 16 | 17 | 18 | 91 | 92 | 160..=165);
        if !is_modifier {
            if let Some(key) = key_name(vk) {
                let mut combo = String::new();
                if GetKeyState(0x11) < 0 {
                    combo.push_str("Ctrl+");
                }
                if GetKeyState(0x12) < 0 {
                    combo.push_str("Alt+");
                }
                if GetKeyState(0x10) < 0 {
                    combo.push_str("Shift+");
                }
                if GetKeyState(0x5B) < 0 || GetKeyState(0x5C) < 0 {
                    combo.push_str("Win+");
                }
                combo.push_str(&key);
                // 必须有修饰键，否则会和普通打字冲突。
                if combo.contains('+') {
                    *CAPTURED.lock().unwrap() = Some(combo);
                    CAPTURING.store(false, Ordering::SeqCst);
                    return LRESULT(1);
                }
            }
        }
        // 没抓到有效组合（比如只按了 Esc）：保持抓取状态，继续等。
    }
    CallNextHookEx(None, code, wparam, lparam)
}
