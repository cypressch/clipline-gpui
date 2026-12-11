//! 把卡片编码成 Windows 剪贴板格式并写回。

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};

use super::cache::mark_suppressed;
use super::read::hash_image;

/// 把文本写回剪贴板（点击文字 / 链接 / 颜色卡）。
pub fn copy_text(text: &str) -> Result<(), String> {
    write_text(text)
}

/// 把文件列表写回剪贴板（点击文件卡），使用 CF_HDROP。
pub fn copy_files(paths: &[PathBuf]) -> Result<(), String> {
    write_paths(paths, None)
}

/// 把图片写回剪贴板（点击图片卡）：从落盘文件读回（PNG / JPEG / WebP 都认），编码成 CF_DIB。
pub fn copy_image(path: &std::path::Path) -> Result<(), String> {
    let image = image::open(path)
        .map_err(|err| format!("读取图片失败：{err}"))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("图片尺寸为 0".to_string());
    }
    // 先拼 40 字节的 BITMAPINFOHEADER，再按 BGRA、自下而上排列像素。
    let mut dib = Vec::with_capacity(40 + (width * height * 4) as usize);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(width * height * 4).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for y in (0..height).rev() {
        for x in 0..width {
            let pixel = image.get_pixel(x, y);
            dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    let signature = hash_image(image.as_raw());
    write_formats(&[(CF_DIB.0 as u32, &dib)], format!("img:{signature}"))
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = GlobalFree(Some(self.0));
            }
        }
    }
}
impl Block {
    fn new(bytes: &[u8]) -> Result<Self, String> {
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?);
            let ptr = GlobalLock(block.0).cast::<u8>();
            if ptr.is_null() {
                return Err("锁定剪贴板内存失败".into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            let _ = GlobalUnlock(block.0);
            Ok(block)
        }
    }
}

fn write_formats(formats: &[(u32, &[u8])], signature: String) -> Result<(), String> {
    let mut blocks = formats
        .iter()
        .map(|(_, bytes)| Block::new(bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let raw = crate::hotkey::line_hwnd();
    unsafe {
        OpenClipboard((raw != 0).then_some(HWND(raw as _))).map_err(|e| e.to_string())?;
        let _guard = ClipboardGuard;
        EmptyClipboard().map_err(|e| e.to_string())?;
        for ((format, _), block) in formats.iter().zip(&mut blocks) {
            SetClipboardData(*format, Some(HANDLE(block.0.0))).map_err(|e| e.to_string())?;
            block.0 = HGLOBAL::default();
        }
        mark_suppressed(signature);
    }
    Ok(())
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

pub(super) fn write_text(text: &str) -> Result<(), String> {
    write_formats(
        &[(CF_UNICODETEXT.0 as u32, &text_bytes(text))],
        format!("txt:{text}"),
    )
}

pub(super) fn write_paths(paths: &[PathBuf], text: Option<&str>) -> Result<(), String> {
    if paths.is_empty() {
        return Err("文件列表为空".into());
    }
    // DROPFILES: 20 字节头，pFiles=20，fWide=1。
    let mut drop = vec![0; 20];
    drop[0] = 20;
    drop[16] = 1;
    for path in paths {
        drop.extend(
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .flat_map(u16::to_le_bytes),
        );
    }
    drop.extend([0, 0]);
    let text = text.map(text_bytes);
    let mut formats = vec![(CF_HDROP.0 as u32, drop.as_slice())];
    if let Some(text) = &text {
        formats.push((CF_UNICODETEXT.0 as u32, text.as_slice()));
    }
    let signature = paths
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("|");
    write_formats(&formats, format!("file:{signature}"))
}
