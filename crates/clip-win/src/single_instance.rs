//! 单实例：用命名互斥体保证同时只有一个 ClipLine 进程。
//!
//! 第二个实例启动时直接退出，避免出现两根绳子抢同一个全局快捷键。

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

/// 持有互斥体句柄，保证它在进程生命周期内不被关闭。
static MUTEX: OnceLock<isize> = OnceLock::new();

/// 把字符串转成以 NUL 结尾的 UTF-16。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 尝试获取单实例锁；已经有实例在运行时返回 false。
pub fn acquire() -> bool {
    let name = wide("Local\\ClipLineGPUI.SingleInstance");
    unsafe {
        match CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                // CreateMutexW 成功也可能表示「已存在」，要用 GetLastError 区分。
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    false
                } else {
                    let _ = MUTEX.set(handle.0 as isize);
                    true
                }
            }
            // 创建失败时放行，优先保证应用能启动。
            Err(_) => true,
        }
    }
}
