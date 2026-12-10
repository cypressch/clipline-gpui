//! 入库前的图片重编码：把「要落盘的字节」压小，落盘与预览都用压缩后的版本。
//!
//! 规则（`plan`）：
//! - `png` / `bmp` / 静态 `gif` → WebP（档位决定无损还是有损）；
//! - `jpg` / `jpeg` / `jfif` / `webp`：无损档不动（JPEG 转 WebP 无损会涨一倍），
//!   有损档才重编码；
//! - 会丢信息的一律保留原字节：动图、`avif`、超过 [`MAX_PIXELS`] 的大图、
//!   无损档下的 16bit PNG；
//! - 编完比原字节还大就弃用（`None`），调用方照存原字节。
//!
//! 无损档编码后会回读比对像素，编坏了也当失败。
//!
//! 内存：解码后的 RGBA 由调用方持有（摄取时本来就要算像素哈希，不重复解码），
//! 编码器再占一份。40MP 有损编码实测峰值 615MB，所以有 [`MAX_PIXELS`] 这道闸。

use std::io::Cursor;

/// 压缩档位，与 `settings.image_compress` 的取值对齐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// 无损：像素逐点相同。
    Lossless,
    /// 高保真：WebP q90。
    High,
    /// 更小：WebP q80。
    Small,
}

impl Tier {
    /// 按设置里的键解析；不认识的一律按无损。
    pub fn from_key(value: &str) -> Self {
        match value {
            "high" => Self::High,
            "small" => Self::Small,
            _ => Self::Lossless,
        }
    }

    /// 存设置用的键。
    pub fn key(self) -> &'static str {
        match self {
            Self::Lossless => "lossless",
            Self::High => "high",
            Self::Small => "small",
        }
    }

    /// 有损质量；无损档是 `None`。
    fn quality(self) -> Option<f32> {
        match self {
            Self::Lossless => None,
            Self::High => Some(90.0),
            Self::Small => Some(80.0),
        }
    }

    /// 进程内缓存用的窄整数（档位每张图都要读，不每次查字符串）。
    pub fn index(self) -> u8 {
        match self {
            Self::Lossless => 0,
            Self::High => 1,
            Self::Small => 2,
        }
    }

    /// 从 [`Tier::index`] 读回来；越界按无损。
    pub fn from_index(value: u8) -> Self {
        match value {
            1 => Self::High,
            2 => Self::Small,
            _ => Self::Lossless,
        }
    }
}

/// 这张图是怎么压缩出来的，存 `asset.codec`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// 原字节照存（没压）。
    Kept,
    /// WebP 无损。
    Lossless,
    /// WebP 有损。
    Lossy,
}

impl Codec {
    /// 存表用的键。
    pub fn key(self) -> &'static str {
        match self {
            Self::Kept => "kept",
            Self::Lossless => "lossless",
            Self::Lossy => "lossy",
        }
    }

    /// 从表里读回来；坏值按 `Kept`。
    #[cfg(test)]
    pub fn from_key(value: &str) -> Self {
        match value {
            "lossless" => Self::Lossless,
            "lossy" => Self::Lossy,
            _ => Self::Kept,
        }
    }
}

/// 单张图重编码的像素上限（16M ≈ 4096×4096）。
///
/// 40.5MP 有损编码实测峰值 615MB、无损 403MB；16M 图有损只要 56MB。
/// 超过就留原字节，等以后有了分块/缩放再压。
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;

/// 无损档要回读比对像素的像素上限：多一次解码，只在小图上做。
const VERIFY_MAX_PIXELS: u64 = 4 * 1024 * 1024;

/// 一张图的处理决定。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plan {
    /// 原字节照存。
    Keep,
    /// 编成 WebP；`None` = 无损，`Some(q)` = 有损质量。
    Webp(Option<f32>),
}

/// 判定用到的图片事实。
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    /// 源扩展名（小写、不含点）。
    pub ext: &'static str,
    /// 宽 × 高。
    pub pixels: u64,
    /// 解出来的色深超过 8bit。
    pub sixteen_bit: bool,
    /// 动图（多帧 GIF）。
    pub animated: bool,
}

/// 决定这张图怎么处理。
pub fn plan(tier: Tier, facts: &Facts) -> Plan {
    if facts.pixels == 0 || facts.pixels > MAX_PIXELS || facts.animated {
        return Plan::Keep;
    }
    let lossless = tier.quality().is_none();
    match facts.ext {
        // JPEG 本身是压缩格式，再无损转 WebP 会涨一倍，无损档不动它。
        "jpg" | "jpeg" | "jfif" => {
            if lossless {
                Plan::Keep
            } else {
                Plan::Webp(tier.quality())
            }
        }
        // 已经是 WebP：无损档没必要换，有损档可以按档位重压。
        "webp" => {
            if lossless {
                Plan::Keep
            } else {
                Plan::Webp(tier.quality())
            }
        }
        "png" | "bmp" | "gif" => {
            // 16bit PNG 转 WebP 会掉成 8bit，无损档先不动它。
            if lossless && facts.sixteen_bit {
                Plan::Keep
            } else {
                Plan::Webp(tier.quality())
            }
        }
        // avif 现在还解不开（没开特性），别的怪扩展名也一样。
        _ => Plan::Keep,
    }
}

/// 重编码结果。
pub struct Output {
    /// 压缩后的字节。
    pub bytes: Vec<u8>,
    /// 落盘扩展名。
    pub ext: &'static str,
    /// 有损还是无损。
    pub codec: Codec,
}

/// 按档位重编码一张图；不改用（`Plan::Keep`）、编码失败、编完没变小都返回 `None`。
///
/// `rgba` 是已经解码好的像素（宽 × 高 × 4），`source_bytes` 是原件字节，
/// 用来判断「值不值得替换」。
#[allow(clippy::too_many_arguments)]
pub fn compress(
    rgba: &[u8],
    width: u32,
    height: u32,
    source_ext: &'static str,
    source_bytes: &[u8],
    tier: Tier,
    sixteen_bit: bool,
    animated: bool,
) -> Option<Output> {
    let facts = Facts {
        ext: source_ext,
        pixels: width as u64 * height as u64,
        sixteen_bit,
        animated,
    };
    let Plan::Webp(quality) = plan(tier, &facts) else {
        return None;
    };
    if rgba.len() != (facts.pixels * 4) as usize {
        return None;
    }
    let encoder = webp::Encoder::from_rgba(rgba, width, height);
    let bytes = match quality {
        Some(quality) => encoder.encode(quality).to_vec(),
        None => encoder.encode_lossless().to_vec(),
    };
    // 编完没比原件小就别换了（极小的 PNG 常见）。
    if bytes.is_empty() || bytes.len() >= source_bytes.len() {
        return None;
    }
    let codec = if quality.is_some() {
        Codec::Lossy
    } else {
        Codec::Lossless
    };
    // 无损档是硬承诺：回读比对，编坏了当失败处理。
    if codec == Codec::Lossless && facts.pixels <= VERIFY_MAX_PIXELS && !pixels_equal(&bytes, rgba)
    {
        return None;
    }
    Some(Output {
        bytes,
        ext: "webp",
        codec,
    })
}

/// 回读 WebP，逐点比对像素（含 alpha）。
fn pixels_equal(bytes: &[u8], rgba: &[u8]) -> bool {
    let Ok(back) = image::load_from_memory(bytes) else {
        return false;
    };
    back.to_rgba8().as_raw() == rgba
}

/// 这串 GIF 字节是不是多帧。
///
/// 只走块结构数「图像描述符」（0x2C），不解像素——动图解码会把每一帧都展开。
pub fn gif_is_animated(bytes: &[u8]) -> bool {
    // 头 6 字节 + 逻辑屏描述符 7 字节。
    if bytes.len() < 13 {
        return false;
    }
    // 全局色表紧跟在描述符后面，不跳过就会被当成未知块。
    let packed = bytes[10];
    let mut index = 13
        + if packed & 0x80 != 0 {
            3 * (1 << ((packed & 0x07) + 1))
        } else {
            0
        };
    let mut frames = 0;
    while index < bytes.len() {
        match bytes[index] {
            // 图像描述符：9 字节（含 packed），之后可能有局部色表，再是 LZW 块。
            0x2C => {
                frames += 1;
                if frames > 1 {
                    return true;
                }
                if index + 10 > bytes.len() {
                    return false;
                }
                let packed = bytes[index + 9];
                index += 10;
                if packed & 0x80 != 0 {
                    index += 3 * (1 << ((packed & 0x07) + 1));
                }
                // 解压数据：首字节是 LZW 最小码长，之后是连续的 (长度, 数据) 块，0 结束。
                index += 1;
                while index < bytes.len() && bytes[index] != 0 {
                    index += 1 + bytes[index] as usize;
                }
                index += 1;
            }
            // 扩展块：标签 + 连续子块。
            0x21 => {
                index += 2;
                while index < bytes.len() && bytes[index] != 0 {
                    index += 1 + bytes[index] as usize;
                }
                index += 1;
            }
            // 文件结束。
            0x3B => return false,
            _ => return false,
        }
    }
    false
}

/// 把字节里的图片解成 RGBA，顺带给出尺寸、是否 16bit。
///
/// 只给迁移/重压这种「手上只有文件」的路径用；摄取路径自己已经解过了。
pub fn decode(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, bool)> {
    let image = image::load_from_memory(bytes).ok()?;
    let sixteen_bit = matches!(
        image.color(),
        image::ColorType::L16
            | image::ColorType::La16
            | image::ColorType::Rgb16
            | image::ColorType::Rgba16
    );
    let (width, height) = (image.width(), image.height());
    let rgba = image.to_rgba8().into_raw();
    Some((rgba, width, height, sixteen_bit))
}

/// 把 RGBA 编成 PNG 字节（位图没有原格式时用，压不动时的退路）。
pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut bytes = Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut bytes,
        rgba,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| format!("编码 PNG 失败：{e}"))?;
    Ok(bytes.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(ext: &'static str, pixels: u64) -> Facts {
        Facts {
            ext,
            pixels,
            sixteen_bit: false,
            animated: false,
        }
    }

    /// 无损档：PNG 转 WebP，像素一点不差。
    #[test]
    fn lossless_png_becomes_smaller_webp_with_same_pixels() {
        let (width, height) = (80u32, 60u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[(x * 3) as u8, (y * 5) as u8, 40, 255]);
            }
        }
        let png = encode_png(&rgba, width, height).unwrap();
        let out = compress(
            &rgba,
            width,
            height,
            "png",
            &png,
            Tier::Lossless,
            false,
            false,
        )
        .expect("纯色渐变 PNG 应该能压小");
        assert_eq!(out.ext, "webp");
        assert_eq!(out.codec, Codec::Lossless);
        assert!(out.bytes.len() < png.len());
        let back = image::load_from_memory(&out.bytes).unwrap().to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
    }

    /// 无损档：JPEG 不动（转 WebP 无损会涨）。
    #[test]
    fn lossless_keeps_jpeg() {
        assert_eq!(plan(Tier::Lossless, &facts("jpg", 4_000_000)), Plan::Keep);
    }

    /// 有损档：JPEG 转 WebP。
    #[test]
    fn lossy_reencodes_jpeg() {
        assert_eq!(
            plan(Tier::High, &facts("jpg", 4_000_000)),
            Plan::Webp(Some(90.0))
        );
        assert_eq!(
            plan(Tier::Small, &facts("png", 4_000_000)),
            Plan::Webp(Some(80.0))
        );
    }

    /// 动图、超上限、16bit（无损档）、avif 都留原字节。
    #[test]
    fn keeps_what_it_cannot_fix() {
        let mut animated = facts("gif", 1_000);
        animated.animated = true;
        assert_eq!(plan(Tier::Small, &animated), Plan::Keep);
        assert_eq!(plan(Tier::Small, &facts("png", MAX_PIXELS + 1)), Plan::Keep);
        assert_eq!(
            plan(Tier::Small, &facts("png", MAX_PIXELS)),
            Plan::Webp(Some(80.0))
        );
        let mut wide = facts("png", 1_000);
        wide.sixteen_bit = true;
        assert_eq!(plan(Tier::Lossless, &wide), Plan::Keep);
        assert_eq!(plan(Tier::High, &wide), Plan::Webp(Some(90.0)));
        assert_eq!(plan(Tier::Lossless, &facts("avif", 1_000)), Plan::Keep);
        assert_eq!(plan(Tier::Lossless, &facts("png", 0)), Plan::Keep);
    }

    /// 编完没变小就弃用（比如输入本身就是几字节）。
    #[test]
    fn drops_output_when_not_smaller() {
        let rgba = [10u8, 20, 30, 255];
        // 原件只写了 4 字节：编出来的 WebP 一定比它大。
        assert!(compress(&rgba, 1, 1, "png", &[0u8; 4], Tier::Lossless, false, false).is_none());
    }

    /// 像素长度对不上直接弃用，不喂给编码器。
    #[test]
    fn rejects_wrong_buffer_length() {
        assert!(
            compress(
                &[1u8, 2, 3],
                10,
                10,
                "png",
                &[0u8; 99],
                Tier::Lossless,
                false,
                false
            )
            .is_none()
        );
    }

    /// 单帧 GIF 不算动图；两帧才算。
    #[test]
    fn detects_animated_gif() {
        let one = single_frame_gif();
        assert!(!gif_is_animated(&one));
        let two = two_frame_gif();
        assert!(gif_is_animated(&two), "两帧 GIF 要认出来");
    }

    /// 一帧的 GIF 字节。
    fn single_frame_gif() -> Vec<u8> {
        let frame = image::Frame::new(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([9, 9, 9, 255]),
        ));
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            encoder.encode_frame(frame).unwrap();
        }
        bytes.into_inner()
    }

    /// 两帧的 GIF 字节。
    fn two_frame_gif() -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for value in [1u8, 2] {
                encoder
                    .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
                        4,
                        4,
                        image::Rgba([value, value, value, 255]),
                    )))
                    .unwrap();
            }
        }
        bytes.into_inner()
    }

    /// 档位键往返。
    #[test]
    fn tier_keys_round_trip() {
        for tier in [Tier::Lossless, Tier::High, Tier::Small] {
            assert_eq!(Tier::from_key(tier.key()), tier);
        }
        assert_eq!(Tier::from_key("乱写"), Tier::Lossless);
        assert_eq!(Codec::from_key("乱写"), Codec::Kept);
    }
}
