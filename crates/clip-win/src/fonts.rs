//! 系统字体枚举：设置页的字体下拉用，结果缓存。

use std::collections::BTreeSet;
use std::sync::OnceLock;

use windows::Win32::Foundation::LPARAM;
use windows::Win32::Graphics::Gdi::{
    EnumFontFamiliesExW, GetDC, ReleaseDC, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DEFAULT_QUALITY, LOGFONTW, OUT_DEFAULT_PRECIS, TEXTMETRICW,
};

unsafe extern "system" fn collect(
    logfont: *const LOGFONTW,
    _metric: *const TEXTMETRICW,
    _font_type: u32,
    lparam: LPARAM,
) -> i32 {
    let set = unsafe { &mut *(lparam.0 as *mut BTreeSet<String>) };
    let face = unsafe { (*logfont).lfFaceName };
    let name: String = face
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| char::from_u32(*c as u32).unwrap_or('?'))
        .collect();
    if !name.is_empty() && !name.starts_with('@') {
        set.insert(name);
    }
    1
}

/// 本机已安装的字体族（按字母序，去掉竖排 @ 开头项）。
pub fn system_fonts() -> &'static [String] {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(|| unsafe {
        let mut set: BTreeSet<String> = BTreeSet::new();
        let hdc = GetDC(None);
        let mut lf = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            lfPitchAndFamily: DEFAULT_PITCH.0 as u8,
            ..Default::default()
        };
        let _ = EnumFontFamiliesExW(
            hdc,
            &lf,
            Some(collect),
            LPARAM(&mut set as *mut BTreeSet<String> as isize),
            0,
        );
        let _ = ReleaseDC(None, hdc);
        let _ = (&mut lf, CLIP_DEFAULT_PRECIS, OUT_DEFAULT_PRECIS, DEFAULT_QUALITY);
        set.into_iter().collect()
    })
}
