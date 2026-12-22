//! 全局快捷键：独立线程 + 消息窗口 + RegisterHotKey，按下后显示/隐藏绳子窗口。
//!
//! 不依赖第三方库，线程内自建消息循环；窗口句柄通过全局原子变量共享。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{mpsc, Mutex};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW,
    RegisterClassW, TranslateMessage, HWND_MESSAGE, MSG,
    WNDCLASSW, WM_APP, WM_HOTKEY, WS_EX_TOOLWINDOW,
};

/// 绳子窗口的原生句柄；主线程创建窗口后写入，快捷键线程读取。
static LINE_HWND: AtomicIsize = AtomicIsize::new(0);
/// 快捷键消息窗口句柄，供改键时跨线程通知。
static HOTKEY_HWND: AtomicIsize = AtomicIsize::new(0);
/// 当前生效的快捷键字符串。
static SPEC: Mutex<String> = Mutex::new(String::new());
/// 系统里是否真的注册着一个热键（启动注册失败时是 false）。
static REGISTERED: AtomicBool = AtomicBool::new(false);
/// 启动时注册失败的原因，给设置页提示用。
static STARTUP_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// 等待结果的改键请求：(新组合键, 回执通道)。
static PENDING: Mutex<Option<(String, mpsc::Sender<Result<(), String>>)>> = Mutex::new(None);
/// 改键消息号。
const WM_REBIND: u32 = WM_APP + 1;
const WM_QUICK: u32 = WM_APP + 2;
static QUICK: Mutex<Option<[String; 9]>> = Mutex::new(None);
static QUICK_OK: Mutex<[bool; 9]> = Mutex::new([false; 9]);
static SLOTS: Mutex<[Option<u64>; 9]> = Mutex::new([None; 9]);

pub fn set_slots(ids: impl Iterator<Item = u64>) {
    *SLOTS.lock().unwrap() = first_slots(ids);
}

fn first_slots(ids: impl Iterator<Item = u64>) -> [Option<u64>; 9] {
    let mut ids = ids;
    std::array::from_fn(|_| ids.next())
}

pub fn quick_status() -> [bool; 9] { *QUICK_OK.lock().unwrap() }

pub fn configure_quick(settings: &clip_store::settings::Settings) {
    let bindings = settings.quick_paste.then(|| settings.quick_bindings());
    let mut current = QUICK.lock().unwrap();
    if *current == bindings { return; }
    *current = bindings;
    drop(current);
    let hwnd = HOTKEY_HWND.load(Ordering::Relaxed);
    if hwnd != 0 { unsafe { let _ = PostMessageW(Some(HWND(hwnd as _)), WM_QUICK, WPARAM(0), LPARAM(0)); } }
}

fn register_quick(hwnd: HWND) {
    let specs = QUICK.lock().unwrap();
    let mut status = QUICK_OK.lock().unwrap();
    let summon = parse(&SPEC.lock().unwrap());
    let mut seen = Vec::with_capacity(9);
    for i in 0..9 { unsafe { let _ = UnregisterHotKey(Some(hwnd), i + 2); } }
    for i in 0..9 {
        status[i as usize] = specs.as_ref().and_then(|keys| parse_quick(&keys[i as usize])).is_some_and(|binding| {
            if Some(binding) == summon || seen.contains(&binding) { return false; }
            seen.push(binding);
            unsafe { RegisterHotKey(Some(hwnd), i + 2, binding.0 | MOD_NOREPEAT, binding.1).is_ok() }
        });
    }
}

fn parse_quick(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let binding = parse(spec)?;
    let parts = spec.split('+').count();
    (binding.0.0 & !7 == 0 && binding.0.0.count_ones() as usize + 1 == parts && parts >= 2).then_some(binding)
}

pub fn validate_quick(spec: &str, slot: usize, settings: &clip_store::settings::Settings) -> bool {
    let Some(binding) = parse_quick(spec) else { return false; };
    clip_store::settings::Shortcut::ALL.iter().all(|action| parse(action.binding(settings)) != Some(binding)) && settings.quick_keys.iter().enumerate().all(|(i, key)| i == slot || parse_quick(key) != Some(binding))
}

/// 记录绳子窗口句柄，供快捷键线程显示/隐藏。
pub fn set_line_hwnd(hwnd: isize) {
    LINE_HWND.store(hwnd, Ordering::Relaxed);
}

/// 读取绳子窗口句柄；未创建时返回 0。
pub fn line_hwnd() -> isize {
    LINE_HWND.load(Ordering::Relaxed)
}

/// 启动时注册失败的原因；没有失败返回 None。
///
/// 启动时组合键被别的程序占用也要让快捷键线程活着：设置页照样能改键，
/// 否则用户会卡在「线程还没就绪」上，连换一个组合键都做不到。
pub fn startup_error() -> Option<String> {
    STARTUP_ERROR.lock().ok().and_then(|err| err.clone())
}

/// 把字符串转成以 NUL 结尾的 UTF-16。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 解析 "Ctrl+Alt+C" 这类组合键，返回修饰键与虚拟键码。
pub(crate) fn parse(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    let mut key_code: Option<u32> = None;
    for part in spec.split('+').map(|piece| piece.trim()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" => modifiers |= MOD_WIN,
            other => {
                // 支持 A-Z、0-9 与 F1-F24。
                if let Some(number) = other.strip_prefix('f').and_then(|s| s.parse::<u32>().ok()) {
                    if (1..=24).contains(&number) {
                        key_code = Some(0x70 + number - 1);
                        continue;
                    }
                }
                let mut chars = other.chars();
                let ch = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                if ch.is_ascii_alphabetic() {
                    key_code = Some(ch.to_ascii_uppercase() as u32);
                } else if ch.is_ascii_digit() {
                    key_code = Some(ch as u32);
                } else {
                    return None;
                }
            }
        }
    }
    key_code.map(|code| (modifiers, code))
}

/// 切换绳子窗口的显示状态：可见就隐藏，隐藏就按置顶显示且不抢焦点。
fn toggle_line() {
    // 正常运行时由界面线程统一创建/收起窗口；没有事件通道的测试场景回退到直连 HWND。
    if crate::rope::send(crate::rope::RopeEvent::Toggle) {
        return;
    }
    let raw = LINE_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // 用「界面层认为开着没有」判断，不看 IsWindowVisible：显示/收起动画期间窗口
    // 本身还是可见的，拿可见性做开关会在动画途中把第二次按键变成「再收一次」。
    if crate::win_frame::rope_intent_shown() {
        crate::win_frame::hide_rope(hwnd);
    } else {
        // 跟随鼠标模式：每次呼出都挪到鼠标所在显示器的顶部。
        if clip_store::settings::load_settings().0.line_display == "cursor" {
            if let Err(err) = crate::win_frame::place_on_cursor_monitor(hwnd, clip_core::scale::window_height()) {
                eprintln!("移动绳子窗口失败：{err}");
            }
        }
        // show_rope 内部按 SW_SHOWNOACTIVATE 显示，并且只移动位置、不重排 z 序。
        crate::win_frame::show_rope(hwnd);
    }
}

/// 快捷键线程的窗口过程：只处理 WM_HOTKEY，其余交给默认处理。
unsafe extern "system" fn hotkey_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_QUICK {
        register_quick(hwnd);
        return LRESULT(0);
    }
    if msg == WM_HOTKEY {
        if wparam.0 == 1 {
            toggle_line();
        } else if (2..=10).contains(&wparam.0) && !super::hotkey_capture::is_capturing() {
            let slot = wparam.0 - 2;
            let key = lparam.0 as u32;
            let matches = QUICK.lock().unwrap().as_ref().and_then(|specs| parse_quick(&specs[slot]))
                .is_some_and(|(mods, vk)| mods.0 == key & 0xFFFF && vk == key >> 16);
            if !matches || !quick_status()[slot] { return LRESULT(0); }
            let id = SLOTS.lock().unwrap()[slot];
            if let Some(id) = id { crate::clipboard::submit_selection(vec![id], true, crate::clipboard::paste_target()); }
        }
        return LRESULT(0);
    }
    // 改键：先记下旧组合键，注册成功才落库；失败把旧键装回去并回执 Err。
    if msg == WM_REBIND {
        let pending = PENDING.lock().ok().and_then(|mut slot| slot.take());
        let Some((new_spec, reply)) = pending else {
            return LRESULT(0);
        };
        let old_spec = SPEC.lock().map(|spec| spec.clone()).unwrap_or_default();
        let was_registered = REGISTERED.load(Ordering::Relaxed);
        unsafe {
            if was_registered {
                let _ = UnregisterHotKey(Some(hwnd), 1);
                REGISTERED.store(false, Ordering::Relaxed);
            }
        }
        let result = match parse(&new_spec) {
            Some((modifiers, key_code)) => unsafe {
                match RegisterHotKey(Some(hwnd), 1, modifiers, key_code) {
                    Ok(()) => {
                        REGISTERED.store(true, Ordering::Relaxed);
                        if let Ok(mut current) = SPEC.lock() {
                            *current = new_spec.clone();
                        }
                        Ok(())
                    }
                    Err(err) => {
                        // 新键装不上：把旧键原样装回去，别让用户手里的呼出键消失。
                        restore(hwnd, &old_spec);
                        eprintln!("改键注册失败（{new_spec}）：{err}");
                        Err(format!("注册失败：{err}"))
                    }
                }
            },
            None => {
                restore(hwnd, &old_spec);
                Err(format!("无法解析快捷键：{new_spec}"))
            }
        };
        if result.is_ok() {
            if let Ok(mut err) = STARTUP_ERROR.lock() {
                *err = None;
            }
        }
        register_quick(hwnd);
        let _ = reply.send(result);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 重新注册旧组合键（改键失败时用）；装不上就保持未注册状态。
fn restore(hwnd: HWND, spec: &str) {
    let Some((modifiers, key_code)) = parse(spec) else {
        return;
    };
    unsafe {
        if RegisterHotKey(Some(hwnd), 1, modifiers, key_code).is_ok() {
            REGISTERED.store(true, Ordering::Relaxed);
            eprintln!("已恢复旧快捷键：{spec}");
        } else {
            eprintln!("恢复旧快捷键失败：{spec}");
        }
    }
}

/// 改键：把新组合键交给快捷键线程注册，等它回执后再决定成败。
///
/// 注册成功才落库；失败会把旧热键装回去，调用方拿到的 Err 会显示在设置页。
pub fn rebind(spec: &str) -> Result<(), String> {
    if parse(spec).is_none() {
        return Err(format!("无法解析快捷键：{spec}"));
    }
    let raw = HOTKEY_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return Err("快捷键线程还没就绪".to_string());
    }
    let (reply, wait) = mpsc::channel();
    {
        let mut slot = PENDING.lock().map_err(|_| "改键队列不可用".to_string())?;
        if slot.is_some() {
            return Err("正在改键，请稍候".to_string());
        }
        *slot = Some((spec.to_string(), reply));
    }
    let posted = unsafe {
        PostMessageW(
            Some(HWND(raw as *mut core::ffi::c_void)),
            WM_REBIND,
            WPARAM(0),
            LPARAM(0),
        )
    };
    if let Err(err) = posted {
        if let Ok(mut slot) = PENDING.lock() {
            slot.take();
        }
        return Err(format!("通知改键失败：{err}"));
    }
    match wait.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(result) => result,
        Err(_) => {
            // 超时就把请求撤掉，免得下次改键被卡住。
            if let Ok(mut slot) = PENDING.lock() {
                slot.take();
            }
            Err("改键超时，请重试".to_string())
        }
    }
}

/// 在后台线程注册全局快捷键。
///
/// 初始注册失败（组合键被占用）**不退出线程**：消息窗口照建，设置页仍可改键。
pub fn spawn(spec: &str) -> Result<(), String> {
    // 线程需要 'static 数据，先把快捷键字符串转成拥有所有权的版本。
    let spec = spec.to_string();
    parse(&spec).ok_or_else(|| format!("无法解析快捷键：{spec}"))?;
    std::thread::spawn(move || unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return;
        };
        let class_name = wide("ClipLineHotkey");
        let window_name = wide("ClipLineHotkey");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hotkey_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_name.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        ) else {
            eprintln!("创建快捷键消息窗口失败");
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "nt_hotkey_error", "");
            return;
        };
        // 先挂出窗口句柄：之后无论初始组合键是否被别人占用，改键都能通知到这里。
        HOTKEY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        if let Ok(mut current) = SPEC.lock() {
            *current = spec.clone();
        }
        match parse(&spec) {
            Some((modifiers, key_code)) => {
                if let Err(err) = RegisterHotKey(Some(hwnd), 1, modifiers, key_code) {
                    // 被占用也继续跑消息循环，让用户能在设置页换一个组合键。
                    let reason = format!("注册全局快捷键失败（{spec}）：{err}");
                    eprintln!("{reason}");
                    crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "nt_hotkey_error", spec.clone());
                    if let Ok(mut slot) = STARTUP_ERROR.lock() {
                        *slot = Some(reason);
                    }
                } else {
                    REGISTERED.store(true, Ordering::Relaxed);
                }
            }
            None => {
                // spawn 入口已经校验过，这里理论上到不了。
                eprintln!("注册全局快捷键失败：无法解析 {spec}");
            }
        }
        // 自建消息循环：WM_HOTKEY 会投递到这个线程的窗口过程。
        register_quick(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn quick_bindings_require_modifiers_and_do_not_count_the_envelope() {
        assert!(parse_quick("Ctrl+Alt+1").is_some());
        for invalid in ["1", "Ctrl+Ctrl+1", "Win+1", "Ctrl+A+B", "Ctrl+F25"] {
            assert!(parse_quick(invalid).is_none(), "{invalid}");
        }
        let slots = first_slots([None, Some(7), Some(2)].into_iter().flatten());
        assert_eq!(slots, [Some(7), Some(2), None, None, None, None, None, None, None]);
        assert_eq!(first_slots(1..15)[8], Some(9));
    }

    /// 候选组合键：三个修饰键 + 高位 F 键，日常几乎没人用；但本机也可能被占用，
    /// 所以运行前实测哪个空闲，不在测试里写死按键。
    fn candidates() -> Vec<String> {
        (15..=24).map(|n| format!("Ctrl+Alt+Shift+F{n}")).collect()
    }

    /// 试着独占某个组合键；成功即说明它当前空闲。
    fn claim(spec: &str, id: i32) -> bool {
        match parse(spec) {
            Some((modifiers, key_code)) => {
                unsafe { RegisterHotKey(None, id, modifiers, key_code) }.is_ok()
            }
            None => false,
        }
    }

    fn release(id: i32) {
        unsafe {
            let _ = UnregisterHotKey(None, id);
        }
    }

    /// 挑两个当前空闲的组合键：一个交给程序，一个由测试线程占住模拟“被别的程序占用”。
    fn pick_two_free() -> Option<(String, String)> {
        let mut free = Vec::new();
        for spec in candidates() {
            if claim(&spec, 7) {
                release(7);
                free.push(spec);
                if free.len() == 2 {
                    return Some((free[0].clone(), free[1].clone()));
                }
            }
        }
        None
    }

    /// 等快捷键线程把消息窗口建好：反复改键，直到不再是“线程还没就绪”。
    fn wait_ready(spec: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rebind(spec) {
                Ok(()) => return true,
                Err(err) if err.contains("还没就绪") => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => return false,
            }
        }
        false
    }

    /// 别的程序已占用新组合键时：改键必须返回 Err，而且旧快捷键不能被丢掉。
    #[test]
    fn rebind_reports_failure_and_keeps_old_hotkey() {
        let Some((own, taken)) = pick_two_free() else {
            // 环境里候选组合键全被占：跳过并说明原因，不制造假绿的断言。
            eprintln!("跳过：找不到两个空闲组合键，无法验证改键失败路径");
            return;
        };

        // 测试线程先占住 taken，模拟“别的程序已经注册了这个组合键”。
        assert!(claim(&taken, 9), "测试线程应能占住 {taken}");
        assert!(spawn(&own).is_ok());
        assert!(wait_ready(&own), "快捷键线程没就绪，测试无法继续");

        let result = rebind(&taken);

        // 旧组合键应该还在程序手里：测试线程去抢应当失败。
        let still_held = !claim(&own, 8);
        release(8);
        release(9);

        assert!(
            still_held,
            "改键失败后旧快捷键被注销且没装回去，用户会彻底失去呼出键"
        );
        assert!(
            result.is_err(),
            "新组合键已被占用却返回 Ok（{result:?}），设置页会误报“已生效”"
        );
    }
}
