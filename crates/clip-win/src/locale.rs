//! 查询 Windows 的默认界面语言。

use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// 系统 UI 语言是否中文（主语言 ID 为 0x04）。
pub fn system_is_chinese() -> bool {
    let id = unsafe { GetUserDefaultUILanguage() };
    (id & 0x3FF) == 0x04
}
