//! 应用图标：把打包进 exe 的 .ico 落到临时文件，再交给 Win32 读成 HICON。
//! 供托盘与窗口（任务栏/Alt-Tab）使用，避免依赖资源文件是否随包安装。

use raw_window_handle::HasWindowHandle;
use windows::core::HSTRING;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    LoadImageW, PostMessageW, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_LOADFROMFILE, WM_SETICON,
};

/// 各强调色对应的 ico 资源。
fn ico_bytes(key: &str) -> &'static [u8] {
    match key {
        "terracotta" => include_bytes!("../../../app/assets/icon-terracotta.ico"),
        "mint" => include_bytes!("../../../app/assets/icon-mint.ico"),
        "sky" => include_bytes!("../../../app/assets/icon-sky.ico"),
        "navy" => include_bytes!("../../../app/assets/icon-navy.ico"),
        "leica" => include_bytes!("../../../app/assets/icon-leica.ico"),
        _ => include_bytes!("../../../app/assets/icon.ico"),
    }
}

/// 指定强调色的应用图标；每次调用重新读 ico（设置切换时才调用，开销可忽略）。
pub fn app_icon_for(key: &str) -> HICON {
    let file = format!("clipline-gpui-icon-{}.ico", if key.is_empty() { "leica" } else { key });
    let path = std::env::temp_dir().join(file);
    if std::fs::write(&path, ico_bytes(key)).is_err() {
        return HICON::default();
    }
    unsafe {
        LoadImageW(
            None,
            &HSTRING::from(path.as_os_str()),
            IMAGE_ICON,
            0,
            0,
            LR_LOADFROMFILE,
        )
        .ok()
        .map(|handle| HICON(handle.0))
        .unwrap_or_default()
    }
}

/// 默认（徕卡红）图标。
pub fn app_icon() -> HICON {
    app_icon_for("leica")
}

/// 给窗口设置大/小图标（任务栏、Alt-Tab）。
pub fn set_window_icon(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    let hwnd = crate::win_frame::hwnd_of(window)?;
    set_window_icon_key(hwnd, "leica")
}

fn set_window_icon_key(hwnd: windows::Win32::Foundation::HWND, key: &str) -> Result<(), String> {
    let icon = app_icon_for(key);
    if icon.0.is_null() {
        return Ok(());
    }
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_SETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(icon.0 as isize),
        );
        let _ = PostMessageW(
            Some(hwnd),
            WM_SETICON,
            WPARAM(ICON_SMALL as usize),
            LPARAM(icon.0 as isize),
        );
    }
    Ok(())
}
