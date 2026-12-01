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

/// 用系统看图器打开一张图片。
///
/// 压缩后落盘的是 WebP，而老系统的「照片」可能不认。所以 WebP 先解成 PNG
/// 落到临时目录再交给外壳——看图是只读行为，临时文件下次启动顺手清。
pub fn open_image(path: &Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "webp" {
        return open_path(path);
    }
    let target = decodable_copy(path)?;
    open_path(&target)
}

/// 清掉上次看图时解出来的临时 PNG（启动时调一次；正在用的那份删不掉也无所谓）。
pub fn clean_decoded_copies() {
    let dir = std::env::temp_dir().join("clipline-open");
    if dir.is_dir() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 把 WebP 解成 PNG 放到临时目录，返回那份 PNG 的路径。
///
/// 失败（读不出来、写不进去）就退回原文件：能不能打开交给外壳。
fn decodable_copy(path: &Path) -> Result<std::path::PathBuf, String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(path.to_path_buf());
    };
    let Ok(image) = image::load_from_memory(&bytes) else {
        return Ok(path.to_path_buf());
    };
    let dir = std::env::temp_dir().join("clipline-open");
    if std::fs::create_dir_all(&dir).is_err() {
        return Ok(path.to_path_buf());
    }
    // 名字带内容指纹：同一张图反复打开不必重复解码写盘。
    let stem = crate::storage::db::asset::sha256_hex(&bytes);
    let target = dir.join(format!("{}.png", &stem[..16]));
    if !target.exists() {
        let mut buffer = std::io::Cursor::new(Vec::new());
        if image.write_to(&mut buffer, image::ImageFormat::Png).is_err() {
            return Ok(path.to_path_buf());
        }
        if std::fs::write(&target, buffer.into_inner()).is_err() {
            return Ok(path.to_path_buf());
        }
    }
    Ok(target)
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
