//! 窗口与显示器对齐的 Win32 辅助函数。
//!
//! GPUI 创建窗口时按「窗口矩形」（含不可见边框）落位，实测客户区会比目标位置
//! 高 3px、宽度少 1px。这里在窗口创建后用 Win32 把客户区精确对齐到显示器左上角。

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE,
    SW_SHOW, SW_SHOWNOACTIVATE, WM_CLOSE,
};

/// 把当前进程设为 Per-Monitor V2 DPI 感知，避免 Windows 对窗口做位图缩放（会导致画面发虚）。
/// 必须在创建任何窗口之前调用；若清单已声明 DPI 感知，这次调用失败可忽略。
pub fn enable_per_monitor_dpi() {
    unsafe {
        // 返回错误通常表示清单已经设置过，保持现状即可。
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 从 GPUI 的 Window 取原生 HWND；失败时返回可读的错误字符串。
pub fn hwnd_of(window: &(impl HasWindowHandle + ?Sized)) -> Result<HWND, String> {
    // GPUI 的 Window 实现了 raw-window-handle 的 HasWindowHandle，需用 UFCS 调用，
    // 否则会命中同名但返回 AnyWindowHandle 的固有方法。
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| format!("取窗口句柄失败：{e}"))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(raw) => Ok(HWND(raw.hwnd.get() as *mut core::ffi::c_void)),
        _ => Err("当前平台不是 Win32，无法做窗口对齐".to_string()),
    }
}

/// 等绘制归还窗口后，按布局或缩放调整客户区几何。
pub fn resize_rope_raw(raw: isize, settings: &clip_store::settings::Settings, layout_changed: bool) -> Result<(), String> {
    if !is_own_window_alive(raw) { return Ok(()); }
    let hwnd = HWND(raw as _);
    if layout_changed {
        place_rope(hwnd, settings)
    } else {
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            fit_hwnd_to_monitor(hwnd, monitor, clip_core::scale::window_height())
        }
    }
}

/// 把绳子窗口挪到鼠标所在显示器的顶部（「晾衣绳出现在：跟随鼠标」）。
pub fn place_on_cursor_monitor(hwnd: HWND, client_height: f32) -> Result<(), String> {
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor).map_err(|err| format!("读取鼠标位置失败：{err}"))?;
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        fit_hwnd_to_monitor(hwnd, monitor, client_height)
    }
}

pub fn place_rope(hwnd: HWND, settings: &clip_store::settings::Settings) -> Result<(), String> {
    use clip_core::vertical::{Layout, WINDOW_WIDTH};
    let vertical = settings.line_layout == Layout::Vertical;
    if RIGHT_ROPE.swap(vertical, std::sync::atomic::Ordering::Relaxed) != vertical {
        SLIDE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    ROPE_REDUCED.store(settings.reduced_motion, std::sync::atomic::Ordering::Relaxed);
    let height = clip_core::scale::window_height();
    if !vertical {
        return if settings.line_display == "cursor" { place_on_cursor_monitor(hwnd, height) }
            else { unsafe { fit_hwnd_to_monitor(hwnd, MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), height) } };
    }
    unsafe {
        let mut cursor = POINT::default();
        let monitor = if settings.line_display == "cursor" {
            GetCursorPos(&mut cursor).map_err(|err| err.to_string())?;
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() { return Err("读取显示器工作区失败".into()); }
        let frame = measure_frame(hwnd)?;
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let (mut dpi_x, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let work = info.rcWork;
        let width = ((WINDOW_WIDTH * dpi_x as f32 / 96.).round() as i32).min(work.right - work.left);
        SetWindowPos(hwnd, None, work.right - width - (origin.x - frame.x), work.top - (origin.y - frame.y),
            width + frame.frame_width(), work.bottom - work.top + frame.frame_height(), SWP_NOACTIVATE | SWP_NOZORDER)
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// 把窗口客户区对齐到指定显示器左上角（fit_client_to_monitor 的内部实现）。
fn fit_hwnd_to_monitor(hwnd: HWND, monitor: HMONITOR, client_height: f32) -> Result<(), String> {
    unsafe {
        if monitor.is_invalid() {
            return Err("找不到窗口所在的显示器".to_string());
        }
        // 读取显示器边界（物理像素）。
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("读取显示器信息失败".to_string());
        }

        // 量出窗口边框相对客户区的偏移与厚度（Windows 的不可见边框）。
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).map_err(|e| format!("读取窗口矩形失败：{e}"))?;
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).map_err(|e| format!("读取客户区矩形失败：{e}"))?;
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let frame_dx = origin.x - wr.left;
        let frame_dy = origin.y - wr.top;
        let frame_w = (wr.right - wr.left) - (cr.right - cr.left);
        let frame_h = (wr.bottom - wr.top) - (cr.bottom - cr.top);

        // 逻辑像素按当前 DPI 换算成物理像素，保证不同缩放下高度一致。
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let client_h = (client_height * dpi / 96.0).round() as i32;
        let monitor_w = info.rcMonitor.right - info.rcMonitor.left;

        // 目标：客户区原点 = 显示器左上角，客户区宽度 = 整屏宽。
        let x = info.rcMonitor.left - frame_dx;
        // 用工作区顶部：顶部任务栏的系统环境里，窗口不会被任务栏盖住。
        let y = info.rcWork.top - frame_dy;
        let w = monitor_w + frame_w;
        let h = client_h + frame_h;
        SetWindowPos(hwnd, None, x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER)
            .map_err(|e| format!("设置窗口位置失败：{e}"))?;
    }
    Ok(())
}
/// 绳子「落下来」的入场时长（毫秒）。
const DROP_MS: u64 = 260;
/// 绳子「收上去」的退场时长：比入场快一点，收比放利落。
const PULL_MS: u64 = 150;
const RIGHT_TRAVEL: f32 = 380.;


/// 当前「界面层认为绳子是开着的」：显示/隐藏动画期间窗口本身仍可见，
/// 所以呼出快捷键不能拿 IsWindowVisible 当开关依据，否则动画途中再按一次会变成连按收起。
static ROPE_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 动画代次：新动画一开就把旧动画顶掉（连按快捷键时不会两段动画抢同一个窗口）。
static RIGHT_ROPE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ROPE_REDUCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn right_rope() -> bool {
    RIGHT_ROPE.load(std::sync::atomic::Ordering::Relaxed)
}

static SLIDE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 界面层认为绳子是否打开（呼出快捷键据此切换，不看 IsWindowVisible）。
pub fn rope_intent_shown() -> bool {
    ROPE_SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

/// 窗口当前外框矩形（屏幕物理像素）。
fn window_rect(hwnd: HWND) -> Result<windows::Win32::Foundation::RECT, String> {
    unsafe {
        let mut rect = windows::Win32::Foundation::RECT::default();
        GetWindowRect(hwnd, &mut rect).map_err(|err| format!("读取窗口位置失败：{err}"))?;
        Ok(rect)
    }
}

/// ease-out cubic：起手快、收尾慢 —— 绳子掉下来后「挂住」。
fn ease_out_cubic(p: f32) -> f32 {
    1.0 - (1.0 - p).powi(3)
}

/// ease-in cubic：越拉越快的收绳。
fn ease_in_cubic(p: f32) -> f32 {
    p * p * p
}

fn bezier_progress(progress: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    if progress == 0. || progress == 1. { return progress; }
    let curve = |t: f32, a: f32, b: f32| 3. * (1. - t).powi(2) * t * a + 3. * (1. - t) * t * t * b + t.powi(3);
    let (mut low, mut high) = (0., 1.);
    for _ in 0..12 {
        let t = (low + high) / 2.;
        if curve(t, x1, x2) < progress { low = t; } else { high = t; }
    }
    curve((low + high) / 2., y1, y2)
}

/// 逐帧把窗口滑到目标位置；收起时在动画完成后隐藏并还原位置。
///
/// 为什么在 platform 做窗口位移、而不是在 GPUI 里做元素位移：呼出/收起全靠
/// ShowWindow 直接切，GPUI 那一侧不知道「自己被显示了」，做不了入场动画；
/// 而整窗下滑 = 绳子和卡片一起从屏幕上方垂下来，正是晾衣绳的语义。
fn slide_window(
    hwnd_value: usize,
    from: (i32, i32),
    to: (i32, i32),
    ms: u64,
    period: std::time::Duration,
    ease: fn(f32) -> f32,
    hide_at_end: bool,
    home: (i32, i32),
) {
    use std::time::{Duration, Instant};
    let generation = SLIDE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        // HWND 是 Win32 不透明句柄（内部就是个指针），跨线程用 usize 传；
        // 窗口归主线程所有，这里只对它调 SetWindowPos/ShowWindow 这两个线程安全的接口。
        let hwnd = HWND(hwnd_value as *mut core::ffi::c_void);
        let duration = Duration::from_millis(ms);
        let start = Instant::now();
        let mut tick = start + period;
        loop {
            // Rust 的 Windows sleep 使用高精度等待定时器（系统支持时）。
            std::thread::sleep(tick.saturating_duration_since(Instant::now()));
            if SLIDE_GEN.load(Ordering::Relaxed) != generation {
                return;
            }
            let now = Instant::now();
            let progress = ((now - start).as_secs_f32() / duration.as_secs_f32()).min(1.0);
            let interpolate = |start: i32, end: i32| start + ((end - start) as f32 * ease(progress)).round() as i32;
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    interpolate(from.0, to.0),
                    interpolate(from.1, to.1),
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                );
            }
            if progress >= 1.0 {
                break;
            }
            // 掉帧只跳过旧节拍，不追着连续提交几帧。
            tick += period;
            while tick <= Instant::now() {
                tick += period;
            }
        }
        if !hide_at_end && SLIDE_GEN.load(Ordering::Relaxed) == generation {
            raise_rope_layers(hwnd);
        }
        if hide_at_end && SLIDE_GEN.load(Ordering::Relaxed) == generation {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            // 隐藏后把位置还原：下一次呼出从「家里」往下落，而不是从屏幕外某个残值开始。
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    home.0,
                    home.1,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                );
            }
            // 收起动画结束后通知界面线程销毁窗口，释放 D3D 渲染器和纹理。
            crate::rope::send(crate::rope::RopeEvent::Hidden);
        }
    });
}

/// 显示绳子：先摆到屏幕上方屏外，再显示，然后整窗滑到位（看起来就是绳子和卡片垂下来）。
pub fn show_rope(hwnd: HWND) {
    SLIDE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::clipboard::remember_target();
    ROPE_SHOWN.store(true, std::sync::atomic::Ordering::Relaxed);
    let Ok(home) = window_rect(hwnd) else {
        // 量不到位置就退回「直接显示」，宁可没动画也别不显示。
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        raise_rope_layers(hwnd);
        return;
    };
    let vertical = right_rope();
    let target = (home.left, home.top);
    let start = if vertical {
        (home.left + (RIGHT_TRAVEL * (unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.)).round() as i32, home.top)
    } else {
        (home.left, home.top - (home.bottom - home.top))
    };
    if vertical && ROPE_REDUCED.load(std::sync::atomic::Ordering::Relaxed) {
        unsafe { let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
        raise_rope_layers(hwnd);
        return;
    }
    let period = crate::motion::native_interval(hwnd);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            start.0,
            start.1,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    raise_rope_layers(hwnd);
    slide_window(
        hwnd.0 as usize,
        start,
        target,
        if vertical { clip_core::vertical::ENTER_MS } else { DROP_MS },
        period,
        if vertical { |p| bezier_progress(p, 0.2, 0.85, 0.25, 1.) } else { ease_out_cubic },
        false,
        target,
    );
}

/// 收起绳子：整窗往上滑出屏幕，滑完才真正隐藏并把位置还原。
///
/// 页面里所有收起路径（快捷键 / Esc / 点空白 / 托盘）都走这里，所以「怎么收的」只有一份实现。
pub fn hide_rope(hwnd: HWND) {
    ROPE_SHOWN.store(false, std::sync::atomic::Ordering::Relaxed);
    let Ok(current) = window_rect(hwnd) else {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        crate::rope::send(crate::rope::RopeEvent::Hidden);
        return;
    };
    let vertical = right_rope();
    let start = (current.left, current.top);
    let target = if vertical {
        (current.left + (RIGHT_TRAVEL * (unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.)).round() as i32, current.top)
    } else { (current.left, current.top - (current.bottom - current.top)) };
    if vertical && ROPE_REDUCED.load(std::sync::atomic::Ordering::Relaxed) {
        SLIDE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
        crate::rope::send(crate::rope::RopeEvent::Hidden);
        return;
    }
    slide_window(
        hwnd.0 as usize,
        start,
        target,
        if vertical { clip_core::vertical::EXIT_MS } else { PULL_MS },
        crate::motion::native_interval(hwnd),
        if vertical { |p| bezier_progress(p, 0.5, 0., 0.85, 0.35) } else { ease_in_cubic },
        true,
        start,
    );
}

/// 窗口的物理像素矩形：外框位置尺寸 + 客户区尺寸。
///
/// 自绘边框拖拽要同时改位置和尺寸（拖左/上边缘时对边钉住不动），
/// 而客户区与外框之间还有一圈不可见边框（`WS_POPUP` 窗口也有），
/// 所以位置、外框、客户区三样一起量，换算交给调用方。
#[derive(Clone, Copy, Debug)]
pub struct WindowFrame {
    /// 外框左上角 X（屏幕物理像素）。
    pub x: i32,
    /// 外框左上角 Y（屏幕物理像素）。
    pub y: i32,
    /// 外框宽（含不可见边框）。
    pub width: i32,
    /// 外框高（含不可见边框）。
    pub height: i32,
    /// 客户区宽。
    pub client_width: i32,
    /// 客户区高。
    pub client_height: i32,
}

impl WindowFrame {
    /// 左右两条边框的厚度之和（外框宽减客户区宽）。
    pub fn frame_width(self) -> i32 {
        self.width - self.client_width
    }

    /// 上下两条边框的厚度之和（外框高减客户区高）。
    pub fn frame_height(self) -> i32 {
        self.height - self.client_height
    }
}

/// 读取窗口当前的外框与客户区尺寸（物理像素）。
pub fn window_frame(window: &(impl HasWindowHandle + ?Sized)) -> Result<WindowFrame, String> {
    let hwnd = hwnd_of(window)?;
    measure_frame(hwnd)
}

/// 量一扇窗口的外框与客户区（物理像素）。
fn measure_frame(hwnd: HWND) -> Result<WindowFrame, String> {
    unsafe {
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).map_err(|err| format!("读取窗口矩形失败：{err}"))?;
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).map_err(|err| format!("读取客户区矩形失败：{err}"))?;
        Ok(WindowFrame {
            x: wr.left,
            y: wr.top,
            width: wr.right - wr.left,
            height: wr.bottom - wr.top,
            client_width: cr.right - cr.left,
            client_height: cr.bottom - cr.top,
        })
    }
}

/// 按物理像素一次性设置外框位置与尺寸（自绘边框拖拽用）。
///
/// 走 `SetWindowPos` 而不是 `Window::resize`：拖左/上边缘要同时改位置，
/// 而 `resize` 只改客户区尺寸、左上角钉死。系统随后会发 `WM_SIZE`，
/// gpui 自己重排布局。
pub fn apply_window_frame_raw(raw: isize, frame: WindowFrame) -> Result<(), String> {
    if !is_own_window_alive(raw) {
        return Err("窗口已经不在了".to_string());
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    apply_frame(hwnd, frame)
}

/// 拖动整窗只改屏幕坐标，避免触发尺寸重排和抢焦点。
pub fn move_window_raw(raw: isize, x: i32, y: i32) -> Result<(), String> {
    if !is_own_window_alive(raw) {
        return Err("窗口已经不在了".into());
    }
    unsafe {
        SetWindowPos(HWND(raw as *mut _), None, x, y, 0, 0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER)
            .map_err(|err| format!("移动窗口失败：{err}"))
    }
}

/// 返回客户区的屏幕原点与宽高，单位为物理像素。
pub fn client_screen_rect(window: &(impl HasWindowHandle + ?Sized)) -> Result<(i32, i32, i32, i32), String> {
    let hwnd = hwnd_of(window)?;
    let frame = measure_frame(hwnd)?;
    let mut origin = POINT::default();
    if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
        return Err("读取客户区屏幕坐标失败".into());
    }
    Ok((origin.x, origin.y, frame.client_width, frame.client_height))
}

/// 透明窗没有系统背景擦除，主动排队一次绘制。
pub fn request_paint(window: &(impl HasWindowHandle + ?Sized)) {
    if let Ok(hwnd) = hwnd_of(window) {
        post_paint(hwnd);
    }
}

pub(crate) fn post_paint(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;
    unsafe { let _ = PostMessageW(Some(hwnd), WM_PAINT, WPARAM(0), LPARAM(0)); }
}

/// 设一扇窗口的外框位置与尺寸（物理像素）。
fn apply_frame(hwnd: HWND, frame: WindowFrame) -> Result<(), String> {
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            frame.x,
            frame.y,
            frame.width.max(1),
            frame.height.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(|err| format!("调整窗口大小失败：{err}"))?;
    }
    Ok(())
}

/// 鼠标当前的屏幕坐标（物理像素）。
///
/// 拖边框改大小时窗口本身在动，用客户区相对坐标算位移会自己绕自己，
/// 所以位移一律拿屏幕坐标相减。
pub fn cursor_screen_pos() -> Result<(i32, i32), String> {
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor).map_err(|err| format!("读取鼠标位置失败：{err}"))?;
        Ok((cursor.x, cursor.y))
    }
}

/// 左键当前是否按着。
///
/// 拖边框时窗口跟着动、光标常常跑出客户区，gpui 的 hover 派发就断了；
/// 所以拖拽循环靠这个直接问系统“还按着吗”，不看 gpui 事件。
pub fn left_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

/// 去掉系统给窗口画的那圈「边缘阴影」：关掉 DWM 的非客户区渲染，
/// 顺带在 Win11 上禁用圆角与 1px 边框，透明窗口看起来才真的是一整片透明。
///
/// 不改窗口样式（我们本来就是无边框 popup），只是让 DWM 不要再替它加装饰。
pub fn disable_window_edge_shadow(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
    };
    let hwnd = hwnd_of(window)?;
    unsafe {
        // ① DWMNCRP_DISABLED = 1：不让 DWM 画非客户区（窗口阴影就是这一层）。
        let policy: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &policy as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        // ② 圆角关掉（DWMWCP_DONOTROUND = 1），否则透明窗四角会被系统裁圆。
        let corner = DWMWCP_DONOTROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        // ③ 1px 边框也去掉（DWMWA_COLOR_NONE）。
        let none = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &none as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
    Ok(())
}

/// 把窗口提升到置顶层级，用于让设置窗口不被置顶的绳子压住。
/// 按原生句柄置顶（两个置顶窗之间重新排先后时用）。
pub fn set_topmost_raw(raw: isize) {
    unsafe {
        let _ = SetWindowPos(
            HWND(raw as *mut core::ffi::c_void),
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn set_topmost(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    let hwnd = hwnd_of(window)?;
    unsafe {
        SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
            .map_err(|err| format!("设置置顶失败：{err}"))?;
    }
    Ok(())
}

/// 设置窗无系统边框，可以直接用当前显示器的工作区作为窗口外框。
pub fn monitor_work_frame(window: &(impl HasWindowHandle + ?Sized)) -> Result<WindowFrame, String> {
    work_frame_for_hwnd(hwnd_of(window)?)
}

fn work_frame_for_hwnd(hwnd: HWND) -> Result<WindowFrame, String> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("读取显示器工作区失败".into());
        }
        let (width, height) = (info.rcWork.right - info.rcWork.left, info.rcWork.bottom - info.rcWork.top);
        Ok(WindowFrame {
            x: info.rcWork.left, y: info.rcWork.top, width, height,
            client_width: width, client_height: height,
        })
    }
}

/// 把窗口客户区按「逻辑尺寸」居中放到所在显示器的工作区里（设置窗用）。
pub fn center_on_monitor(window: &(impl HasWindowHandle + ?Sized), client_width: f32, client_height: f32) -> Result<(), String> {
    let hwnd = hwnd_of(window)?;
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return Err("找不到窗口所在的显示器".to_string());
        }
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("读取显示器信息失败".to_string());
        }
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).map_err(|e| format!("读取窗口矩形失败：{e}"))?;
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).map_err(|e| format!("读取客户区矩形失败：{e}"))?;
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let frame_dx = origin.x - wr.left;
        let frame_dy = origin.y - wr.top;
        let frame_w = (wr.right - wr.left) - (cr.right - cr.left);
        let frame_h = (wr.bottom - wr.top) - (cr.bottom - cr.top);

        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let client_w = (client_width * dpi / 96.0).round() as i32;
        let client_h = (client_height * dpi / 96.0).round() as i32;
        let work_w = info.rcWork.right - info.rcWork.left;
        let work_h = info.rcWork.bottom - info.rcWork.top;
        let x = info.rcWork.left + (work_w - client_w) / 2 - frame_dx;
        let y = info.rcWork.top + (work_h - client_h) / 2 - frame_dy;
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            client_w + frame_w,
            client_h + frame_h,
            SWP_NOACTIVATE,
        )
        .map_err(|e| format!("设置窗口位置失败：{e}"))?;
    }
    Ok(())
}


/// 主显示器工作区（物理像素）与系统 DPI，用于在窗口创建前算居中位置。
fn primary_work_area() -> Result<(RECT, f32), String> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if monitor.is_invalid() {
            return Err("找不到主显示器".to_string());
        }
        let mut info = MONITORINFO::default();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("读取主显示器信息失败".to_string());
        }
        let dpi = GetDpiForSystem().max(96) as f32;
        Ok((info.rcWork, dpi))
    }
}

#[cfg(test)]
mod settings_frame_tests {
    use super::{HWND, apply_window_frame_raw, measure_frame, primary_work_area, work_frame_for_hwnd};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::w;

    #[test]
    fn frameless_window_repeatedly_fills_work_area_and_restores_exact_rect() {
        struct HiddenWindow(HWND);
        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                unsafe { let _ = DestroyWindow(self.0); }
            }
        }

        let (work, _) = primary_work_area().unwrap();
        let hwnd = HiddenWindow(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP,
                work.left + 35, work.top + 25, 480, 320, None, None, None, None,
            ).unwrap()
        });
        let raw = hwnd.0.0 as isize;
        let normal = measure_frame(hwnd.0).unwrap();
        // 模拟预览整窗拖动，外框与客户区都保持原尺寸。
        for (dx, dy) in [(128, 64), (-12, 15), (0, 0)] {
            let origin = (normal.x + dx, normal.y + dy);
            super::move_window_raw(raw, origin.0, origin.1).unwrap();
            let moved = measure_frame(hwnd.0).unwrap();
            assert_eq!((moved.x, moved.y), origin);
            assert_eq!((moved.width, moved.height), (normal.width, normal.height));
            assert_eq!((moved.client_width, moved.client_height), (normal.client_width, normal.client_height));
        }
        let rect = |f: super::WindowFrame| (f.x, f.y, f.x + f.width, f.y + f.height);
        for _ in 0..3 {
            apply_window_frame_raw(raw, work_frame_for_hwnd(hwnd.0).unwrap()).unwrap();
            assert_eq!(rect(measure_frame(hwnd.0).unwrap()), (work.left, work.top, work.right, work.bottom));
            apply_window_frame_raw(raw, normal).unwrap();
            assert_eq!(rect(measure_frame(hwnd.0).unwrap()), rect(normal));
        }
    }
}

/// 在窗口创建前算出居中原点（逻辑像素），避免先出现在左上角再跳过去。
pub fn centered_origin(client_width: f32, client_height: f32) -> (f32, f32) {
    match primary_work_area() {
        Ok((work, dpi)) => {
            let cw = client_width * dpi / 96.0;
            let ch = client_height * dpi / 96.0;
            let wx = (work.right - work.left) as f32;
            let wy = (work.bottom - work.top) as f32;
            let x = work.left as f32 + (wx - cw) / 2.0;
            let y = work.top as f32 + (wy - ch) / 2.0;
            (x * 96.0 / dpi, y * 96.0 / dpi)
        }
        Err(_) => (360.0, 200.0),
    }
}

/// 激活已经显示的竖绳窗，保留原生定位和当前滑入位置。
pub fn activate_visible_rope(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    let hwnd = hwnd_of(window)?;
    if unsafe { SetForegroundWindow(hwnd) }.as_bool() {
        Ok(())
    } else {
        Err("竖绳窗未取得前台焦点".into())
    }
}

/// 显示窗口（配合 show:false 使用，避免创建时的黑框闪一下）。
pub fn show_window(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    let hwnd = hwnd_of(window)?;
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}


/// 开始拖动无边框窗口：Windows 后端没有实现 start_window_move（默认空实现），
/// 这里用标准做法给窗口发 WM_NCLBUTTONDOWN(HTCAPTION)，让系统进入原生移动循环。
pub fn begin_window_drag(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, HTCAPTION, WM_NCLBUTTONDOWN,
    };
    let hwnd = hwnd_of(window)?;
    unsafe {
        // 让系统进入原生拖拽循环；PostMessage 不在 GPUI 的回调栈里重入窗口过程。
        let _ = ReleaseCapture();
        PostMessageW(
            Some(hwnd),
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(0),
        )
        .map_err(|e| format!("开始拖动窗口失败：{e}"))?;
    }
    Ok(())
}


/// 设置窗去掉系统边框，并保留任务栏最小化能力。
pub fn configure_settings_frame(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{WS_MINIMIZEBOX, WS_SYSMENU};
    configure_borderless_frame(window, WS_SYSMENU | WS_MINIMIZEBOX)
}

/// 纸窗沿用无框客户区，但不添加系统菜单或最小化按钮。
pub fn configure_paper_frame(window: &(impl HasWindowHandle + ?Sized)) -> Result<(), String> {
    configure_borderless_frame(window, Default::default())
}

fn configure_borderless_frame(
    window: &(impl HasWindowHandle + ?Sized),
    extra_style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, SWP_FRAMECHANGED, SetWindowLongPtrW, WS_POPUP};
    let hwnd = hwnd_of(window)?;
    unsafe {
        let style = WS_POPUP | extra_style;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style.0 as isize);
        SetWindowPos(hwnd, None, 0, 0, 0, 0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)
            .map_err(|err| format!("设置窗口边框失败：{err}"))
    }
}


/// 设置窗句柄由窗口创建和关闭路径登记，避免按面积误识别其他浮窗。
static SETTINGS_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn settings_hwnd() -> isize {
    SETTINGS_HWND.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_settings_hwnd(raw: isize) {
    SETTINGS_HWND.store(raw, std::sync::atomic::Ordering::Relaxed);
}

/// 同层按绳窗、预览、设置的顺序抬升，保持前台窗口焦点。
fn raise_rope_layers(hwnd: HWND) {
    set_topmost_raw(hwnd.0 as isize);
    if let Some(raw) = crate::hooks::preview::open_hwnd() {
        set_topmost_raw(raw);
    }
    let settings = settings_hwnd();
    if is_own_window_alive(settings) && !unsafe { IsIconic(HWND(settings as _)).as_bool() } {
        set_topmost_raw(settings);
    }
}

/// 用 `WM_CLOSE` 关掉一扇自己的窗口（预览卡的 Esc 链从界面线程过来）。
///
/// 走 `WM_CLOSE` 而不是 `DestroyWindow`：GPUI 会按正常流程收窗口，
/// 图片纹理随该窗口的 atlas 一起释放。
pub fn close_window(raw: isize) {
    if !is_own_window_alive(raw) {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut core::ffi::c_void)),
            WM_CLOSE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// 判断这个原生句柄是否仍指向「本进程」的活窗口。
///
/// 设置窗关掉后句柄会被系统回收，单看 `IsWindow` 不够——同一个数值可能被复用给
/// 别的窗口，所以要再比一次进程 ID，避免还原到别人的窗口上。
pub fn is_own_window_alive(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// 把窗口从最小化 / 隐藏状态还原并置前；句柄已失效时返回错误，由调用方决定重新创建。
///
/// 托盘「设置…」和绳子上的齿轮用同一个句柄恢复现有设置窗。
pub fn restore_window(raw: isize) -> Result<(), String> {
    if !is_own_window_alive(raw) {
        return Err("窗口已经不在了".to_string());
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

/// 主显示器工作区（逻辑像素，已按系统 DPI 折算）。
///
/// 预览卡「适配」与「居中」都用这一份尺寸：以前适配乘 `display.bounds()`（整屏）、
/// 居中用 `rcWork`，两个框不一致，任务栏高的机器上卡会偏上（评审实测）。
pub fn primary_work_area_logical() -> (f32, f32) {
    match primary_work_area() {
        Ok((work, dpi)) => (
            (work.right - work.left) as f32 * 96.0 / dpi,
            (work.bottom - work.top) as f32 * 96.0 / dpi,
        ),
        Err(_) => (1920.0, 1080.0),
    }
}

/// 这个原生句柄的屏幕矩形（物理像素）；句柄无效时返回 None。
///
/// 预览卡的滚轮转交要用它：低级鼠标钩子只能拿到屏幕坐标，得自己判断落没落在卡里。
pub fn window_rect_raw(raw: isize) -> Option<(i32, i32, i32, i32)> {
    if !is_own_window_alive(raw) {
        return None;
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetWindowRect(HWND(raw as *mut core::ffi::c_void), &mut rect) }.is_ok();
    ok.then_some((rect.left, rect.top, rect.right, rect.bottom))
}
