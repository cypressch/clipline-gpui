//! 交给 Windows 外壳去做的两件事：用默认程序打开、在资源管理器里显示。
//!
//! 为什么放在 platform 而不是 line：这是 Win32 调用（ShellExecuteW / explorer.exe），
//! 按 docs/ARCHITECTURE.md 的分层规定只能出现在 platform 层。
//!
//! 为什么不用 GPUI 自己做：GPUI 没有「用默认程序打开」「在资源管理器中显示」这类能力，
//! 也不该有 —— 打开哪个程序、怎么选中、用什么图标，都是外壳说了算。

use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// 转成 Windows API 要的 UTF-16 宽字符串（带结尾 0）。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 用默认程序打开一个路径。
///
/// 对文件夹来说就是「在资源管理器里打开它」——用户要的「打开第一个文件夹」走这里。
pub fn open_path(path: &Path) -> Result<(), String> {
    let operation = wide("open");
    let target = wide(&path.display().to_string());
    let code = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 的返回值 > 32 才算成功（<= 32 是错误码，0 表示内存不足）。
    let code = code.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW 返回 {code}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 宽字符串转换：UTF-16 + 结尾 0（中文路径是这套转换的主要用途）。
    #[test]
    fn wide_strings_are_nul_terminated_utf16() {
        let wide_path = wide("D:\\素材\\中文名");
        assert_eq!(*wide_path.last().unwrap(), 0);
        assert_eq!(wide_path.len(), "D:\\素材\\中文名".encode_utf16().count() + 1);
        assert_eq!(wide("open"), vec![b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0]);
    }
}
