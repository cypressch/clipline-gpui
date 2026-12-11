//! 分类色板、存储值与 HSV 换算。

/// 八个预设分类色（存的时候存 #RRGGBB 的整数值，换主题不变）。
pub const CATEGORY_COLORS: [u32; 8] = [
    0xC0553B, // 砖红
    0xC08A2E, // 赭黄
    0x4A7C59, // 苔绿
    0x2F6F6B, // 松青
    0x2B6CB0, // 晴蓝
    0x8A5A87, // 藕紫
    0xD373A0, // 玫瑰
    0x4A4E56, // 石墨
];

/// 新建分类时的默认色（砖红）。
pub const DEFAULT_CATEGORY_COLOR: i64 = CATEGORY_COLORS[0] as i64;

/// 分类色从一个存储值取出来：合法就是它，非法（老数据/0）退回第一档。
pub fn color_of(stored: i64) -> u32 {
    // 标志位区分任意新色（含纯黑和低位蓝色）与旧数据中的小整数。
    if (0x1000000..=0x1FFFFFF).contains(&stored) {
        return stored as u32 & 0xFFFFFF;
    }
    let value = u32::try_from(stored).unwrap_or(0);
    if CATEGORY_COLORS.contains(&value) {
        value
    } else if value > 0xFF && value <= 0xFFFFFF {
        // 用户自定义过色值（不是八色之一）也认，别把颜色吃掉。
        value
    } else {
        CATEGORY_COLORS[0]
    }
}

/// HSV → #RRGGBB（h 0–360，s/v 0–1）。
pub(crate) fn hsv_rgb(hue: f32, sat: f32, value: f32) -> u32 {
    let h = ((hue % 360.0) + 360.0) % 360.0;
    let c = value * sat;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = value - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| (((v + m) * 255.0).round().clamp(0.0, 255.0)) as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
}

#[cfg(test)]
mod tests {
    use super::{CATEGORY_COLORS, color_of, hsv_rgb};

    /// 自定义取色：HSV 换算给确定值，网格不靠眼睛验；自定义色不能被 `color_of` 折回默认色。
    #[test]
    fn custom_picker_colors_are_well_formed() {
        assert_eq!(hsv_rgb(0., 0., 1.), 0xFFFFFF);
        assert_eq!(hsv_rgb(0., 1., 1.), 0xFF0000);
        assert_eq!(hsv_rgb(120., 1., 1.), 0x00FF00);
        assert_eq!(hsv_rgb(240., 1., 1.), 0x0000FF);
        assert_eq!(color_of(0x1000000), 0);
        assert_eq!(color_of(0x10000FF), 0x0000FF);
        assert_eq!(color_of(0x36789A), 0x36789A);
    }

    /// 八色都是合法值、互不相同，且都在灰调范围内（不是荧光色）。
    #[test]
    fn preset_colors_are_distinct_and_muted() {
        let mut seen = std::collections::HashSet::new();
        for value in CATEGORY_COLORS {
            assert!(seen.insert(value), "颜色不能重复：{value:06X}");
            let (r, g, b) = (
                (value >> 16) & 0xFF,
                (value >> 8) & 0xFF,
                value & 0xFF,
            );
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            assert!(max <= 0xD8, "不能太亮（刺眼）：{value:06X}");
            assert!(max - min <= 0xA0, "饱和度要低：{value:06X}");
        }
    }

    /// 存储值 → 颜色：合法值原样、0/负数回落第一档、自定义色值保留。
    #[test]
    fn color_of_falls_back_gracefully() {
        assert_eq!(color_of(0xC0553B), 0xC0553B);
        assert_eq!(color_of(0), CATEGORY_COLORS[0]);
        assert_eq!(color_of(-1), CATEGORY_COLORS[0]);
        // 不是八色之一但看起来是色值 → 保留
        assert_eq!(color_of(0x123456), 0x123456);
    }
}
