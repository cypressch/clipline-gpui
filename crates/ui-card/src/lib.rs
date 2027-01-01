//! 卡片、纸夹、备注与缩略图的绘制。

pub mod cards;
pub mod clip;
pub mod dye;
pub mod fileicon;
pub mod glyph;
pub mod note;
pub mod peekimg;
pub mod scale;
pub mod search;
pub mod transfer;

/// 卡片怎么表示分类：顶部色带 / 牛皮标签 / 整纸淡染。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CardStyle {
    /// 卡顶 3px 通栏色带（默认）：最省、图片与颜色卡都成立。
    Band,
    /// 左上角 18 高牛皮标签：色点 + 分类名，唯一能读到名字的。
    Label,
    /// 整纸淡染 7% + 描边：区分度最强，但破了「纸卡恒白」。
    Tint,
}

impl CardStyle {
    /// 设置键 → 款式；认不出就回落色带。
    pub fn from_key(key: &str) -> Self {
        match key {
            "label" => CardStyle::Label,
            "tint" => CardStyle::Tint,
            _ => CardStyle::Band,
        }
    }
}

/// 备注常驻展示：纸底便签 / 卡下票根。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoteStyle {
    /// 纸底一条 22 高便签（默认）。
    Strip,
    /// 卡下票根：塞在纸下沿，上缘被纸压住。
    Stub,
}

impl NoteStyle {
    /// 已下线的款式（含 `ticket`）沿用旧配置读取，但显示为纸底便签。
    pub fn from_key(key: &str) -> Self {
        match key {
            "stub" => Self::Stub,
            _ => Self::Strip,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Strip => "strip",
            Self::Stub => "stub",
        }
    }
}

/// 晾衣绳文字整体缩放（百分比）。
static TEXT_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

/// 按当前字号百分比缩放一个像素值。
pub fn fs(value: f32) -> gpui_kit::Pixels {
    let scale = TEXT_SCALE.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0;
    gpui_kit::px(value * scale)
}

/// 在应用设置时同步字号（钳制到设置允许范围）。
pub fn set_font_scale(font_scale: u8) {
    TEXT_SCALE.store(font_scale.clamp(90, 130) as u32, std::sync::atomic::Ordering::Relaxed);
}
