//! 全局左键点击监听：点击「晾衣绳窗口之外」的空白区域也收起绳子。
//!
//! 用 WH_MOUSE_LL 低级鼠标钩子（独立线程 + 消息循环）。只在绳子可见时生效，
//! 并且会跳过落在本进程其它窗口（例如设置窗口）上的点击，避免误关。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetDoubleClickTime, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, SetWindowsHookExW, TranslateMessage, WindowFromPoint,
    MSLLHOOKSTRUCT, MSG, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
};

use crate::hotkey;

/// 「点绳子外面就收起绳子」的临时豁免截止时刻。
///
/// 用在「用系统看图器打开大图」这类把前台立刻交给别的程序的动作用上：
/// 看图器一弹出来，用户下一步就是去点它 —— 那一下不该被当成「点空白收绳子」。
static KEEP_OPEN_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// 接下来 `ms` 毫秒内忽略「点绳子外面收起绳子」。
pub fn keep_open_for(ms: u64) {
    if let Ok(mut slot) = KEEP_OPEN_UNTIL.lock() {
        *slot = Some(Instant::now() + Duration::from_millis(ms));
    }
}

/// 当前是否处于豁免窗口内。
fn keep_open_active() -> bool {
    KEEP_OPEN_UNTIL
        .lock()
        .ok()
        .and_then(|slot| *slot)
        .is_some_and(|until| Instant::now() < until)
}

/// 处理一次全局左键按下：判断是否点在绳子窗口之外。
fn handle_click(point: POINT) {
    // 刚把前台交给看图器：这几下的点外不算「换桌面了」，绳子留着。
    if keep_open_active() {
        return;
    }
    let raw = hotkey::line_hwnd();
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        // 绳子已经收起时无需处理。
        if !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        // 点在绳子窗口矩形内：交给窗口内部的「空白区域」逻辑处理。
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.bottom
        {
            return;
        }
        // 点在本进程的其它窗口（设置窗口、无边框预览卡）上：保持绳子打开。
        // 预览卡是独立窗口但跟我们同进程，所以这里已经覆盖了「点预览卡不收绳子」。
        let target = WindowFromPoint(point);
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return;
        }
        // 其余情况视为点到了绳子之外的空白/其它程序，收起绳子（走同一段上收动画）。
        crate::win_frame::hide_rope(hwnd);
    }
}

/// 单击复制要等多久才能确认「不是双击」。
///
/// 取系统的双击间隔（GET_DOUBLE_CLICK_TIME），但上限压在 300ms：
/// 系统把它调到 500–900（某些无障碍设置）时，等那么久才复制会显得卡；
/// 下限 120ms 防止手滑设置成极短值导致双击仍会顺序触发复制。
pub fn double_click_ms() -> u64 {
    clamp_double_click(unsafe { GetDoubleClickTime() } as u64)
}

/// 把系统双击间隔钳制到 [120, 300]；拆出来方便单测。
fn clamp_double_click(raw: u64) -> u64 {
    raw.clamp(120, 300)
}

/// 低级鼠标钩子回调：左键（收绳子）与滚轮（预览卡缩放），其余一律放行。
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        match wparam.0 as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let right = wparam.0 as u32 == WM_RBUTTONDOWN;
                if !right && bead_press(info.pt) { return LRESULT(1); }
                // 点在预览卡里这一下同时开启一次拖拽平移（与滚轮同理，不能靠窗口自己收）。
                let inside = crate::hooks::preview::open_hwnd().is_some_and(|raw| unsafe { WindowFromPoint(info.pt).0 as isize == raw });
                PREVIEW_DRAG.store(if inside { if right { 2 } else { 1 } } else { 0 }, std::sync::atomic::Ordering::Relaxed);
                if inside {
                    crate::hooks::preview::queue_pan(crate::hooks::preview::PanEvent::Start(
                        info.pt.x as f32,
                        info.pt.y as f32, right,
                    ));
                }
                if !right { handle_click(info.pt); }
            }
            WM_MOUSEMOVE => {
                // 移动消息必须放行，系统光标才会随手势移动。
                if bead_move(info.pt.y, true) {
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
                if PREVIEW_DRAG.load(std::sync::atomic::Ordering::Relaxed) != 0 && crate::hooks::preview::is_open()
                {
                    crate::hooks::preview::queue_pan(crate::hooks::preview::PanEvent::Move(
                        info.pt.x as f32,
                        info.pt.y as f32,
                    ));
                }
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let right = wparam.0 as u32 == WM_RBUTTONUP;
                if !right { record_release(info.pt); }
                if !right && bead_move(info.pt.y, false) { return LRESULT(1); }
                if PREVIEW_DRAG.compare_exchange(if right {2} else {1}, 0, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed).is_ok() && crate::hooks::preview::is_open() {
                    crate::hooks::preview::queue_pan(crate::hooks::preview::PanEvent::End);
                }
            }
            WM_MOUSEWHEEL => {
                // 滚轮归预览卡：焦点不在它身上时 Windows 根本不会把 WM_MOUSEWHEEL 发给它
                // （与绳窗收不到滚轮是同一个坑），所以在这里截住转交给它，并吞掉这次滚动。
                if handle_wheel(info) {
                    return LRESULT(1);
                }
            }
            _ => {}
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[derive(Clone, Copy)]
pub struct BeadTarget {
    pub rect: (i32, i32, i32, i32),
    pub fraction: f32,
    pub travel_px: f32,
}

#[derive(Default)]
struct BeadInput {
    target: Option<BeadTarget>,
    drag: Option<(i32, BeadTarget)>,
    pending: Option<(f32, bool)>,
}

static BEAD: Mutex<BeadInput> = Mutex::new(BeadInput {
    target: None,
    drag: None,
    pending: None,
});

pub fn set_bead_target(target: Option<BeadTarget>) {
    BEAD.lock().unwrap().target = target;
}

pub fn take_bead_drag() -> Option<(f32, bool)> {
    BEAD.lock().unwrap().pending.take()
}

fn bead_press(point: POINT) -> bool {
    let raw = hotkey::line_hwnd();
    if raw == 0 || !crate::win_frame::rope_intent_shown() || !crate::win_frame::right_rope() {
        return false;
    }
    let mut input = BEAD.lock().unwrap();
    let Some(target) = input.target.filter(|target| contains(target.rect, point)) else {
        return false;
    };
    if unsafe { WindowFromPoint(point).0 as isize } != raw {
        return false;
    }
    input.drag = Some((point.y, target));
    input.pending = Some((target.fraction, true));
    drop(input);
    crate::input_wake::post(raw);
    true
}

fn bead_move(y: i32, held: bool) -> bool {
    let mut input = BEAD.lock().unwrap();
    let Some((start, target)) = input.drag else { return false };
    if !held {
        input.drag = None;
    }
    let fraction = bead_fraction(target, start, y);
    input.pending = Some((fraction, held));
    drop(input);
    crate::input_wake::post(hotkey::line_hwnd());
    true
}

fn bead_fraction(target: BeadTarget, start: i32, y: i32) -> f32 {
    (target.fraction + (y - start) as f32 / target.travel_px).clamp(0., 1.)
}

/// 预览窗当前的屏幕矩形（物理像素）；没开时 None。
static PREVIEW_DRAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

// 仅在卡片拖动期间记录松手点，避免离开绳窗后丢失释放事件。
static DROP_POINT: std::sync::Mutex<Option<(i32, i32, isize)>> = std::sync::Mutex::new(None);
static TRACK_DROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn track_drop(active: bool) {
    *DROP_POINT.lock().unwrap() = None;
    TRACK_DROP.store(active, std::sync::atomic::Ordering::Release);
}

fn record_release(pt: POINT) {
    if TRACK_DROP.swap(false, std::sync::atomic::Ordering::AcqRel) {
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};
        let root = unsafe { GetAncestor(WindowFromPoint(pt), GA_ROOT) };
        *DROP_POINT.lock().unwrap() = Some((pt.x, pt.y, root.0 as isize));
    }
}

pub fn take_drop() -> Option<(i32, i32, isize)> {
    DROP_POINT.lock().unwrap().take()
}

/// 只向落点所在且成功取得前台的外部窗口粘贴，异步写入完成后还会复核前台。
pub fn drop_target(x: i32, y: i32, expected: isize) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT, SetForegroundWindow, GetDesktopWindow, GetShellWindow};
    unsafe {
        let root = GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT);
        if root.0 as isize != expected { return None; }
        let mut pid = 0;
        GetWindowThreadProcessId(root, Some(&mut pid));
        if pid == 0 || pid == std::process::id() || root == GetDesktopWindow() || root == GetShellWindow() {
            return None;
        }
        let _ = SetForegroundWindow(root);
        Some(root.0 as isize)
    }
}

/// 点在矩形里（右/下边界开区间，与 Win32 的命中习惯一致）。
fn contains(rect: (i32, i32, i32, i32), point: POINT) -> bool {
    point.x >= rect.0 && point.x < rect.2 && point.y >= rect.1 && point.y < rect.3
}

/// 把光标处的滚轮转给预览卡；返回 true 表示这次滚动已经被预览卡吃掉。
///
/// 只看「预览卡开着 && 光标在它矩形内」两件事：光标在哪就缩放哪，不依赖焦点。
static CARD_WHEEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub fn take_card_wheel() -> i32 {
    CARD_WHEEL.swap(0, std::sync::atomic::Ordering::Relaxed)
}

static ROPE_WHEEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

static ROPE_PANEL_WHEEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_rope_panel_wheel(over: bool) {
    ROPE_PANEL_WHEEL.store(over, std::sync::atomic::Ordering::Relaxed);
}

static SMOOTH_ROPE_WHEEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_smooth_rope_wheel(capture: bool) {
    SMOOTH_ROPE_WHEEL.store(capture, std::sync::atomic::Ordering::Relaxed);
}

pub fn take_rope_wheel() -> i32 {
    ROPE_WHEEL.swap(0, std::sync::atomic::Ordering::Relaxed)
}

fn handle_wheel(info: &MSLLHOOKSTRUCT) -> bool {
    let delta = i32::from((info.mouseData >> 16) as i16);
    if delta == 0 { return false; }
    let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } < 0;
    if crate::hooks::preview::open_hwnd()
        .and_then(crate::win_frame::window_rect_raw)
        .is_some_and(|rect| contains(rect, info.pt))
    {
        crate::hooks::preview::queue_wheel(delta as f32, ctrl);
        return true;
    }
    let hwnd = HWND(hotkey::line_hwnd() as *mut core::ffi::c_void);
    if (ctrl || crate::win_frame::right_rope() || ROPE_PANEL_WHEEL.load(std::sync::atomic::Ordering::Relaxed)
        || SMOOTH_ROPE_WHEEL.load(std::sync::atomic::Ordering::Relaxed)) && unsafe { !hwnd.0.is_null() && IsWindowVisible(hwnd).as_bool() && WindowFromPoint(info.pt) == hwnd } {
        let wheel = if ctrl { &CARD_WHEEL } else { &ROPE_WHEEL };
        wheel.fetch_add(delta, std::sync::atomic::Ordering::Relaxed);
        crate::input_wake::post(hotkey::line_hwnd());
        return true;
    }
    false
}

/// 在后台线程安装全局鼠标钩子并跑消息循环；安装失败只打印日志。
pub fn install() {
    std::thread::spawn(|| unsafe {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) {
            Ok(_hook) => {
                // 钩子句柄必须活到消息循环结束。
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            Err(err) => eprintln!("安装全局鼠标钩子失败：{err}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{clamp_double_click, keep_open_active, keep_open_for};

    #[test]
    fn bead_drag_keeps_grab_offset_and_clamps_at_both_ends() {
        let target = super::BeadTarget { rect: (0, 0, 22, 28), fraction: 0.25, travel_px: 400. };
        assert_eq!(super::bead_fraction(target, 20, 20), 0.25);
        assert_eq!(super::bead_fraction(target, 20, 220), 0.75);
        assert_eq!(super::bead_fraction(target, 20, -900), 0.);
        assert_eq!(super::bead_fraction(target, 20, 900), 1.);
    }

    /// 豁免窗口：开 0ms 立刻过期，开一段则在窗口内生效。
    #[test]
    fn keep_open_window_expires() {
        keep_open_for(0);
        assert!(!keep_open_active(), "0ms 应当马上过期");
        keep_open_for(300);
        assert!(keep_open_active(), "300ms 内应当仍在豁免窗口");
        keep_open_for(0);
        assert!(!keep_open_active(), "收尾把窗口关掉，不影响后续用例");
    }

    /// 系统双击间隔必须被钳制到 [120, 300]：太小双击会连出两次复制，太大单击像卡住。
    #[test]
    fn double_click_is_clamped() {
        assert_eq!(clamp_double_click(0), 120);
        assert_eq!(clamp_double_click(500), 300);
        assert_eq!(clamp_double_click(900), 300);
        assert_eq!(clamp_double_click(220), 220);
    }
}
