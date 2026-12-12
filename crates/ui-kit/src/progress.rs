//! 手动媒体进度条：卡片底边与同步菜单共用同一套轨道高度与比例。

use gpui_kit::{Pixels, px};

/// 轨道高度：卡片底边和菜单行都用这 3px，不随卡片缩放变化。
pub const TRACK_H: f32 = 3.0;

/// 轨道高度（像素值）。
pub fn track_height() -> Pixels {
    px(TRACK_H)
}

/// 已确认字节的比例：`clamp(done / max(total, 1), 0, 1)`。
///
/// 总字节未知（0）时按 1 算，进度落回 0 而不是除零。
pub fn ratio(done: u64, total: u64) -> f32 {
    (done as f32 / total.max(1) as f32).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::ratio;

    #[test]
    fn ratio_clamps_and_survives_unknown_total() {
        assert_eq!(ratio(0, 0), 0.);
        assert_eq!(ratio(5, 0), 1.);
        assert_eq!(ratio(0, 10), 0.);
        assert_eq!(ratio(3, 10), 0.3);
        assert_eq!(ratio(10, 10), 1.);
        assert_eq!(ratio(12, 10), 1.);
    }
}
