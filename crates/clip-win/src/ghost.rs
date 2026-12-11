// 本模块是 Win32 FFI 封装，函数体里直接调用 unsafe API，按 Rust 2024 需显式 unsafe 块；
// 为保持可读性，这里统一允许该 lint（所有调用点都已在 unsafe fn 内）。
#![allow(unsafe_op_in_unsafe_fn)]

//! 拖拽图像：一个跟随光标的顶层分层窗口。
//!
//! GPUI 的拖拽幽灵只绘制在自己的窗口内部，指针一旦离开窗口就被裁掉；
//! 系统 OLE 默认又只给光标、不给图像。这里补一个独立的置顶分层窗口，
//! 由后台线程跟随鼠标移动，保证从按下到松手全程可见，且不会被资源管理器盖住。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, MonitorFromPoint, MONITOR_DEFAULTTONEAREST, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, SelectObject,
    SetBkMode, SetTextColor, TextOutW, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, PeekMessageW,
    RegisterClassW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage,
    HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

/// 拖拽图像窗口的宽高（像素）。
const GHOST_W: i32 = 200;
const GHOST_H: i32 = 56;
/// 光标相对图像左上角的偏移，让指针落在图像内部而不是角上。
const GHOST_OFFSET_X: i32 = 28;
const GHOST_OFFSET_Y: i32 = 24;
/// 拖拽图像上显示的文本（通常是文件名），由 spawn 写入、窗口过程读取。
static GHOST_LABEL: Mutex<String> = Mutex::new(String::new());

/// 由后台线程持有的拖拽图像；Drop 或 stop 时通知线程退出并等待其销毁窗口。
pub struct Ghost {
    running: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Ghost {
    /// 启动跟随光标的拖拽图像线程；label 是显示在图像上的文字（一般取文件名）。
    pub fn spawn(label: &str) -> Self {
        if let Ok(mut current) = GHOST_LABEL.lock() {
            *current = label.to_string();
        }
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let join = std::thread::spawn(move || ghost_thread(flag));
        Self {
            running,
            join: Some(join),
        }
    }

    /// 停止并等待拖拽图像窗口销毁。
    pub fn stop(mut self) {
        self.stop_inner();
    }

    /// 置停止标志并回收线程，供 stop 与 Drop 共用。
    fn stop_inner(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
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

/// 窗口过程：只处理绘制（粉色底 + 白字）与销毁，其余交给系统默认处理。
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
            // 粉色底（#F27BA6）。
            let brush = CreateSolidBrush(COLORREF(0x00A6_7B_F2));
            let rect = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: GHOST_W,
                bottom: GHOST_H,
            };
            FillRect(hdc, &rect, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));

            // 白色文字，模拟原来的拖拽预览。
            let font = CreateFontW(
                -20,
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
            SetTextColor(hdc, COLORREF(0x00FF_FFFF));
            // 显示传入的文件名，过长时截断，避免溢出 200px 宽的图像。
            let label = GHOST_LABEL
                .lock()
                .map(|value| value.clone())
                .unwrap_or_default();
            let mut shown: String = label.chars().take(14).collect();
            if label.chars().count() > 14 {
                shown.push('…');
            }
            let text: Vec<u16> = shown.encode_utf16().collect();
            let _ = TextOutW(hdc, 14, 18, &text);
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
fn ghost_thread(running: Arc<AtomicBool>) {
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
        // 整体半透明，半透明窗口不拦截鼠标命中（配合 WS_EX_TRANSPARENT）。
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut last_monitor = None;
        let mut period = Duration::from_nanos(16_666_667);
        while running.load(Ordering::Relaxed) {
            let frame = Instant::now();
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
            if last_monitor != Some(monitor) {
                period = crate::motion::monitor_interval(monitor);
                last_monitor = Some(monitor);
            }
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                point.x - GHOST_OFFSET_X,
                point.y - GHOST_OFFSET_Y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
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