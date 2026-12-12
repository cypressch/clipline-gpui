//! 卡片底边的传输进度：绘制只吃一份快照，渲染期不查库、不扫盘。

use gpui_kit::*;
use ui_kit::progress;
use ui_kit::theme::rs;

/// 传输方向：发送与接收用两种颜色区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDirection {
    Send,
    Receive,
}

/// 传输阶段；进度条颜色只由它决定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferState {
    /// 已报价，等对方选目录。
    Waiting,
    /// 正在传字节。
    Running,
    /// 用户暂停，字节保留。
    Paused,
    /// 断线重连中，字节保留。
    Reconnecting,
    /// 传输失败，断点保留。
    Failed,
    /// 全部校验并已建卡。
    Complete,
}

/// 卡片渲染用的传输快照（由界面层从同步快照整理好再传进来）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardTransferUi {
    pub direction: TransferDirection,
    pub state: TransferState,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

// 稿里的五种状态色：发送赤陶、接收青、完成绿、暂停与重连琥珀、失败暗红。
const SEND: u32 = 0xA84E37;
const RECEIVE: u32 = 0x286D65;
const COMPLETE: u32 = 0x326849;
const HELD: u32 = 0x8B641D;
const FAILED: u32 = 0xA0363F;
/// 未完成轨道的纸灰底。
const TRACK: u32 = 0xEFE6DB;

impl CardTransferUi {
    /// 已确认字节比例，沿用 `clamp(done / max(total, 1), 0, 1)`。
    pub fn ratio(&self) -> f32 {
        progress::ratio(self.done_bytes, self.total_bytes)
    }

    /// 进度条颜色：状态优先，发送/接收只在未完成且未中断时区分。
    pub fn color(&self) -> Rgba {
        rgb(match self.state {
            TransferState::Complete => COMPLETE,
            TransferState::Paused | TransferState::Reconnecting => HELD,
            TransferState::Failed => FAILED,
            TransferState::Waiting | TransferState::Running => match self.direction {
                TransferDirection::Send => SEND,
                TransferDirection::Receive => RECEIVE,
            },
        })
    }

    /// 完成态进度条要留一段时间再收走（见 ui-rope/menu/view.rs 的 SENT_HOLD）。
    pub fn finished(&self) -> bool {
        self.state == TransferState::Complete
    }
}

/// 卡片底边那条 3px 进度条：压在纸面最后，宽度按比例填。
pub(crate) fn bottom_bar(transfer: &CardTransferUi) -> AnyElement {
    div()
        .absolute()
        .left(px(0.))
        .bottom(px(0.))
        .w_full()
        .h(progress::track_height())
        .rounded_bl(rs(10.))
        .rounded_br(rs(10.))
        .bg(rgb(TRACK))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(transfer.ratio()))
                .bg(transfer.color()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{CardTransferUi, TransferDirection, TransferState};

    fn ui(direction: TransferDirection, state: TransferState, done: u64) -> CardTransferUi {
        CardTransferUi {
            direction,
            state,
            done_bytes: done,
            total_bytes: 200,
        }
    }

    #[test]
    fn color_follows_state_before_direction() {
        let send = ui(TransferDirection::Send, TransferState::Running, 100);
        let receive = ui(TransferDirection::Receive, TransferState::Running, 100);
        assert_ne!(send.color(), receive.color());
        for state in [TransferState::Complete, TransferState::Paused, TransferState::Failed] {
            assert_eq!(ui(TransferDirection::Send, state, 100).color(), ui(TransferDirection::Receive, state, 100).color());
            assert_ne!(ui(TransferDirection::Send, state, 100).color(), send.color());
        }
        assert_eq!(ui(TransferDirection::Receive, TransferState::Reconnecting, 100).color(), ui(TransferDirection::Send, TransferState::Paused, 100).color());
    }

    #[test]
    fn ratio_is_snapshot_only() {
        assert_eq!(ui(TransferDirection::Send, TransferState::Running, 50).ratio(), 0.25);
        assert_eq!(ui(TransferDirection::Send, TransferState::Failed, 500).ratio(), 1.);
        let mut unknown = ui(TransferDirection::Receive, TransferState::Waiting, 0);
        unknown.total_bytes = 0;
        assert_eq!(unknown.ratio(), 0.);
    }
}
