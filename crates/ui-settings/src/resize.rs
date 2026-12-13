//! 设置窗缩放和最大化。

use gpui_kit::*;
use clip_win::{resize::{self, Edge}, win_frame};
use super::SettingsView;
pub(super) use resize::Drag as ResizeDrag;

impl SettingsView {
    /// 按下边框热区：记下起点，然后开一个只活到松手的跟随循环。
    ///
    /// 每个显示帧采样一次系统光标，移出热区仍能拖，松手后不再预约帧。
    fn begin_resize(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        if self.restore_frame.is_some() || self.resize.is_some() {
            return;
        }
        self.resize = ResizeDrag::begin(edge, window, window.scale_factor());
        if self.resize.is_none() { return; }
        schedule_resize(window, cx.entity().downgrade());
    }

    pub(super) fn toggle_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resize.is_some() {
            return;
        }
        let (target, restore) = match self.restore_frame {
            Some(frame) => (Ok(frame), Ok(None)),
            None => (win_frame::monitor_work_frame(window), win_frame::window_frame(window).map(Some)),
        };
        let (Ok(target), Ok(restore), Ok(hwnd)) = (target, restore, win_frame::hwnd_of(window)) else {
            return;
        };
        let hwnd = hwnd.0 as isize;
        // 与拖拽共用无框定位，退出 GPUI 借用再发同步 WM_SIZE。
        cx.spawn(async move |this, cx| {
            match win_frame::apply_window_frame_raw(hwnd, target) {
                Ok(()) => {
                    let _ = this.update(cx, |view, cx| {
                        view.restore_frame = restore;
                        cx.notify();
                    });
                }
                Err(err) => eprintln!("{err}"),
            }
        }).detach();
    }
}

fn schedule_resize(window: &Window, view: WeakEntity<SettingsView>) {
    window.on_next_frame(move |window, cx| {
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let Ok(Some((hwnd, target))) = view.update(cx, |view, _| {
                let drag = view.resize.as_mut()?;
                Some((drag.hwnd, drag.next_frame((920., 640.), None)))
            }) else { return; };
            // App 不再被借用，系统的 WM_SIZE 可以同步更新 GPUI 的画布尺寸。
            let applied = target.is_none_or(|frame| win_frame::apply_window_frame_raw(hwnd, frame).is_ok());
            if applied && win_frame::left_button_down() {
                let _ = handle.update(cx, |_, window, _| schedule_resize(window, view));
            } else {
                let _ = view.update(cx, |view, _| view.resize = None);
            }
        }).detach();
    });
}

pub(super) fn grips(cx: &mut Context<SettingsView>, viewport: Size<Pixels>) -> Vec<Stateful<Div>> {
    resize::grips(cx, viewport, 14., SettingsView::begin_resize)
}
