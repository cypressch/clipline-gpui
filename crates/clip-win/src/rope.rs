//! 晾衣绳窗口的生命周期事件：原生线程投递，界面线程统一处理窗口创建、收起和销毁。

use async_channel::{Receiver, Sender, bounded};
use std::sync::OnceLock;

/// 绳子窗口需要界面线程处理的事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RopeEvent {
    /// 快捷键或托盘左键切换显示状态。
    Toggle,
    /// 收起动画结束，窗口已经隐藏，可以销毁窗口并释放渲染资源。
    Hidden,
    /// 托盘右键锚点，单位为物理像素。
    TrayMenu(i32, i32),
    Shortcut(clip_store::settings::Shortcut),
}

static EVENTS: OnceLock<(Sender<RopeEvent>, Receiver<RopeEvent>)> = OnceLock::new();

/// 创建并取得事件通道；只安装一次，返回给界面线程的接收端。
pub fn install() -> Receiver<RopeEvent> {
    EVENTS
        .get_or_init(|| {
            let (tx, rx) = bounded(32);
            (tx, rx)
        })
        .1
        .clone()
}

/// 从原生线程投递事件；界面线程尚未安装通道时返回 false，由调用方走本地回退。
pub fn send(event: RopeEvent) -> bool {
    EVENTS
        .get()
        .is_some_and(|(tx, _)| tx.try_send(event).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_round_trip_after_install() {
        let rx = install();
        while rx.try_recv().is_ok() {}
        assert!(send(RopeEvent::Toggle));
        assert_eq!(rx.try_recv(), Ok(RopeEvent::Toggle));
        assert!(send(RopeEvent::Hidden));
        assert_eq!(rx.try_recv(), Ok(RopeEvent::Hidden));
    }
}
