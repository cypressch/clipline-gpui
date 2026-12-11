//! 染色样卡使用的颜色解析与换算。

use gpui_kit::rgb;

pub fn parse_dye(text: &str) -> Option<u32> {
    let text = text.trim().to_ascii_lowercase();
    let color: svgtypes::Color = if matches!(text.len(), 3 | 6) && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{text}").parse().ok()?
    } else {
        text.parse().ok()?
    };
    (color.alpha == 255).then(|| u32::from_be_bytes([0, color.red, color.green, color.blue]))
}

pub fn to_hsv(value: u32) -> (f32, f32, f32) {
    let c = rgb(value);
    let v = c.r.max(c.g).max(c.b);
    let d = v - c.r.min(c.g).min(c.b);
    let h = if d == 0. { 0. } else if v == c.r { (c.g - c.b) / d }
        else if v == c.g { 2. + (c.b - c.r) / d } else { 4. + (c.r - c.g) / d };
    (60. * h.rem_euclid(6.), if v == 0. { 0. } else { d / v }, v)
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_common_color_codes_without_discarding_alpha() {
        for input in ["#00F", "0000ff", "rgb(0, 0, 255)", "rgb(0 0 255)", "hsl(240, 100%, 50%)", "blue"] {
            assert_eq!(super::parse_dye(input), Some(0x0000FF), "{input}");
        }
        assert_eq!(super::parse_dye("#000"), Some(0));
        assert_eq!(super::parse_dye("#0000"), None);
        assert_eq!(super::parse_dye("nope"), None);
    }
}
