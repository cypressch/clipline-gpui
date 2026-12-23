//! 设计 token 与主题。
//!
//! P-01：原 5 套主题（soft / silver / linen / porcelain / graphite）全部保留，
//! 粉色作为**新增项**加入并默认选中；共 6 套。这里只定义自绘部分（绳、夹子、
//! 纸卡、底栏）需要的颜色，组件库主题另配。

use std::sync::atomic::{AtomicU8, Ordering};

use gpui_kit::{App, Pixels, Rgba, component::Theme, px};

static RADIUS_SCALE: AtomicU8 = AtomicU8::new(100);

/// 用设计稿的实际半径缩放；胶囊传半高而不是 999px，否则渲染时总会钳成满圆。
pub fn rs(base: f32) -> Pixels {
    px(base * f32::from(radius_percent()) / 100.)
}

pub(crate) fn radius_percent() -> u8 {
    RADIUS_SCALE.load(Ordering::Relaxed)
}

/// 在设置广播前同步自绘控件和组件库（下拉菜单、输入框等）。
pub(super) fn set_radius_scale(cx: &mut App, percent: u8) {
    if RADIUS_SCALE.swap(percent, Ordering::Relaxed) != percent {
        Theme::update(cx, |theme| {
            theme.radius = rs(6.);
            theme.radius_lg = rs(8.);
        });
    }
}

/// 一套主题的调色板。
/// M1 先把完整 token 定义出来，peg_top / ink_soft / accent / panel 会在后续界面用到。
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Palette {
    /// 绳子颜色。
    pub rope: Rgba,
    /// 夹子上半段颜色。
    pub peg_top: Rgba,
    /// 夹子下半段颜色。
    pub peg_bottom: Rgba,
    /// 纸卡底色。
    pub card: Rgba,
    /// 正文颜色。
    pub ink: Rgba,
    /// 次要文字颜色。
    pub ink_soft: Rgba,
    /// 强调色（默认粉）。
    pub accent: Rgba,
    /// 底栏底色。
    pub panel: Rgba,
}

/// JSON 预览固定使用浅色纸底，布尔和 null 共用字色。
pub struct JsonPalette {
    pub key: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub literal: Rgba,
    pub punctuation: Rgba,
}

pub fn json_palette() -> JsonPalette {
    use gpui_kit::rgb;
    JsonPalette {
        key: rgb(0x8C4A2F),
        string: rgb(0x2F6E4F),
        number: rgb(0xA2521F),
        literal: rgb(0x6B4A9C),
        punctuation: rgb(0x9A8D86),
    }
}

/// 主题标识；顺序即设置页里的展示顺序。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeId {
    /// 新增的粉色主题（默认）。
    Pink,
    /// 柔彩日常。
    Soft,
    /// 经典银灰。
    Silver,
    /// 棉麻木夹。
    Linen,
    /// 奶白轻盈。
    Porcelain,
    /// 石墨金属。
    Graphite,
}

/// 用户选择的强调色；theme 表示跟随主题。
pub fn accent_color(key: &str, fallback: gpui_kit::Rgba) -> gpui_kit::Rgba {
    match key {
        "terracotta" => gpui_kit::rgb(0xB4693C),
        "mint" => gpui_kit::rgb(0x4A7C59),
        "sky" => gpui_kit::rgb(0x2B6CB0),
        "navy" => gpui_kit::rgb(0x1F3A5F),
        "leica" => gpui_kit::rgb(0xC0352B),
        _ => fallback,
    }
}

/// 主题调色板 + 用户强调色覆盖。
pub fn palette_with_accent(theme: ThemeId, accent: &str) -> Palette {
    let mut palette = theme.palette();
    palette.accent = accent_color(accent, palette.accent);
    palette
}

/// 给颜色换一个 alpha（0–255），用于半透明底/浅色选中态。
pub fn with_alpha(color: gpui_kit::Rgba, alpha: u8) -> gpui_kit::Rgba {
    gpui_kit::Rgba {
        a: alpha as f32 / 255.0,
        ..color
    }
}

/// 设置里的字体族 → 实际要应用到界面的字体名；「跟随系统」返回 None。
///
/// 晾衣绳与设置窗共用这一个口径，免得两处各写一份、改一处忘另一处。
pub fn ui_font_family(settings: &clip_store::settings::Settings) -> Option<String> {
    let family = settings.font_family.trim();
    if family.is_empty() || family.eq_ignore_ascii_case("system") {
        None
    } else {
        Some(family.to_string())
    }
}

impl ThemeId {
    /// 把设置里保存的字符串解析成主题；未知值回落到粉色默认。
    pub fn from_key(key: &str) -> Self {
        match key {
            "soft" => ThemeId::Soft,
            "silver" => ThemeId::Silver,
            "linen" => ThemeId::Linen,
            "porcelain" => ThemeId::Porcelain,
            "graphite" => ThemeId::Graphite,
            _ => ThemeId::Pink,
        }
    }

    /// 主题在设置里保存的键名（设置页写回时使用）。
    #[allow(dead_code)]
    pub fn key(self) -> &'static str {
        match self {
            ThemeId::Pink => "pink",
            ThemeId::Soft => "soft",
            ThemeId::Silver => "silver",
            ThemeId::Linen => "linen",
            ThemeId::Porcelain => "porcelain",
            ThemeId::Graphite => "graphite",
        }
    }

    /// 该主题对应的调色板。
    pub fn palette(self) -> Palette {
        // 粉色是新增默认主题：纸卡纯白、绳子偏粉、夹子由浅粉到深粉。
        // rgb() 不是 const fn，这里用普通局部变量。
        let ink = gpui_kit::rgb(0x2e2a2c);
        let ink_soft = gpui_kit::rgb(0x6f666b);
        match self {
            ThemeId::Pink => Palette {
                rope: gpui_kit::rgb(0xe9c9d3),
                peg_top: gpui_kit::rgb(0xf7a8c4),
                peg_bottom: gpui_kit::rgb(0xe2648f),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xf27ba6),
                panel: gpui_kit::rgb(0xffffff),
            },
            ThemeId::Soft => Palette {
                rope: gpui_kit::rgb(0xc9b79a),
                peg_top: gpui_kit::rgb(0xe3b7a3),
                peg_bottom: gpui_kit::rgb(0xd97757),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xd97757),
                panel: gpui_kit::rgb(0xffffff),
            },
            ThemeId::Silver => Palette {
                rope: gpui_kit::rgb(0x9aa0a8),
                peg_top: gpui_kit::rgb(0xf2f3f5),
                peg_bottom: gpui_kit::rgb(0xb4b9c0),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xd97757),
                panel: gpui_kit::rgb(0xffffff),
            },
            ThemeId::Linen => Palette {
                rope: gpui_kit::rgb(0xb8a07a),
                peg_top: gpui_kit::rgb(0xead8b2),
                peg_bottom: gpui_kit::rgb(0xc3a570),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xd97757),
                panel: gpui_kit::rgb(0xffffff),
            },
            ThemeId::Porcelain => Palette {
                rope: gpui_kit::rgb(0xd7d7db),
                peg_top: gpui_kit::rgb(0xffffff),
                peg_bottom: gpui_kit::rgb(0xe4e4e8),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xd97757),
                panel: gpui_kit::rgb(0xffffff),
            },
            ThemeId::Graphite => Palette {
                rope: gpui_kit::rgb(0x4a4e56),
                peg_top: gpui_kit::rgb(0x5c616a),
                peg_bottom: gpui_kit::rgb(0x2e323a),
                card: gpui_kit::rgb(0xffffff),
                ink,
                ink_soft,
                accent: gpui_kit::rgb(0xd97757),
                panel: gpui_kit::rgb(0xffffff),
            },
        }
    }
}
