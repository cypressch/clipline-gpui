//! 卡纸几何与整窗高度，操作层不使用这些尺寸。
use gpui_kit::{Pixels, px};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

pub(crate) const MIN: u8 = 80;
pub(crate) const MAX: u8 = 150;
pub(crate) const fn default_percent() -> u8 { 100 }
static PERCENT: AtomicU8 = AtomicU8::new(default_percent());

pub(crate) fn set(percent: u8) { PERCENT.store(percent.clamp(MIN, MAX), Relaxed); }
pub(crate) fn percent() -> u8 { PERCENT.load(Relaxed) }
pub(crate) fn factor() -> f32 { percent() as f32 / 100. }
pub(super) fn cs(value: f32) -> Pixels { px(value * factor()) }
pub(super) fn pitch() -> f32 { 200. * factor() }
pub(super) fn font(value: f32) -> Pixels {
    px((super::fs(value).as_f32() * factor()).clamp(10.5, 20.))
}
pub(crate) fn dimensions(percent: u8) -> (f32, f32) {
    let s = percent.clamp(MIN, MAX) as f32 / 100.;
    (180. * s, 204. * s)
}
pub(crate) fn window_height() -> f32 { height(percent()) }
fn height(percent: u8) -> f32 {
    (183. + 235. * (percent as f32 / 100.)).ceil().max(427.)
}
/// 末张不需要右侧节距间隙；宽屏不再受 14 张的旧上限影响。
pub(super) fn capacity(stage_width: f32, pitch: f32) -> usize {
    ((stage_width / pitch + 0.1).floor() as usize).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_screen_uses_full_width_at_every_zoom() {
        assert_eq!([160., 200., 300.].map(|p| capacity(1900., p)), [11, 9, 6]);
        assert_eq!([160., 200., 300.].map(|p| capacity(3820., p)), [23, 19, 12]);
        assert_eq!(capacity(299., 300.), 1);
    }

    #[test]
    fn largest_card_and_ticket_clear_the_dock() {
        assert_eq!(height(80), 427.);
        assert_eq!(height(150), 536.);
        for percent in MIN..=MAX {
            let ticket_bottom = 117. + 235. * (percent as f32 / 100.);
            assert!(height(percent) - 45. - ticket_bottom >= 21.);
        }
    }
}
