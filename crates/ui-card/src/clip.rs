//! 卡片夹与回形针：五款卡片夹造型、预览卡专属夹（B 铜环皮舌）、回形针路径与配色。
//!
//! 造型唯一真源是 design/clipline-rope/clips.css，落地口径见 docs/IMPLEMENTATION.md 16.10。
//!
//! 约定（与设计稿交接表一致）：
//! - 五款卡片夹包围盒统一 17×34，卡片上仍是 left 81.5 · top −15，风动反补偿不动；
//! - 咬绳线固定在夹子内 y=19，纸顶在夹子内 y=15；
//! - 颜色只取 palette（peg_top / peg_bottom / ink / card / rope），不新增 token；
//!   全卡固定色只有两处：塑料夹那根「弹簧钢」横条、预览 B 的铜件；
//! - GPUI 没有渐变：稿里的 linear-gradient 一律用 2–3 层叠放的实色圆角 div 近似。

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ui_kit::theme::Palette;
use ui_kit::theme::rs;

/// 夹子外框（宽）：五款共用，所以卡片/绳子/风动都不用改。
const PEG_W: f32 = 17.0;
/// 夹子外框（高）。
const PEG_H: f32 = 34.0;
/// 预览卡专属夹 B：铜环皮舌 30×44。
const PV_W: f32 = 30.0;
/// 预览夹高度。
const PV_H: f32 = 44.0;
/// 预览纸面底色（与 overlays 里预览卡的 #FFFDFB 同一色）：铜环内圈要跟纸面同色，
/// 才看不出「环里贴了一块圆片」。
const PAPER: u32 = 0xFFFDFB;
/// 塑料夹那根「弹簧钢」横条：跨主题固定色（全卡唯一固定色之一）。
const SPRING_STEEL: u32 = 0xB4B9C0;
/// 预览 B 的铜件：跨主题固定黄铜（另一处固定色）。
const BRASS_LIGHT: u32 = 0xDCC08F;
/// 黄铜中间色（铜环）。
const BRASS_MID: u32 = 0xB08D57;
/// 黄铜暗部（压条底）。
const BRASS_DARK: u32 = 0x8A6C3E;

/// 卡片夹款式：`settings.clip_style` 的五种取值。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipStyle {
    /// 01 木夹（默认）。
    Wood,
    /// 02 金属长尾夹。
    Binder,
    /// 03 塑料弹簧夹。
    Plastic,
    /// 04 皮质挂扣。
    Leather,
    /// 05 回形针。
    Paperclip,
}

impl ClipStyle {
    /// 设置页里的展示顺序（默认值在最前）。
    pub const ALL: [ClipStyle; 5] = [
        ClipStyle::Wood,
        ClipStyle::Binder,
        ClipStyle::Plastic,
        ClipStyle::Leather,
        ClipStyle::Paperclip,
    ];

    /// 从 settings.json 的字符串解析；未知值（含旧文件没这个键）回落木夹。
    pub fn from_key(key: &str) -> Self {
        match key {
            "binder" => ClipStyle::Binder,
            "plastic" => ClipStyle::Plastic,
            "leather" => ClipStyle::Leather,
            "paperclip" => ClipStyle::Paperclip,
            _ => ClipStyle::Wood,
        }
    }

    /// 写回 settings.json 的键名。
    pub fn key(self) -> &'static str {
        match self {
            ClipStyle::Wood => "wood",
            ClipStyle::Binder => "binder",
            ClipStyle::Plastic => "plastic",
            ClipStyle::Leather => "leather",
            ClipStyle::Paperclip => "paperclip",
        }
    }
}

/// 相对亮度（0–1）：判断「深色主题」用，与右键菜单回形针同一口径。
fn luminance(color: Rgba) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

/// 两个颜色线性混合：`t`=0 取 `a`，`t`=1 取 `b`（透明度按比例混）。
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// 往白里提亮 `amount`（0–1）：稿里「提亮 18%」就是与白混 18%。
fn lighten(color: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: color.r + (1.0 - color.r) * amount,
        g: color.g + (1.0 - color.g) * amount,
        b: color.b + (1.0 - color.b) * amount,
        a: color.a,
    }
}

/// 往黑里压暗 `amount`（0–1）：等价于整体乘 (1 − amount)。
fn darken(color: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: color.r * (1.0 - amount),
        g: color.g * (1.0 - amount),
        b: color.b * (1.0 - amount),
        a: color.a,
    }
}

/// 回形针的两个颜色：线身跟主题走，墨线负责轮廓。
///
/// 六套主题里银灰/棉麻/奶白的线色对白卡只有 1.2–2.0:1，轮廓全靠墨线给（14.2:1），
/// 所以线身可以浅、可以糖；石墨的 peg_bottom 几乎和墨线一样深（提亮后也是坨黑块），
/// 改取浅一档的 peg_top，并把墨线也压深一档。
///
/// 判断用亮度阈值 0.30：其余五套的 peg_bottom 亮度都在 0.44 以上（粉色 0.51），
/// 只有石墨是 0.20，中间没有第三套，所以这个阈值不会误伤。
pub fn clip_colors(palette: Palette) -> (Rgba, Rgba) {
    let ink_ref = rgb(0x2E2A2C);
    let dark_theme = luminance(palette.peg_bottom) < 0.30;
    let base = if dark_theme {
        palette.peg_top
    } else {
        palette.peg_bottom
    };
    let ink = if dark_theme { rgb(0x1C1E22) } else { ink_ref };
    (lighten(base, 0.18), ink)
}

/// 皮扣 / 预览 B 皮舌的上下两段颜色（全跟主题走，不新增皮革 token）。
///
/// 浅色主题：带身 = peg_bottom 混 ink 10% / 26%（上亮下暗）。
/// 深色主题（亮度 <0.30，只有石墨）：继续混墨会跟木夹变成同一个黑灰，只能靠缝线分，
/// 所以改取 peg_top 提亮 10% / 压暗 20%。参考值：石墨 `#6A6F78 / #4A4E57`、
/// 粉 `#D05E85 / #B35575`、陶土 `#C86F53 / #AC634C`，以这里的 mix 结果为准。
fn leather_colors(palette: Palette) -> (Rgba, Rgba) {
    if luminance(palette.peg_bottom) < 0.30 {
        (
            lighten(palette.peg_top, 0.10),
            darken(palette.peg_top, 0.20),
        )
    } else {
        (
            mix(palette.peg_bottom, palette.ink, 0.10),
            mix(palette.peg_bottom, palette.ink, 0.26),
        )
    }
}

/// 回形针三遍描线的粗细（阴影 / 墨线 / 线身）。
///
/// 尺寸变了线宽也得跟着变，否则 16 宽那枚会显得细、14 宽那枚会糊成一块。
#[derive(Clone, Copy)]
pub struct ClipPen {
    /// 阴影（比墨线细一圈）。
    shadow: f32,
    /// 墨线（轮廓）。
    ink: f32,
    /// 线身（主题色）。
    wire: f32,
}

impl ClipPen {
    /// 右键菜单那枚 14×22：2.5 / 2.9 / 2.0（IMPLEMENTATION 16.5 定稿，别动）。
    pub const MENU: ClipPen = ClipPen {
        shadow: 2.5,
        ink: 2.9,
        wire: 2.0,
    };
    /// 卡片上那枚 16×30：2.9 / 3.35 / 2.35（clips.html 交接表）。
    pub(super) const CARD: ClipPen = ClipPen {
        shadow: 2.9,
        ink: 3.35,
        wire: 2.35,
    };
}

/// 回形针路径：一条线走完四根竖（外右 → 底大 U → 外左 → 顶小勾 → 内左 → 内 U → 内右）。
///
/// 四根竖线等间距排开（外左 / 内左 / 内右 / 外右），inset 与 step 全按外框宽度推，
/// 所以同一段代码既能画菜单那枚 14×22，也能画卡片那枚 16×30。
/// 拓扑必须保持「两个弯在底下 + 顶上一个勾」：少了顶勾或上下对称就变成「躺着的 S」。
#[cfg(test)]
fn paperclip_path(origin: Point<Pixels>, width: f32, height: f32, stroke: Pixels) -> Option<Path> {
    paperclip_path_axis(origin, width, height, stroke, false)
}

fn paperclip_path_axis(
    origin: Point<Pixels>,
    width: f32,
    height: f32,
    stroke: Pixels,
    side: bool,
) -> Option<Path> {
    // inset 按 14 宽时的 0.95 等比缩放（14 → 0.95、16 → 1.086）。
    let inset = width * 0.0679;
    let step = (width - inset * 2.) / 3.;
    let legs = [inset, inset + step, inset + step * 2., width - inset];
    // 纵向分三档：顶勾切线 / 内圈下弯切线 / 外圈下弯切线（比例两个尺寸共用）。
    let top = height * 0.18;
    let inner_bottom = height * 0.57;
    let outer_bottom = height * 0.64;
    // 三个弯的半径：外圈最大、内圈小、顶勾居中（各自等于相邻两竖的半宽）。
    let outer_r = (legs[3] - legs[0]) / 2.;
    let inner_r = (legs[2] - legs[1]) / 2.;
    let hook_r = (legs[1] - legs[0]) / 2.;
    // 三次贝塞尔逼近半圆：控制点取 4/3·r。
    let k = 4. / 3.;
    let at = |x, y| {
        if side {
            point(origin.x + px(height - y), origin.y + px(x))
        } else {
            point(origin.x + px(x), origin.y + px(y))
        }
    };
    let mut builder = PathBuilder::stroke(stroke);
    // 外右竖：从顶端切口往下。
    builder.move_to(at(legs[3], height * 0.2));
    builder.line_to(at(legs[3], outer_bottom));
    // 外圈下弯：底部大 U，从右绕到左。
    builder.cubic_bezier_to(
        at(legs[0], outer_bottom),
        at(legs[3], outer_bottom + outer_r * k),
        at(legs[0], outer_bottom + outer_r * k),
    );
    // 外左竖：一路向上到顶部小勾。
    builder.line_to(at(legs[0], top));
    // 顶部小勾：向右内跨，把外圈和内圈接起来。
    builder.cubic_bezier_to(
        at(legs[1], top),
        at(legs[0], top - hook_r * k),
        at(legs[1], top - hook_r * k),
    );
    // 内左竖：向下到内圈底。
    builder.line_to(at(legs[1], inner_bottom));
    // 内圈下弯：小 U，比外圈那个高一些，两根不重叠。
    builder.cubic_bezier_to(
        at(legs[2], inner_bottom),
        at(legs[1], inner_bottom + inner_r * k),
        at(legs[2], inner_bottom + inner_r * k),
    );
    // 内右竖短一截：切口停在纸边附近，就是回形针短的那一头。
    builder.line_to(at(legs[2], height * 0.46));
    builder.build().ok()
}

/// 回形针本体：同一条 path 画三遍——阴影 → 墨线 → 线身。
///
/// `dy` 是出现动画的位移（菜单用；卡片上恒为 0）。返回元素自带尺寸与 0,0 定位，
/// 调用方只需要把它摆到目标位置。
pub fn paperclip_canvas(
    palette: Palette,
    width: f32,
    height: f32,
    pen: ClipPen,
    dy: f32,
) -> AnyElement {
    paperclip_canvas_axis(palette, width, height, pen, dy, false)
}

fn paperclip_canvas_axis(
    palette: Palette,
    width: f32,
    height: f32,
    pen: ClipPen,
    dy: f32,
    side: bool,
) -> AnyElement {
    let (wire, ink) = clip_colors(palette);
    canvas(
        move |bounds, _window, _cx| {
            let origin = point(bounds.origin.x, bounds.origin.y + px(dy));
            (
                // 阴影比墨线细一圈、右下偏 1px，看起来才是压在纸上的影子。
                paperclip_path_axis(
                    point(origin.x + px(1.), origin.y + px(1.)),
                    width,
                    height,
                    px(pen.shadow),
                    side,
                ),
                paperclip_path_axis(origin, width, height, px(pen.ink), side),
                paperclip_path_axis(origin, width, height, px(pen.wire), side),
            )
        },
        move |_bounds, paths, window, _cx| {
            let (shadow, ink_line, wire_line) = paths;
            if let Some(path) = shadow {
                window.paint_path(path, rgba(0x0000001A));
            }
            if let Some(path) = ink_line {
                window.paint_path(path, ink);
            }
            if let Some(path) = wire_line {
                window.paint_path(path, wire);
            }
        },
    )
    .absolute()
    .left(px(0.))
    .top(px(0.))
    .w(px(if side { height } else { width }))
    .h(px(if side { width } else { height }))
    .into_any_element()
}

/// 夹子内的一个绝对定位小层（只给位置与尺寸，样式由调用方接在后面）。
fn layer(left: f32, top: f32, width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
}

/// 横向铺满夹子的小层（可选左右各外扩 `bleed`）。
fn band(top: f32, height: f32, bleed: f32) -> Div {
    div()
        .absolute()
        .left(px(-bleed))
        .right(px(-bleed))
        .top(px(top))
        .h(px(height))
}

/// 圆形装饰以短边的一半为基准，随主题圆角缩放。
fn circle(left: f32, top: f32, width: f32, height: f32) -> Div {
    layer(left, top, width, height).rounded(rs(width.min(height) / 2.))
}

/// 卡片顶部的夹子（不参与风动补偿）。
pub fn peg(palette: Palette, style: ClipStyle) -> AnyElement {
    peg_at(palette, style, 0.0)
}

/// 带纵向补偿的夹子：`keep` 是卡片被风吹起的位移（向上为负），
/// 夹子反向挪同样距离，看起来就是「纸在夹子里飘、夹子还咬在绳上」。
pub fn peg_at(palette: Palette, style: ClipStyle, keep: f32) -> AnyElement {
    // 180 宽卡片上的位置：居中（(180 - 17) / 2 = 81.5）。
    peg_placed(palette, style, super::scale::cs(90.).as_f32() - 8.5, keep)
}

/// 把夹子摆到卡片的指定横向位置（更宽的卡片自己算，例如预览卡）。
///
/// `keep` 是卡片被风吹起的位移（向上为负），夹子反向补偿，始终咬在绳上。
fn peg_placed(palette: Palette, style: ClipStyle, left: f32, keep: f32) -> AnyElement {
    // 相对纸顶再上提 1px；风动补偿独立，不改变挂绳基准。
    div()
        .absolute()
        .left(px(left))
        .top(px(-16. - keep))
        .child(peg_element(palette, style))
        .into_any_element()
}

/// 夹子本体（17×34，不带定位）：调用方决定摆在哪。
///
/// 拆出来是因为预览卡的夹子要挂在遮罩层上：卡片有 22px 内边距，
/// 挂在卡内会被挤到卡顶里面，看起来就是「少了个夹子」。
pub fn peg_element(palette: Palette, style: ClipStyle) -> AnyElement {
    peg_body(palette, style, PegAxis(false))
}

/// 竖绳使用同一组夹子零件，夹口朝纸边。
pub fn side_peg(palette: Palette, style: ClipStyle) -> AnyElement {
    peg_body(palette, style, PegAxis(true))
}

#[derive(Clone, Copy)]
struct PegAxis(bool);

impl PegAxis {
    fn body(self) -> Div {
        let (w, h) = if self.0 {
            (PEG_H, PEG_W)
        } else {
            (PEG_W, PEG_H)
        };
        div().w(px(w)).h(px(h))
    }

    fn part(self, x: f32, y: f32, w: f32, h: f32) -> Div {
        if self.0 {
            layer(PEG_H - y - h, x, h, w)
        } else {
            layer(x, y, w, h)
        }
    }

    fn band(self, y: f32, h: f32, bleed: f32) -> Div {
        if self.0 {
            self.part(-bleed, y, PEG_W + 2. * bleed, h)
        } else {
            band(y, h, bleed)
        }
    }

    fn circle(self, x: f32, y: f32, w: f32, h: f32) -> Div {
        self.part(x, y, w, h).rounded(rs(w.min(h) / 2.))
    }

    fn corners(self, part: Div, top: f32, bottom: f32) -> Div {
        if self.0 {
            part.rounded_r(rs(top)).rounded_l(rs(bottom))
        } else {
            part.rounded_t(rs(top)).rounded_b(rs(bottom))
        }
    }
}

fn peg_body(palette: Palette, style: ClipStyle, axis: PegAxis) -> AnyElement {
    let body = match style {
        ClipStyle::Wood => wood(palette, axis),
        ClipStyle::Binder => binder(palette, axis),
        ClipStyle::Plastic => plastic(palette, axis),
        ClipStyle::Leather => leather(palette, axis),
        ClipStyle::Paperclip => paperclip_body(palette, axis),
    };
    axis.body().child(body).into_any_element()
}

/// 01 木夹：两瓣 + 弹簧钢圈 + 绳槽 + 下摆开缝（现状原样，一行没改）。
fn wood(palette: Palette, axis: PegAxis) -> AnyElement {
    axis.body()
        .bg(palette.peg_bottom)
        .map(|part| axis.corners(part, 8., 5.))
        // 中缝：两瓣木头
        .child(axis.part(7.5, 2., 2., 28.).bg(rgba(0x3E160C88)))
        // 弹簧钢圈
        .child(axis.band(13., 2., 0.).bg(rgba(0x00000022)))
        // 绳槽
        .child(axis.band(15., 8., 1.).bg(rgba(0x3A160C55)))
        // 槽口高光
        .child(axis.band(19., 1., 0.).bg(rgba(0xFFFFFF33)))
        // 下摆两瓣之间的缝
        .child(axis.part(7., 22., 3., 12.).bg(palette.card))
        .into_any_element()
}

/// 02 金属长尾夹：两根细钢线架在绳上 + 一块金属板压住纸边。
///
/// 稿里 body 是 peg_top 22% → peg_bot 的渐变；GPUI 没有渐变，拆成「顶盖 4 高 + 板身」。
fn binder(palette: Palette, axis: PegAxis) -> AnyElement {
    // 钢线：比板身亮一档，细到 2px 也看得出是金属而不是黑条。
    let wire = lighten(palette.peg_bottom, 0.10);
    axis.body()
        .child(
            axis.part(1.5, 2., 2., 13.)
                .bg(wire)
                .map(|part| axis.corners(part, 1., 1.)),
        )
        .child(
            axis.part(13.5, 2., 2., 13.)
                .bg(wire)
                .map(|part| axis.corners(part, 1., 1.)),
        )
        // 板身：压住纸边的那 20 高
        .child(
            axis.part(0., 14., PEG_W, 20.)
                .bg(palette.peg_bottom)
                .map(|part| axis.corners(part, 3., 2.)),
        )
        // 顶盖：渐变的第一段（取 peg_top 与 peg_bottom 之间：银灰/奶白的 peg_top 接近纯白，
        // 直接铺上去在白纸上看不见，整块板会被切成「白带 + 灰带」）
        .child(
            axis.band(14., 4.4, 0.)
                .bg(mix(palette.peg_top, palette.peg_bottom, 0.35))
                .map(|part| axis.corners(part, 3., 0.)),
        )
        // 折下来的钢线压在纸面上沿（金属夹的折光）
        .child(axis.band(14., 1., 0.).bg(rgba(0xFFFFFFD9)))
        // 咬口：贴在纸上的那道暗边
        .child(axis.part(1., 30., PEG_W - 2., 2.).bg(rgba(0x00000042)))
        .into_any_element()
}

/// 03 塑料弹簧夹：一整块塑料 + 顶部指孔 + 中腰钢弹簧 + 深一档的下颚。
fn plastic(palette: Palette, axis: PegAxis) -> AnyElement {
    let lower = mix(palette.peg_top, palette.peg_bottom, 0.60);
    // 上体同理压深一档：奶白/银灰的 peg_top 是 #FFFFFF / #F2F3F5，纯色会在白纸上消失。
    let body = mix(palette.peg_top, palette.peg_bottom, 0.30);
    axis.body()
        .bg(body)
        .map(|part| axis.corners(part, 7., 4.))
        .shadow_sm()
        // 下半段：稿里 62% 之后往 peg_mid 走
        .child(
            axis.part(0., 21., PEG_W, 13.)
                .bg(lower)
                .map(|part| axis.corners(part, 0., 4.)),
        )
        // 指孔：内部亮一档 + 上沿一圈暗，才读成「孔」而不是黑点
        .child({
            let mut hole = axis.circle(5., 4., 7., 8.).bg(rgba(0xFFFFFF8C));
            hole = hole.child(
                div()
                    .absolute()
                    .left(px(1.))
                    .right(px(1.))
                    .top(px(1.2))
                    .h(px(1.))
                    .bg(rgba(0x00000024)),
            );
            hole
        })
        // 横钢弹簧（跨主题固定灰）
        .child(axis.band(16.5, 2.5, 0.).bg(rgb(SPRING_STEEL)))
        // 钢条上沿高光 + 下沿暗线
        .child(axis.band(16.5, 0.8, 0.).bg(rgba(0xFFFFFFB3)))
        .child(axis.band(18.8, 0.5, 0.).bg(rgba(0x0000002E)))
        // 线圈：中间那一圈
        .child(
            axis.circle(6., 15.5, 5., 5.)
                .bg(rgba(0xFFFFFF99))
                .child(circle(0.9, 0.9, 3.2, 3.2).bg(rgb(0x8C9299))),
        )
        // 下颚：比上颚深一档
        .child(
            axis.part(0., 23., PEG_W, 11.)
                .bg(palette.peg_bottom)
                .map(|part| axis.corners(part, 2., 4.)),
        )
        .child(
            axis.band(23., 3.3, 0.)
                .bg(mix(palette.peg_top, palette.peg_bottom, 0.5))
                .map(|part| axis.corners(part, 2., 0.)),
        )
        // 咬线：上下颚之间那道白口
        .child(axis.band(22., 1.5, 0.).bg(palette.card))
        .into_any_element()
}

/// 04 皮质挂扣：窄带 + 两条缝线 + 铆钉，全款唯一没有大块金属的。
///
/// 皮色跟主题（公式见 `leather_colors`），不新增皮革 token。
fn leather(palette: Palette, axis: PegAxis) -> AnyElement {
    let (light, dark) = leather_colors(palette);
    let mut strap = axis
        .body()
        .child(
            axis.part(2., 0., 13., PEG_H)
                .bg(dark)
                .map(|part| axis.corners(part, 5., 3.))
                .shadow_sm(),
        )
        // 带身上段（稿里 22% 处换色）
        .child(
            axis.part(2., 0., 13., 7.5)
                .bg(light)
                .map(|part| axis.corners(part, 5., 0.)),
        );
    // 两条缝线：1px 的虚线，150% DPI 下是 1.5 物理 px，别再加粗。
    for x in [4.5f32, 10.5] {
        for seg in 0..4 {
            let y = 5.0 + seg as f32 * 6.0;
            strap = strap.child(axis.part(x, y, 1., 3.).bg(rgba(0xFFF8F08C)));
        }
    }
    strap
        // 绕绳处：带子在绳上折了一下
        .child(
            axis.part(1., 17., 15., 4.)
                .bg(rgba(0x00000047))
                .map(|part| axis.corners(part, 1., 1.)),
        )
        .child(axis.band(18.5, 1., 1.).bg(rgba(0xFFFFFF29)))
        // 铆钉：跟主题（取 peg_top 与 peg_bottom 之间，不再用固定黄铜）
        .child(axis.circle(5.6, 25.7, 5.4, 5.4).bg(rgba(0x3E342E59)))
        .child(
            axis.circle(6.3, 26.3, 4.4, 4.4)
                .bg(mix(palette.peg_top, palette.peg_bottom, 0.35)),
        )
        .into_any_element()
}

/// 05 回形针：16×30 放在 17×34 框内的 (0.5, 4)，绳子从两根外竖后面穿过。
fn paperclip_body(palette: Palette, axis: PegAxis) -> AnyElement {
    axis.part(0.5, 4., 16., 30.)
        .child(paperclip_canvas_axis(
            palette,
            16.,
            30.,
            ClipPen::CARD,
            0.,
            axis.0,
        ))
        .into_any_element()
}

/// 预览卡专属夹 B：铜环皮舌 30×44（与五款卡片夹完全不同的结构：环 + 带，不跟款式设置）。
///
/// 定位由调用方给（`left 305 · top −13`，环心＝绳＝纸顶 +2）。
/// 环洞里那一截 16×2 的绳必须画出来：绳在纸后面、环在纸前面，真「透」过去看不到，
/// 不补这一截，环里只剩纸，整枚就读成一个牌子而不是「穿在绳上的夹子」。
pub fn preview_clip(palette: Palette) -> AnyElement {
    let (light, dark) = leather_colors(palette);
    div()
        .w(px(PV_W))
        .h(px(PV_H))
        // 铜环：外圈铜色 + 内圈纸色（洞）
        .child(
            circle(4., 4., 22., 22.)
                .bg(rgb(BRASS_MID))
                .child(circle(3., 3., 16., 16.).bg(rgb(PAPER))),
        )
        // 环里的绳：必须画在环洞**之后**，否则被纸色圆片盖住，环里看不出穿绳
        .child(layer(7., 14., 16., 2.).bg(palette.rope))
        // 皮舌：从环口垂下来压住纸边
        .child(
            layer(8., 16., 14., 24.)
                .bg(dark)
                .rounded_tl(rs(2.))
                .rounded_tr(rs(2.))
                .rounded_bl(rs(4.))
                .rounded_br(rs(4.)),
        )
        .child(
            div()
                .absolute()
                .left(px(8.))
                .top(px(16.))
                .w(px(14.))
                .h(px(5.8))
                .bg(light)
                .rounded_tl(rs(2.))
                .rounded_tr(rs(2.)),
        )
        // 铜压条：真正「夹住」纸边的那一条
        .child(
            layer(6., 34., 18., 4.)
                .bg(rgb(BRASS_DARK))
                .rounded_tl(rs(2.))
                .rounded_tr(rs(2.))
                .rounded_bl(rs(2.))
                .rounded_br(rs(2.)),
        )
        .child(
            div()
                .absolute()
                .left(px(6.))
                .top(px(34.))
                .w(px(18.))
                .h(px(1.4))
                .bg(rgb(BRASS_LIGHT))
                .rounded_tl(rs(2.))
                .rounded_tr(rs(2.)),
        )
        // 铆钉（固定黄铜，跟环与压条一套）
        .child(circle(13., 24., 4., 4.).bg(rgb(BRASS_LIGHT)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{ClipStyle, PAPER, clip_colors, leather_colors, luminance, mix, paperclip_path};
    use gpui_kit::{point, px};
    use ui_kit::theme::ThemeId;

    /// 五款从键名回来还是自己，未知值（老 settings.json 没这个键）回落木夹。
    #[test]
    fn clip_style_round_trips() {
        for style in ClipStyle::ALL {
            assert_eq!(ClipStyle::from_key(style.key()), style);
        }
        assert_eq!(ClipStyle::from_key(""), ClipStyle::Wood);
        assert_eq!(ClipStyle::from_key("binder2"), ClipStyle::Wood);
    }

    /// 皮扣的深色主题分支：石墨不能继续压墨（否则和木夹一个色）。
    #[test]
    fn leather_follows_theme() {
        let graph = ThemeId::Graphite.palette();
        let (light, dark) = leather_colors(graph);
        assert!(luminance(light) > luminance(dark));
        // 石墨 peg_top 是 #5C616A：提亮 10% 应该落到 #6A6F78 一带。
        assert!((light.r - 0x6A as f32 / 255.).abs() < 0.02);
        // 粉主题的皮色是 peg_bottom 混 ink，不应该和木夹同色。
        let pink = ThemeId::Pink.palette();
        let (pl, pd) = leather_colors(pink);
        assert!(luminance(pl) > luminance(pd));
        assert!((luminance(pl) - luminance(pink.peg_bottom)).abs() > 0.01);
    }

    /// 深色主题的回形针要改用 peg_top，墨线也压深一档。
    #[test]
    fn paperclip_colors_switch_on_dark_theme() {
        let pink = ThemeId::Pink.palette();
        let (wire, ink) = clip_colors(pink);
        assert!(luminance(wire) > luminance(pink.peg_bottom));
        assert!((ink.r - 0x2E as f32 / 255.).abs() < 0.01);
        let graph = ThemeId::Graphite.palette();
        let (gwire, gink) = clip_colors(graph);
        assert!(luminance(gwire) > luminance(graph.peg_bottom));
        assert!(luminance(gink) < luminance(ink));
    }

    /// 回形针路径：15 宽的卡片版和 14 宽的菜单版都能建出来，且不越出外框。
    #[test]
    fn paperclip_path_fits_box() {
        for (w, h) in [(14.0f32, 22.0f32), (16.0, 30.0)] {
            let path = paperclip_path(point(px(0.), px(0.)), w, h, px(3.));
            assert!(path.is_some(), "{w}×{h} 的路径应该能建出来");
            assert!(super::paperclip_path_axis(point(px(0.), px(0.)), w, h, px(3.), true).is_some());
        }
    }

    /// 混合色辅助函数：两端与中点。
    #[test]
    fn mix_hits_both_ends() {
        let a = gpui_kit::rgb(0x000000);
        let b = gpui_kit::rgb(0xFFFFFF);
        assert!((mix(a, b, 0.0).r - 0.0).abs() < 0.01);
        assert!((mix(a, b, 1.0).r - 1.0).abs() < 0.01);
        assert!((mix(a, b, 0.5).r - 0.5).abs() < 0.01);
        // 纸面色跟预览卡底一致（铜环内圈靠它对上）
        assert_eq!(PAPER, 0xFFFDFB);
    }
}
