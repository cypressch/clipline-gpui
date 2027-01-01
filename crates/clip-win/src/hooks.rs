//! Windows 钩子向应用投递通知及预览输入。

use std::sync::OnceLock;

use clip_core::model::ClipItem;

/// 预览卡上的拖拽平移事件（屏幕物理像素坐标）。
///
/// 为什么也走钩子：预览窗没拿到焦点时，第一下左键会被系统当成「激活窗口」吞掉，
/// gpui 的 on_mouse_down / pressed_button 全都不动（实机 + 注入双证）。
/// 低级鼠标钩子能看到所有左键，与焦点无关。
pub enum PanEvent {
    /// 按下：记下起点。
    Start(f32, f32, bool),
    /// 拖动到某点。
    Move(f32, f32),
    /// 松手。
    End,
}

pub enum NotifyClass {
    Copy,
    Result,
    Error,
}

pub struct Hooks {
    pub notice: fn(NotifyClass, &'static str, String),
    pub count: fn(NotifyClass, &'static str, usize),
    pub copied: fn(&ClipItem, Option<(u32, u32)>),
    pub paste: fn(),
    pub open_hwnd: fn() -> Option<isize>,
    pub queue_pan: fn(PanEvent),
    pub queue_wheel: fn(f32, bool),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// 在应用启动时注册通知与预览回调。
pub fn register_hooks(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

pub(crate) mod notify {
    pub(crate) use super::NotifyClass as Class;
    use super::{ClipItem, HOOKS};

    /// 转交一条通知给应用。
    pub(crate) fn notice(class: Class, label: &'static str, detail: impl Into<String>) {
        if let Some(hooks) = HOOKS.get() {
            (hooks.notice)(class, label, detail.into());
        }
    }

    /// 转交带计数的通知给应用。
    pub(crate) fn count(class: Class, label: &'static str, count: usize) {
        if let Some(hooks) = HOOKS.get() {
            (hooks.count)(class, label, count);
        }
    }

    /// 通知应用卡片已写入历史。
    pub(crate) fn copied(item: &ClipItem, size: Option<(u32, u32)>) {
        if let Some(hooks) = HOOKS.get() {
            (hooks.copied)(item, size);
        }
    }

    /// 通知应用触发了粘贴快捷键。
    pub(crate) fn paste() {
        if let Some(hooks) = HOOKS.get() {
            (hooks.paste)();
        }
    }
}

pub(crate) mod preview {
    pub(crate) use super::PanEvent;
    use super::HOOKS;

    /// 读当前预览窗的原生句柄。
    pub(crate) fn open_hwnd() -> Option<isize> {
        HOOKS.get().and_then(|hooks| (hooks.open_hwnd)())
    }

    /// 检查预览窗是否打开。
    pub(crate) fn is_open() -> bool {
        open_hwnd().is_some()
    }

    /// 转交鼠标平移事件。
    pub(crate) fn queue_pan(event: PanEvent) {
        if let Some(hooks) = HOOKS.get() {
            (hooks.queue_pan)(event);
        }
    }

    /// 转交鼠标滚轮事件。
    pub(crate) fn queue_wheel(delta: f32, ctrl: bool) {
        if let Some(hooks) = HOOKS.get() {
            (hooks.queue_wheel)(delta, ctrl);
        }
    }
}
