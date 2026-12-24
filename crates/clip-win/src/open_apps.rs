//! 隐私页读取当前可见的顶层应用窗口，并生成小尺寸内存图标。
use crate::clipboard::source::{extract_icon, process_image};
use gpui_kit::RenderImage;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowTextLengthW,
            GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, HSTRING, w},
};

#[derive(Clone)]
pub struct App {
    pub executable: String,
    pub name: String,
    pub path: PathBuf,
    pub open: bool,
    pub icon: Option<Arc<RenderImage>>,
}

unsafe extern "system" fn collect_pid(hwnd: HWND, context: LPARAM) -> BOOL {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || GetWindowTextLengthW(hwnd) == 0
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return true.into();
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        if cloaked == 0 {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 && pid != GetCurrentProcessId() {
                (&mut *(context.0 as *mut BTreeSet<u32>)).insert(pid);
            }
        }
        true.into()
    }
}

fn display_name(path: &Path) -> Option<String> {
    let path = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if !(1..=256 * 1024).contains(&size) {
            return None;
        }
        let mut info = vec![0u16; (size as usize).div_ceil(2)];
        let base = info.as_mut_ptr().cast();
        GetFileVersionInfoW(&path, None, size, base).ok()?;
        // 版本资源返回的字符串和语言表均应位于同一块缓冲区。
        let read = |key, bytes: bool| {
            let (mut value, mut count) = (std::ptr::null_mut(), 0u32);
            if !VerQueryValueW(base, key, &mut value, &mut count).as_bool() {
                return None;
            }
            let len = if bytes {
                count as usize / 2
            } else {
                count as usize
            };
            let offset = (value as usize).checked_sub(base as usize)?;
            if offset % 2 != 0 {
                return None;
            }
            info.get(offset / 2..(offset / 2).checked_add(len)?)
        };
        let languages = read(w!("\\VarFileInfo\\Translation"), true)?;
        languages.chunks_exact(2).find_map(|language| {
            let key = HSTRING::from(format!(
                "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
                language[0], language[1]
            ));
            let text = read(windows::core::PCWSTR(key.as_ptr()), false)?;
            let end = text.iter().position(|&ch| ch == 0).unwrap_or(text.len());
            let name = String::from_utf16_lossy(&text[..end]);
            let name = name.trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
    }
}

fn icon(path: &Path) -> Option<Arc<RenderImage>> {
    let mut pixels = image::imageops::thumbnail(&extract_icon(path)?, 32, 32);
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

/// 已保存的程序即使关闭，也能按已知路径读取图标。
pub fn list(saved: Vec<PathBuf>, previous: Vec<App>) -> Vec<App> {
    let mut pids: BTreeSet<u32> = BTreeSet::new();
    // EnumWindows 同步执行，回调期间集合地址保持不变。
    let _ = unsafe {
        EnumWindows(
            Some(collect_pid),
            LPARAM((&mut pids as *mut BTreeSet<u32>) as isize),
        )
    };
    let paths = pids
        .into_iter()
        .filter_map(process_image)
        .map(|path| (path, true))
        .chain(saved.into_iter().map(|path| (path, false)));
    let mut cached: BTreeMap<_, _> = previous
        .into_iter()
        .map(|app| (app.path.clone(), app))
        .collect();
    let mut apps = BTreeMap::new();
    for (path, open) in paths {
        let Some(executable) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        apps.entry(executable.to_ascii_lowercase())
            .or_insert_with(|| {
                if let Some(mut app) = cached.remove(&path) {
                    app.open = open;
                    return app;
                }
                App {
                    executable: executable.into(),
                    name: display_name(&path).unwrap_or_else(|| executable.into()),
                    icon: icon(&path),
                    path: path.clone(),
                    open,
                }
            });
    }
    apps.into_values().collect()
}
