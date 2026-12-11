//! 将卡纸几何与字级转换为 GPUI 像素。
use clip_core::scale::factor;
use gpui_kit::{Pixels, px};

pub(super) fn cs(value: f32) -> Pixels {
    px(value * factor())
}

pub(super) fn font(value: f32) -> Pixels {
    px((super::fs(value).as_f32() * factor()).clamp(10.5, 20.))
}
