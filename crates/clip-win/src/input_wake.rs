//! 原生输入唤醒。窗口消息只发信号，业务逻辑仍在前台任务运行。

use raw_window_handle::HasWindowHandle;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{PostMessageW, WM_APP, WM_NCDESTROY},
    },
};

const WAKE: u32 = WM_APP + 17;

/// 只投递消息。零句柄及窗口销毁期间的投递失败静默跳过。
pub fn post(raw: isize) {
    if raw != 0 {
        let hwnd = HWND(raw as *mut _);
        let _ = unsafe { PostMessageW(Some(hwnd), WAKE, WPARAM(0), LPARAM(0)) };
    }
}

/// 在窗口线程绑定一个容量为一的信号通道，窗口销毁时关闭发送端。
pub fn subscribe(window: &impl HasWindowHandle) -> Option<async_channel::Receiver<()>> {
    let hwnd = crate::win_frame::hwnd_of(window).ok()?;
    let (tx, rx) = async_channel::bounded(1);
    attach(hwnd, tx).then_some(rx)
}

/// 窗口过程拥有发送端，安装失败时立即收回。
fn attach(hwnd: HWND, tx: async_channel::Sender<()>) -> bool {
    let data = Box::into_raw(Box::new(tx));
    if unsafe { SetWindowSubclass(hwnd, Some(proc), 1, data as usize).as_bool() } {
        true
    } else {
        drop(unsafe { Box::from_raw(data) });
        false
    }
}

/// 合并尚未消费的信号，销毁时先解除子类再释放发送端。
unsafe extern "system" fn proc(
    hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, data: usize,
) -> LRESULT {
    let tx = data as *mut async_channel::Sender<()>;
    match msg {
        WAKE => {
            let _ = unsafe { &*tx }.try_send(());
            return LRESULT(0);
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(proc), id);
            drop(Box::from_raw(tx));
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
            WINDOW_EX_STYLE, WS_POPUP,
        },
        core::w,
    };

    pub(crate) struct TestWindow(HWND);

    impl TestWindow {
        pub(crate) fn new() -> (Self, async_channel::Receiver<()>) {
            let window = Self(unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP,
                    0, 0, 1, 1, None, None, None, None,
                ).unwrap()
            });
            let (tx, rx) = async_channel::bounded(1);
            assert!(attach(window.0, tx));
            (window, rx)
        }

        pub(crate) fn raw(&self) -> isize {
            self.0.0 as isize
        }

        pub(crate) fn dispatch_wakes(&self) -> usize {
            let mut msg = MSG::default();
            let mut count = 0;
            while unsafe { PeekMessageW(&mut msg, Some(self.0), WAKE, WAKE, PM_REMOVE).as_bool() } {
                unsafe { DispatchMessageW(&msg) };
                count += 1;
            }
            count
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn posted_wake_reaches_window_and_closes_with_it() {
        let (window, rx) = TestWindow::new();
        post(window.raw());
        post(window.raw());
        assert_eq!(window.dispatch_wakes(), 2);
        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(rx.try_recv(), Err(async_channel::TryRecvError::Empty));
        drop(window);
        assert_eq!(rx.try_recv(), Err(async_channel::TryRecvError::Closed));
    }
}
