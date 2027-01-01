// 本模块是 Win32 FFI 封装，函数体里直接调用 unsafe API，按 Rust 2024 需显式 unsafe 块；
// 为保持可读性，这里统一允许该 lint（所有调用点都已在 unsafe fn 内）。
#![allow(unsafe_op_in_unsafe_fn)]

//! 拖拽图像：一个跟随光标的顶层分层窗口。
//!
//! GPUI 的拖拽幽灵只绘制在自己的窗口内部，指针一旦离开窗口就被裁掉；
//! 系统 OLE 默认又只给光标、不给图像。这里补一个独立的置顶分层窗口，
//! 由后台线程跟随鼠标移动，保证从按下到松手全程可见，且不会被资源管理器盖住。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, Ellipse,
    EndPaint, FillRect, GetMonitorInfoW, HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, Polyline, RoundRect,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, HWND_TOPMOST,
    LWA_ALPHA, LWA_COLORKEY, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    TranslateMessage, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

/// 拖拽图像窗口的宽高（像素）。
const GHOST_W: i32 = 174;
const GHOST_H: i32 = 64;
const KEY: COLORREF = COLORREF(0x00FF00FF);
// 窗口过程与跟随循环位于同一线程，避免上一次淡出读到下一张卡的内容。
thread_local! {
    static STYLE:std::cell::RefCell<(String,COLORREF,bool)>=const {std::cell::RefCell::new((String::new(),COLORREF(0),false))};
}

/// 由后台线程持有的拖拽图像；Drop 或 stop 时通知线程退出并等待其销毁窗口。
pub struct Ghost {
    running: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    outside: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
}

impl Ghost {
    /// 启动跟随光标的拖拽图像线程；label 是显示在图像上的文字（一般取文件名）。
    pub fn spawn(label: &str) -> Self {
        Self::carry(label, [224, 127, 102], false)
    }
    pub fn carry(label: &str, [r, g, b]: [u8; 3], reduced: bool) -> Self {
        let label = label.to_owned();
        let running = Arc::new(AtomicBool::new(true));
        let outside = Arc::new(AtomicBool::new(false));
        let released = Arc::new(AtomicBool::new(false));
        let (flag, mode, end) = (running.clone(), outside.clone(), released.clone());
        let join = std::thread::spawn(move || {
            STYLE.with_borrow_mut(|style| {
                *style = (label, COLORREF(u32::from_le_bytes([r, g, b, 0])), false)
            });
            ghost_thread(flag, mode, end, reduced);
        });
        Self {
            running,
            join: Some(join),
            outside,
            released,
        }
    }
    pub fn set_outside(&self, out: bool) {
        self.outside.store(out, Ordering::Relaxed);
    }
    pub fn release(&self) {
        self.released.store(true, Ordering::Release);
    }

    /// 停止并等待拖拽图像窗口销毁。
    pub fn stop(mut self) {
        self.stop_inner();
    }

    /// 置停止标志并回收线程，供 stop 与 Drop 共用。
    fn stop_inner(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(join) = self.join.take()
            && !self.released.load(Ordering::Acquire)
        {
            let _ = join.join();
        }
    }
}

impl Drop for Ghost {
    /// 兜底：即使忘记 stop，也不会把线程与窗口留到进程结束。
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// 把字符串转成以 NUL 结尾的 UTF-16，供 Win32 宽字符接口使用。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 窗口过程：只处理绘制（衣架与织物徽章）与销毁，其余交给系统默认处理。
unsafe extern "system" fn ghost_proc(
    hwnd: HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    const WM_PAINT: u32 = 0x000F;
    const WM_DESTROY: u32 = 0x0002;
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            use windows::Win32::Foundation::RECT;
            let (label, accent, out) = STYLE.with_borrow(Clone::clone);
            let background = CreateSolidBrush(KEY);
            FillRect(
                hdc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: GHOST_W,
                    bottom: GHOST_H,
                },
                background,
            );
            let _ = DeleteObject(HGDIOBJ(background.0));
            // 弯钩、木肩和两端铜铆钉，色键挖空衣架内侧。
            let stroke = |coords: &[(i32, i32)], width, color| {
                let pen = CreatePen(PS_SOLID, width, color);
                let prev = SelectObject(hdc, HGDIOBJ(pen.0));
                let path: Vec<_> = coords.iter().map(|&(x, y)| POINT { x, y }).collect();
                let _ = Polyline(hdc, &path);
                SelectObject(hdc, prev);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            };
            let wood = COLORREF(0x007AB5E4);
            stroke(
                &[
                    (81, 9),
                    (82, 6),
                    (85, 4),
                    (90, 4),
                    (93, 7),
                    (93, 10),
                    (87, 15),
                    (87, 19),
                ],
                3,
                wood,
            );
            stroke(
                &[(24, 35), (28, 32), (84, 18), (90, 18), (146, 32), (150, 35)],
                5,
                wood,
            );
            let shape = |x, y, w, h, c, round| {
                let brush = CreateSolidBrush(c);
                let pen = CreatePen(PS_SOLID, 1, c);
                let old = SelectObject(hdc, HGDIOBJ(brush.0));
                let prev = SelectObject(hdc, HGDIOBJ(pen.0));
                if round {
                    let _ = Ellipse(hdc, x, y, x + w, y + h);
                } else {
                    let _ = RoundRect(hdc, x, y, x + w, y + h, h, h);
                }
                SelectObject(hdc, prev);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
                let _ = DeleteObject(HGDIOBJ(brush.0));
            };
            shape(2, 31, 170, 32, COLORREF(0x00443732), false);
            shape(7, 35, 24, 24, accent, true);
            shape(22, 29, 6, 6, wood, true);
            shape(146, 29, 6, 6, wood, true);
            let cream = COLORREF(0x00E8F6FF);
            if out {
                stroke(
                    &[(14, 52), (24, 42), (17, 42), (24, 42), (24, 49)],
                    2,
                    cream,
                );
            } else {
                stroke(&[(13, 44), (25, 44)], 2, cream);
                stroke(&[(13, 50), (25, 50)], 2, cream);
            }
            let font = CreateFontW(
                -14,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                windows::Win32::Graphics::Gdi::CLEARTYPE_QUALITY,
                0,
                PCWSTR(wide("Microsoft YaHei").as_ptr()),
            );
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, cream);
            let mut text: Vec<_> = label.encode_utf16().collect();
            DrawTextW(
                hdc,
                &mut text,
                &mut RECT {
                    left: 37,
                    top: 32,
                    right: 160,
                    bottom: 62,
                },
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = EndPaint(hwnd, &paint);
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_DESTROY => windows::Win32::Foundation::LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 后台线程：注册窗口类、创建分层窗口，然后按所设帧率跟随光标移动，直到收到停止信号。
fn ghost_thread(
    running: Arc<AtomicBool>,
    outside: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
    reduced: bool,
) {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = wide("ClipLineDragGhost");
        let window_name = wide("");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ghost_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_name.as_ptr()),
            WS_POPUP,
            0,
            0,
            GHOST_W,
            GHOST_H,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        let mut last_monitor = None;
        let mut period = Duration::from_millis(16);
        let mut bounds = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut shown = false;
        let mut mode = false;
        let mut transition = Instant::now();
        let mut finish = None;
        let mut point = POINT::default();
        let mut previous = None;
        loop {
            let frame = Instant::now();
            let ending = released.load(Ordering::Acquire);
            if !running.load(Ordering::Relaxed) && !ending {
                break;
            }
            if ending && (!shown || reduced) {
                break;
            }
            let fade = if ending {
                frame
                    .duration_since(*finish.get_or_insert(frame))
                    .as_secs_f32()
                    / 0.15
            } else {
                0.
            };
            if fade >= 1. {
                break;
            }
            if !ending && GetCursorPos(&mut point).is_err() {
                break;
            }
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            if last_monitor != Some(monitor) {
                if !GetMonitorInfoW(monitor, &mut bounds).as_bool() {
                    break;
                }
                period = crate::motion::monitor_interval(monitor);
                last_monitor = Some(monitor);
            }
            let out = outside.load(Ordering::Relaxed);
            if mode != out {
                mode = out;
                transition = frame;
                STYLE.with_borrow_mut(|style| style.2 = out);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            let lift = if reduced {
                0.
            } else {
                (1. - transition.elapsed().as_secs_f32() / 0.16)
                    .max(0.)
                    .powi(2)
                    * 10.
            };
            let (x, y) = anchor(point, bounds.rcMonitor, lift as i32 + (fade * 12.) as i32);
            if previous != Some((x, y)) {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
                previous = Some((x, y));
            }
            if !shown || ending {
                let _ = SetLayeredWindowAttributes(
                    hwnd,
                    KEY,
                    (246. * (1. - fade)) as u8,
                    LWA_ALPHA | LWA_COLORKEY,
                );
            }
            if !shown {
                let _ = InvalidateRect(Some(hwnd), None, false);
                let _ = UpdateWindow(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                shown = true;
            }
            // 处理 WM_PAINT 等消息，避免窗口内容不刷新。
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(period.saturating_sub(frame.elapsed()));
        }

        let _ = DestroyWindow(hwnd);
    }
}
// 屏幕物理坐标跟随，仅在显示器边缘翻转，光标始终在浮层之外。
fn anchor(p: POINT, screen: windows::Win32::Foundation::RECT, lift: i32) -> (i32, i32) {
    let x = if p.x + 16 + GHOST_W <= screen.right {
        p.x + 16
    } else {
        p.x - 16 - GHOST_W
    };
    // 为提起和松手预留固定余量，避免动画半途突然换侧。
    let y = if p.y + 16 + GHOST_H + 22 <= screen.bottom {
        p.y + 16 + lift
    } else {
        p.y - 16 - GHOST_H - lift
    };
    (x, y)
}
#[cfg(test)]
mod tests {
    use super::{GHOST_H, GHOST_W, anchor};
    use windows::Win32::Foundation::{POINT, RECT};
    #[test]
    fn follows_beyond_rope_and_flips_at_screen_edges() {
        let screen = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let at = |x, y| anchor(POINT { x, y }, screen, 0);
        assert_eq!(at(-1600, 300), (-1584, 316));
        assert_eq!(at(-1250, 680), (-1234, 696));
        for x in [-1920, -1000, -10] {
            for y in [0, 500, 990, 1079] {
                let (a, b) = at(x, y);
                for lift in [0, 10, 22] {
                    let (u, v) = anchor(POINT { x, y }, screen, lift);
                    assert!(u >= screen.left && u + GHOST_W <= screen.right);
                    assert!(v >= screen.top && v + GHOST_H <= screen.bottom);
                    assert!(x < u || x >= u + GHOST_W);
                    assert_eq!(a, u);
                    assert_eq!((v - b).abs(), lift);
                }
            }
        }
        assert_eq!(at(-1, 1079), (-17 - GHOST_W, 1063 - GHOST_H));
    }
}
