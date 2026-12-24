//! 来源应用与图标：取剪贴板所有者进程名，并把它的图标导成内容寻址 PNG。
//!
//! 从 clipboard/mod.rs 拆出来（原文件破 1000 行）：这里只有 Win32 取进程/抽图标，
//! 与剪贴板正文解析无关。图标按 exe 路径缓存在内存，落盘文件名是内容指纹。

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetForegroundWindow, GetIconInfo, GetWindowThreadProcessId, HICON, ICONINFO,
};
use windows::core::PWSTR;

use clip_store::db;
use clip_store::db::asset::AssetKind;
use clip_store::db::asset::NewAsset;

pub(super) fn clipboard_source_path() -> Option<PathBuf> {
    unsafe {
        // 优先用剪贴板所有者窗口；很多程序用 OpenClipboard(NULL) 写入，没有所有者，
        // 这时退回到当前前台窗口（用户复制时通常就在来源程序里）。
        let mut target = GetClipboardOwner().unwrap_or_default();
        if target.0.is_null() {
            target = GetForegroundWindow();
        }
        if target.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        // 自己进程的窗口不算来源。
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        process_image(pid)
    }
}

pub(crate) fn process_image(pid: u32) -> Option<PathBuf> {
    unsafe {
        // 只需要查询镜像路径，用最小权限打开。
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 512];
        let mut size = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        if result.is_err() {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
    }
}

pub(super) fn clipboard_source() -> (Option<String>, Option<PathBuf>, String) {
    source_details(clipboard_source_path().as_deref())
}

pub(super) fn source_details(exe: Option<&std::path::Path>) -> (Option<String>, Option<PathBuf>, String) {
    let Some(exe) = exe else { return (None, None, String::new()) };
    let Some(stem) = exe.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
        return (None, None, String::new());
    };
    match source_icon_png(exe, &stem) {
        Some((path, uid)) => (Some(stem), Some(path), uid),
        None => (Some(stem), None, String::new()),
    }
}

/// 把来源进程的图标导出成 PNG（同一进程只导一次）；失败返回 None。
/// 进程 → 图标 (绝对路径, asset.uid) 的缓存：同一程序复制多次不再抽图标。
static ICON_CACHE: OnceLock<Mutex<std::collections::HashMap<PathBuf, (PathBuf, String)>>> =
    OnceLock::new();

/// 把来源进程的图标导出成内容寻址 PNG，返回 (绝对路径, asset.uid)。
///
/// 图标很小但抽取要解 HICON 再编码 PNG，所以按 exe 路径缓存在内存里；
/// 落盘文件名是内容指纹，两个程序用同一枚图标时只存一份。
fn source_icon_png(exe: &std::path::Path, stem: &str) -> Option<(PathBuf, String)> {
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(exe) {
        return Some(hit.clone());
    }
    // 先抽到临时文件拿到字节，再按指纹落进 data/icons。
    let temp = std::env::temp_dir().join(format!(
        "clipline-icon-{}-{stem}.png",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temp);
    if extract_icon_png(exe, &temp).is_none() {
        let _ = std::fs::remove_file(&temp);
        return None;
    }
    let bytes = std::fs::read(&temp).ok()?;
    let _ = std::fs::remove_file(&temp);
    let root = clip_store::paths::data_dir();
    let asset = db::with(|db| {
        db.store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Icon,
                bucket: "data/icons",
                bytes: &bytes,
                width: 0,
                height: 0,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
    })
    .flatten()?;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    let value = (path, asset.uid);
    cache.lock().unwrap().insert(exe.to_path_buf(), value.clone());
    Some(value)
}

fn extract_icon_png(exe: &std::path::Path, dest: &std::path::Path) -> Option<()> {
    extract_icon(exe)?.save(dest).ok()
}

/// 提取图标像素，应用选择器只使用内存图标，不写历史库。
pub(crate) fn extract_icon(exe: &std::path::Path) -> Option<image::RgbaImage> {
    let wide: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut icon = HICON::default();
        let count = ExtractIconExW(PCWSTR(wide.as_ptr()), 0, Some(&mut icon), None, 1);
        if count == 0 || icon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        if GetIconInfo(icon, &mut info).is_err() {
            let _ = DestroyIcon(icon);
            return None;
        }
        let monochrome = info.hbmColor.is_invalid();
        let bitmap = if monochrome { info.hbmMask } else { info.hbmColor };
        let mut bm = BITMAP::default();
        GetObjectW(
            bitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        );
        let w = bm.bmWidth;
        let rows = bm.bmHeight.saturating_abs();
        let h = if monochrome { rows / 2 } else { rows };
        let dc = GetDC(None);
        let read = |bitmap, height: i32| {
            if !(1..=512).contains(&w) || !(1..=1024).contains(&height) || dc.is_invalid() {
                return None;
            }
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * height * 4) as usize];
            let got = GetDIBits(dc, bitmap, 0, height as u32, Some(buf.as_mut_ptr().cast()), &mut bmi, DIB_RGB_COLORS);
            (got == height).then_some(buf)
        };
        let mut pixels = read(bitmap, rows);
        let uses_alpha = !monochrome && pixels.as_ref().is_some_and(|buf| buf.chunks_exact(4).any(|px| px[3] != 0));
        let legacy_mask = if !monochrome && !uses_alpha { read(info.hbmMask, h) } else { None };
        let _ = ReleaseDC(None, dc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DestroyIcon(icon);
        let mut buf = pixels.take()?;
        if monochrome {
            // 双色图标上半部是 AND 遮罩，下半部是 XOR 像素。
            let mut xor = buf.split_off((w * h * 4) as usize);
            restore_alpha(&mut xor, Some(&buf));
            buf = xor;
        } else {
            // 32 位图标自带 alpha；旧图标没有 alpha，必须读 AND 遮罩，不能把 0 一律变成 255。
            restore_alpha(&mut buf, if uses_alpha { None } else { Some(legacy_mask.as_deref()?) });
        }
        image::RgbaImage::from_raw(w as u32, h as u32, buf)
    }
}

fn restore_alpha(pixels: &mut [u8], mask: Option<&[u8]>) {
    for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
        px.swap(0, 2);
        if let Some(mask) = mask {
            px[3] = if mask[i * 4] == 0 { 255 } else { 0 };
        }
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn keeps_alpha_and_restores_legacy_mask() {
        let mut modern = [0, 0, 0, 0, 16, 32, 64, 87];
        restore_alpha(&mut modern, None);
        assert_eq!(modern, [0, 0, 0, 0, 64, 32, 16, 87]);
        let mut legacy = [0; 8];
        restore_alpha(&mut legacy, Some(&[255, 255, 255, 0, 0, 0, 0, 0]));
        assert_eq!([legacy[3], legacy[7]], [0, 255]);
    }

    /// 用系统记事本验证图标导出链路（找不到 exe 时跳过）。
    #[test]
    fn extracts_notepad_icon() {
        let exe = std::path::Path::new(r"C:\Windows\System32\notepad.exe");
        if !exe.exists() {
            return;
        }
        let dest = std::env::temp_dir().join("clipline-test-notepad.png");
        let _ = std::fs::remove_file(&dest);
        assert!(extract_icon_png(exe, &dest).is_some(), "应能导出图标");
        let pixels = image::open(dest).unwrap().to_rgba8();
        assert!(pixels.pixels().any(|px| px[3] == 0), "记事本图标应保留透明背景");
        assert!(pixels.pixels().any(|px| px[3] == 255), "图标主体不应消失");
    }
}
