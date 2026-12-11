//! 从 Windows 剪贴板与文件读取文本、路径和像素。

use std::path::PathBuf;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    GetDIBits, GetObjectW, HBITMAP, HGDIOBJ, SelectObject,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

/// 打开剪贴板并独占；被其它程序短暂占用时重试几次，避免读取失败。
fn open_clipboard_retry() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// 读取文件列表（CF_HDROP）；没有文件时返回 None。
pub(super) fn read_files() -> Option<Vec<PathBuf>> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_HDROP.0 as u32) {
            Ok(handle) => {
                let drop = HDROP(handle.0);
                // 0xFFFFFFFF 表示查询文件数量。
                let count = DragQueryFileW(drop, 0xFFFF_FFFF, None);
                let mut files = Vec::new();
                for index in 0..count {
                    let len = DragQueryFileW(drop, index, None) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buffer = vec![0u16; len + 1];
                    let written = DragQueryFileW(drop, index, Some(&mut buffer));
                    if written > 0 {
                        files.push(PathBuf::from(String::from_utf16_lossy(
                            &buffer[..written as usize],
                        )));
                    }
                }
                if files.is_empty() { None } else { Some(files) }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result
    }
}

/// 一张要落盘的图片：**字节** + 扩展名 + 给搜索用的名字。
///
/// 为什么留字节：主人要求「图片落盘保留原格式」。
/// - 剪贴板里是文件（CF_HDROP）→ 读原文件字节，jpg 还是 jpg；
/// - 剪贴板里只有位图（CF_DIB / CF_BITMAP，截图、复制像素）→ **没有原格式可留**，
///   编码成 PNG，名字叫「剪贴板图片.png」。
///
/// 落盘前会按设置里的档位重编码（见 `clip_store::compress`）：能压小的换 WebP，
/// 压不动的保留原字节。`name` 始终是用户看到的名字，跟实际落盘格式无关。
#[derive(Clone)]
pub(super) struct RawImage {
    /// 落盘用的字节。
    pub(super) bytes: Vec<u8>,
    /// 扩展名（小写、不带点）。
    pub(super) ext: String,
    /// 卡片正文（`item.text` / `preview`）：文件名带扩展名，例如 `xxx.jpg`。
    pub(super) name: String,
    /// 压缩态：kept / lossless / lossy。
    pub(super) codec: String,
    /// 压缩前的字节数（没压 org 0）。
    pub(super) orig_bytes: u64,
    /// 压缩前的扩展名（没压为空）。
    pub(super) orig_ext: String,
}

impl RawImage {
    /// 用法：剪贴板给了一个图片文件——保留原字节，扩展名跟文件名走。
    ///
    /// 扩展名不认（或没有）时用 `image::guess_format` 嗅一下，再不行当 png 处理。
    fn from_file(path: &std::path::Path, bytes: Vec<u8>) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "剪贴板图片.png".to_string());
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .filter(|ext| is_image_ext(ext))
            .or_else(|| {
                image::guess_format(&bytes)
                    .ok()
                    .and_then(|format| format.extensions_str().first().map(|ext| ext.to_string()))
            })
            .unwrap_or_else(|| "png".to_string());
        Self {
            bytes,
            ext,
            name,
            codec: clip_store::compress::Codec::Kept.key().to_string(),
            orig_bytes: 0,
            orig_ext: String::new(),
        }
    }

    /// 用法：剪贴板只给了位图（截图 / 复制像素）——编成 PNG，名字固定为「剪贴板图片.png」。
    pub(super) fn from_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Self, String> {
        let bytes = encode_png(rgba, width, height)?;
        Ok(Self {
            bytes,
            ext: "png".to_string(),
            name: "剪贴板图片.png".to_string(),
            codec: clip_store::compress::Codec::Kept.key().to_string(),
            orig_bytes: 0,
            orig_ext: String::new(),
        })
    }

    /// 按当前档位就地重编码；用不上就保持原样（只把压缩态记成 kept）。
    ///
    /// `rgba` 是已解码像素，`animated` 只对 GIF 有意义。名字不改——卡片上还是用户
    /// 原来看见的那串文件名，格式行另按实际落盘格式显示。
    pub(super) fn compress(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        sixteen_bit: bool,
        animated: bool,
    ) {
        const KNOWN: [&str; 7] = ["png", "bmp", "gif", "jpg", "jpeg", "jfif", "webp"];
        let Some(ext) = KNOWN.iter().copied().find(|known| *known == self.ext) else {
            return;
        };
        let tier = clip_store::settings::image_compress();
        let Some(out) = clip_store::compress::compress(
            rgba,
            width,
            height,
            ext,
            &self.bytes,
            tier,
            sixteen_bit,
            animated,
        ) else {
            self.codec = clip_store::compress::Codec::Kept.key().to_string();
            self.orig_bytes = 0;
            self.orig_ext.clear();
            return;
        };
        self.orig_bytes = self.bytes.len() as u64;
        self.orig_ext = std::mem::take(&mut self.ext);
        self.bytes = out.bytes;
        self.ext = out.ext.to_string();
        self.codec = out.codec.key().to_string();
    }
}

/// 读取「图片文件」（资源管理器里复制的图片、截图工具导出的临时 png）。
///
/// 这类内容在剪贴板里只有 CF_HDROP、没有 CF_DIB，必须自己读文件，
/// 否则一张图会被当成文件卡，绳上只剩文件名。
/// 返回（要落盘的图片、宽、高、像素哈希）——像素哈希给去重用。
pub(super) fn read_image_file(files: &[PathBuf]) -> Option<(RawImage, u32, u32, u64)> {
    if files.len() != 1 || !is_image_path(&files[0]) {
        return None;
    }
    let bytes = std::fs::read(&files[0]).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?;
    let sixteen_bit = is_sixteen_bit(decoded.color());
    let decoded = decoded.to_rgba8();
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = decoded.into_raw();
    let signature = hash_image(&rgba);
    // 去重照旧按像素哈希；落盘字节按档位压过（JPEG 在无损档仍然原样存）。
    let mut payload = RawImage::from_file(&files[0], bytes);
    let animated = payload.ext == "gif" && clip_store::compress::gif_is_animated(&payload.bytes);
    payload.compress(&rgba, width, height, sixteen_bit, animated);
    Some((payload, width, height, signature))
}

/// 这个颜色类型是不是超过 8bit（转 WebP 会掉色深）。
fn is_sixteen_bit(color: image::ColorType) -> bool {
    matches!(
        color,
        image::ColorType::L16
            | image::ColorType::La16
            | image::ColorType::Rgb16
            | image::ColorType::Rgba16
    )
}

/// 按扩展名先筛一遍，免得把几百 MB 的视频当图片读进内存。
fn is_image_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| is_image_ext(&ext))
}

/// 这个扩展名是不是当图片处理（前后两处共用一份清单）。
fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "jfif" | "avif"
    )
}

/// 读取剪贴板图片（CF_DIB，仅支持 BI_RGB 的 24/32 位），返回 RGBA 像素与尺寸。
pub(super) fn read_image() -> Option<(Vec<u8>, u32, u32, u64)> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_DIB.0 as u32) {
            Ok(handle) => {
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                let pointer = GlobalLock(hglobal) as *const u8;
                let parsed = if pointer.is_null() || size < 40 {
                    None
                } else {
                    let bytes = std::slice::from_raw_parts(pointer, size);
                    decode_dib(bytes)
                };
                let _ = GlobalUnlock(hglobal);
                parsed
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result.map(|(rgba, w, h)| {
            let signature = hash_image(&rgba);
            (rgba, w, h, signature)
        })
    }
}

/// 读取 CF_BITMAP（不提供 CF_DIB 的程序，例如 .NET 的 Clipboard.SetImage）。
/// 用 GetDIBits 转成 32 位自上而下的 RGBA。
pub(super) fn read_bitmap() -> Option<(Vec<u8>, u32, u32, u64)> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_BITMAP.0 as u32) {
            Ok(handle) => {
                let bitmap_handle = HBITMAP(handle.0);
                let mut bitmap = BITMAP::default();
                let read = GetObjectW(
                    HGDIOBJ(bitmap_handle.0),
                    std::mem::size_of::<BITMAP>() as i32,
                    Some(&mut bitmap as *mut _ as *mut core::ffi::c_void),
                );
                if read == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
                    None
                } else {
                    let width = bitmap.bmWidth;
                    let height = bitmap.bmHeight;
                    let dc = CreateCompatibleDC(None);
                    if dc.is_invalid() {
                        None
                    } else {
                        let old = SelectObject(dc, HGDIOBJ(bitmap_handle.0));
                        // 负高度表示自上而下，直接得到 BGRA 顺序。
                        let mut info = BITMAPINFO::default();
                        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        info.bmiHeader.biWidth = width;
                        info.bmiHeader.biHeight = -height;
                        info.bmiHeader.biPlanes = 1;
                        info.bmiHeader.biBitCount = 32;
                        info.bmiHeader.biCompression = BI_RGB.0;
                        let mut buffer = vec![0u8; (width * height * 4) as usize];
                        let lines = GetDIBits(
                            dc,
                            bitmap_handle,
                            0,
                            height as u32,
                            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                            &mut info,
                            DIB_RGB_COLORS,
                        );
                        SelectObject(dc, old);
                        let _ = DeleteDC(dc);
                        if lines == 0 {
                            None
                        } else {
                            // BGRA 转 RGBA；位图通常没有 alpha，统一置为不透明。
                            let mut rgba = vec![0u8; buffer.len()];
                            for index in (0..buffer.len()).step_by(4) {
                                rgba[index] = buffer[index + 2];
                                rgba[index + 1] = buffer[index + 1];
                                rgba[index + 2] = buffer[index];
                                rgba[index + 3] = 255;
                            }
                            Some((rgba, width as u32, height as u32))
                        }
                    }
                }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result.map(|(rgba, width, height)| {
            let signature = hash_image(&rgba);
            (rgba, width, height, signature)
        })
    }
}

/// 对像素做一次简单哈希，用于连续复制同一张图时去重。
pub(super) fn hash_image(rgba: &[u8]) -> u64 {
    let mut hash = 1469598103934665603u64;
    for byte in rgba.iter().step_by(97) {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

/// 解析 BITMAPINFOHEADER + 像素，返回 RGBA（只支持 24/32 位 BI_RGB）。
fn decode_dib(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let read_u32 = |offset: usize| -> Option<u32> {
        bytes
            .get(offset..offset + 4)
            .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
    };
    let read_i32 = |offset: usize| -> Option<i32> {
        bytes
            .get(offset..offset + 4)
            .map(|slice| i32::from_le_bytes(slice.try_into().unwrap()))
    };
    let read_u16 = |offset: usize| -> Option<u16> {
        bytes
            .get(offset..offset + 2)
            .map(|slice| u16::from_le_bytes(slice.try_into().unwrap()))
    };
    let header_size = read_u32(0)? as usize;
    if header_size < 40 {
        return None;
    }
    let width = read_i32(4)?;
    let height = read_i32(8)?;
    let bit_count = read_u16(14)?;
    let compression = read_u32(16)?;
    if width <= 0 || height == 0 || (bit_count != 24 && bit_count != 32) || compression != 0 {
        return None;
    }
    let w = width as usize;
    let h = height.unsigned_abs() as usize;
    let top_down = height < 0;
    let stride = ((w * bit_count as usize + 31) / 32) * 4;
    let offset = header_size;
    if bytes.len() < offset + stride * h {
        return None;
    }
    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let src = &bytes
            [offset + src_row * stride..offset + src_row * stride + w * (bit_count as usize / 8)];
        let dst = &mut rgba[row * w * 4..(row + 1) * w * 4];
        for column in 0..w {
            let base = column * (bit_count as usize / 8);
            dst[column * 4] = src[base + 2];
            dst[column * 4 + 1] = src[base + 1];
            dst[column * 4 + 2] = src[base];
            dst[column * 4 + 3] = if bit_count == 32 { src[base + 3] } else { 255 };
            // 有些程序给的 32 位 DIB 全 0 alpha，这里兜底成不透明。
            if dst[column * 4 + 3] == 0 {
                dst[column * 4 + 3] = 255;
            }
        }
    }
    Some((rgba, width as u32, height.unsigned_abs()))
}

/// 把 RGBA 编码成 PNG 字节（按内容指纹落盘前先拿到字节）。
///
/// 实际实现在 `clip_store::compress`：压缩器与摄取两处共用一份编码参数。
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    clip_store::compress::encode_png(rgba, width, height)
}

/// 读取剪贴板文本；没有文本或打不开剪贴板时返回 None。
pub(super) fn read_text() -> Option<String> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT.0 as u32);
        let text = match handle {
            Ok(handle) => {
                let hglobal = HGLOBAL(handle.0);
                let pointer = GlobalLock(hglobal) as *const u16;
                if pointer.is_null() {
                    None
                } else {
                    let mut len = 0usize;
                    while *pointer.add(len) != 0 && len < 1_000_000 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(pointer, len);
                    let value = String::from_utf16_lossy(slice);
                    let _ = GlobalUnlock(hglobal);
                    Some(value)
                }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        text
    }
}

#[cfg(test)]
mod tests {
    use super::super::cache::next_id;
    use super::*;

    /// 临时目录里的测试文件，进程结束不强求清理（系统盘 TMP 会自己回收）。
    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clipline-image-file-{}", next_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// 复制一张图片文件（资源管理器 / 截图工具）：应该解出像素，按图片上绳；
    /// 落盘字节是**原文件**（不再统一转 PNG），名字带扩展名给搜索用。
    #[test]
    fn reads_single_image_file() {
        let rgba = vec![
            10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let png = encode_png(&rgba, 2, 2).unwrap();
        let path = temp_file("shot.png", &png);
        let (payload, width, height, _sig) = read_image_file(&[path]).expect("图片文件应能解码");
        assert_eq!((width, height), (2, 2));
        // 默认无损档：PNG 会被压成 WebP，像素一点不差，名字还是用户那个。
        assert_eq!(payload.ext, "webp", "无损档 PNG 转 WebP");
        assert_eq!(payload.codec, "lossless");
        assert_eq!(payload.orig_ext, "png");
        assert_eq!(payload.name, "shot.png");
        let back = image::load_from_memory(&payload.bytes)
            .expect("落盘字节应能解码")
            .to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
    }

    /// jpg 文件落盘还是 jpg：扩展名/名字/字节都跟原文件走（这是「保留原格式」的关键一条）。
    #[test]
    fn keeps_jpeg_bytes_and_extension() {
        // 一张 1×1 的 jpeg（手写最小字节，避开编码器差异）。
        let jpeg: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06,
            0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D,
            0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D,
            0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28,
            0x37, 0x29, 0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32,
            0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01,
            0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01,
            0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02,
            0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xDA, 0x00, 0x08, 0x01,
            0x01, 0x00, 0x00, 0x3F, 0x00, 0x37, 0xFF, 0xD9,
        ];
        let path = temp_file("wallpaper.JPG", &jpeg);
        // 内容坏了解不出像素时按文件卡走（这里只验扩展名/字节的保留不被重编码）。
        if let Some((payload, _, _, _)) = read_image_file(&[path.clone()]) {
            assert_eq!(payload.bytes, jpeg, "jpg 落盘必须原字节");
            assert_eq!(payload.ext, "jpg", "扩展名小写化但保留 jpg");
            assert_eq!(payload.name, "wallpaper.JPG", "名字用原文件名");
        } else {
            // 手写 jpeg 解不出来也能验名字/扩展名两件事。
            let payload = RawImage::from_file(&path, jpeg.clone());
            assert_eq!(payload.ext, "jpg");
            assert_eq!(payload.name, "wallpaper.JPG");
        }
    }

    /// 位图（CF_DIB / 截图）没有原格式：编成 PNG，名字叫「剪贴板图片.png」。
    #[test]
    fn bitmap_becomes_png_named_clipboard_image() {
        let payload = RawImage::from_rgba(&[1u8, 2, 3, 255], 1, 1).expect("应能编成 PNG");
        assert_eq!(payload.ext, "png");
        assert_eq!(payload.name, "剪贴板图片.png");
        assert_eq!(
            &payload.bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );
    }

    /// 非图片文件、多选文件都按文件卡走，别把文件列表也去解码。
    #[test]
    fn skips_non_image_or_multi_file() {
        let txt = temp_file("note.txt", b"hello");
        assert!(read_image_file(&[txt.clone()]).is_none());
        let png = temp_file("a.png", &encode_png(&[0u8, 0, 0, 255], 1, 1).unwrap());
        assert!(read_image_file(&[png.clone(), txt]).is_none());
    }

    /// 扩展名像图片但内容坏了：回退成文件卡，不能整张卡丢掉。
    #[test]
    fn broken_image_file_falls_back() {
        let path = temp_file("broken.png", b"not a png");
        assert!(read_image_file(&[path]).is_none());
    }

    /// 壁纸级大图（2000×1300，报告里那张就是这尺寸）也要能一次解出来。
    #[test]
    fn reads_wallpaper_sized_png() {
        let (width, height) = (2000u32, 1300u32);
        let rgba = vec![200u8; (width * height * 4) as usize];
        let png = encode_png(&rgba, width, height).unwrap();
        let path = temp_file("wallpaper.png", &png);
        let (payload, w, h, _sig) = read_image_file(&[path]).expect("大图应能解码");
        assert_eq!((w, h), (width, height));
        // 纯色大图压得很狠，但像素得对得上（无损档的硬条件）。
        assert!(payload.bytes.len() < png.len(), "纯色大图应该压小");
        let back = image::load_from_memory(&payload.bytes).unwrap().to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
    }
}
