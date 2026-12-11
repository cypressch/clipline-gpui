//! 文件 / 文件夹的格式图标：十族「同一张纸，只换字标」。
//!
//! 出处 `design/clipline-rope/multi.html` 第二节。设计约束与本文件的取舍：
//! - GPUI 没有渐变、没有 `clip-path`，能画的只有实色矩形、圆角、圆和三角形
//!   （三角形走 `PathBuilder::fill`），所以稿里的多边形一律拆成矩形/三角；
//! - 一族 = 同一张 44×54 的纸（折角 + 族色字标 + 格式条），只换字标与格式条；
//! - 文件夹换成纸夹造型（标签页 + 主体），不给折角；
//! - 未知族不画字标与格式条，直接在纸中央写扩展名（4 字内原样，超出取前 3 +「…」，
//!   无扩展名写 `FILE`）——「未知」本身没信息，有信息的只有那几个字母；
//! - 族色全部取自现有八色 + 牛皮，不新增色相；
//! - 列表版（20×24）只留 8×8 族色块：8px 下再画折角与细节只会糊成一团。

use gpui_kit::*;

/// 卡片里的纸型图标尺寸（稿：纸 44×54 r6）。
pub const CARD_ICON_W: f32 = 44.0;
/// 卡片里的纸型图标高度。
pub const CARD_ICON_H: f32 = 54.0;
/// 预览列表里的小纸型。
const ROW_ICON_W: f32 = 20.0;
/// 预览列表里的小纸型高度。
const ROW_ICON_H: f32 = 24.0;

/// 纸面与描边（与备注票纸同一套色，卡里看着是一叠东西）。
const PAPER: u32 = 0xFFFFFF;
/// 纸的 1px 描边（用两层叠出来的「内描边」，不占布局）。
const PAPER_EDGE: u32 = 0xE4DAD1;
/// 折角的纸背色。
const FOLD: u32 = 0xF3F0EE;

/// 文件夹主体（纸夹本体）的实底牛皮 —— 形状靠它读，不靠描边。
const DIR_KRAFT: u32 = 0xB08050;
/// 标签页：比主体浅一档，和主体之间留 2px 白缝（稿：`#C9996B`）。
const DIR_TAB: u32 = 0xC9996B;
/// 主体里的三条浅色内容线（稿：`#F6EEE4`）。
const DIR_LINE: u32 = 0xF6EEE4;
/// DIR 格式条的底色（牛皮 12% 压在纸面上）。
const DIR_STRIP: u32 = 0xEFE6DA;
/// DIR 格式条的字色（深牛皮）。
const DIR_INK: u32 = 0x8A6136;

/// 十个族：8 类格式 + 文件夹 + 未知。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// 图片。
    Image,
    /// 文档。
    Doc,
    /// 表格。
    Sheet,
    /// 演示。
    Slide,
    /// 代码 / 文本。
    Code,
    /// 压缩包。
    Zip,
    /// 音频。
    Audio,
    /// 视频。
    Video,
    /// 文件夹（按 `item_file.is_dir` 判定，不看扩展名）。
    Dir,
    /// 未知格式（扩展名不在表里，或干脆没有）。
    Unknown,
}

impl Family {
    /// 扩展名 → 族（大小写不敏感；没有扩展名 → 未知）。
    fn of(ext: Option<&str>) -> Self {
        let Some(ext) = ext else {
            return Family::Unknown;
        };
        // 前缀判定：`PNG` 与 `png` 必须同族，扩展名里带点也不要紧（只取最后一段）。
        let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "heic" | "ico" => {
                Family::Image
            }
            "pdf" | "docx" | "doc" | "txt" | "md" | "rtf" | "epub" => Family::Doc,
            "xlsx" | "xls" | "csv" | "tsv" => Family::Sheet,
            "pptx" | "ppt" | "key" => Family::Slide,
            "rs" | "ts" | "tsx" | "js" | "jsx" | "json" | "py" | "html" | "css" | "toml"
            | "yaml" | "yml" | "sh" | "bat" | "ps1" => Family::Code,
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" => Family::Zip,
            "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" => Family::Audio,
            "mp4" | "mkv" | "mov" | "avi" | "webm" => Family::Video,
            _ => Family::Unknown,
        }
    }

    /// 一次判定：目录优先，其次看扩展名。
    pub fn of_path(path: &std::path::Path, is_dir: bool) -> Self {
        if is_dir {
            return Family::Dir;
        }
        Self::of(path.extension().and_then(|ext| ext.to_str()))
    }

    /// 族色（八色 + 牛皮；不新增色相）。
    fn color(self) -> u32 {
        match self {
            Family::Image => 0x2F6F6B,
            Family::Doc => 0x4A4E56,
            Family::Sheet => 0x4A7C59,
            Family::Slide => 0xC0553B,
            Family::Code => 0x2B6CB0,
            Family::Zip => 0xC08A2E,
            Family::Audio => 0xD373A0,
            Family::Video => 0x8A5A87,
            Family::Dir => 0xB08050,
            Family::Unknown => 0x6B6763,
        }
    }
}

/// 格式条 / 未知族中央字要写的字：扩展名大写，最多 4 字，超出取前 3 +「…」。
///
/// 没有扩展名时给 `FILE`（未知族）或空串（有字标的族不画格式条）。
pub fn ext_label(path: &std::path::Path) -> String {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return String::new();
    };
    let upper: Vec<char> = ext.to_ascii_uppercase().chars().collect();
    if upper.is_empty() {
        return String::new();
    }
    if upper.len() <= 4 {
        return upper.into_iter().collect();
    }
    let head: String = upper[..3].iter().collect();
    format!("{head}…")
}

/// 未知族纸中央那行大字：4 字内原样，超出取前 3 +「…」，无扩展名写 `FILE`。
fn unknown_label(path: &std::path::Path) -> String {
    let label = ext_label(path);
    if label.is_empty() {
        ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, "card.file.generic_badge").to_string()
    } else {
        label
    }
}

/// 一个绝对定位的小块（只给位置尺寸，样式由调用方接在后面）。
fn at(left: f32, top: f32, width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
}

/// 实心三角形：`PathBuilder::fill` 走 canvas 的 prepaint/paint 两段，
/// 与卡片夹（line/clip.rs）是同一套画法，不用引入 svg 资源。
fn triangle(width: f32, height: f32, color: u32) -> AnyElement {
    canvas(
        move |bounds, _window, _cx| {
            let mut builder = PathBuilder::fill();
            let origin = point(bounds.origin.x, bounds.origin.y);
            builder.move_to(origin);
            builder.line_to(point(origin.x + px(width), origin.y));
            builder.line_to(point(origin.x, origin.y + px(height)));
            builder.close();
            builder.build().ok()
        },
        move |_bounds, path, window, _cx| {
            if let Some(path) = path {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .absolute()
    .left(px(0.))
    .top(px(0.))
    .w(px(width))
    .h(px(height))
    .into_any_element()
}

/// 折角：直角在右上的三角（稿 .ear 的 border-top/border-left 写法），填折角纸色。
///
/// 用三角而不是方块：方块会读成「右上角打了个补丁」，三角才读得出「纸被折起来」。
fn fold_corner(size: f32) -> AnyElement {
    canvas(
        move |bounds, _window, _cx| {
            let mut builder = PathBuilder::fill();
            let origin = point(bounds.origin.x, bounds.origin.y);
            builder.move_to(origin);
            builder.line_to(point(origin.x + px(size), origin.y));
            builder.line_to(point(origin.x + px(size), origin.y + px(size)));
            builder.close();
            builder.build().ok()
        },
        move |_bounds, path, window, _cx| {
            if let Some(path) = path {
                window.paint_path(path, rgb(FOLD));
            }
        },
    )
    .absolute()
    .left(px(0.))
    .top(px(0.))
    .w(px(size))
    .h(px(size))
    .into_any_element()
}

/// 族字标：按 `size` 缩放的一组实色矩形 / 圆 / 三角（稿里 18×18，列表版 8×8）。
///
/// 所有坐标都写的是 18×18 下的原值，最后乘 `s = size / 18`：
/// 这样卡片与预览列表共用同一套造型，列表版不会退化成一个色块（那正是用户报的「小方块」）。
fn glyph(family: Family, size: f32) -> AnyElement {
    let s = size / 18.0;
    let ink = family.color();
    // 缩放版的小块：位置、尺寸都乘 s。
    let block = move |left: f32, top: f32, width: f32, height: f32| {
        at(left * s, top * s, width * s, height * s)
    };
    let mut box_ = div().w(px(size)).h(px(size));
    match family {
        Family::Image => {
            // 相框 + 左上白点 + 右下白色山形（两块三角拼，避免画曲线）。
            box_ = box_
                .child(block(0., 2., 18., 14.).bg(rgb(ink)).rounded(px(2. * s)))
                .child(
                    block(3., 4., 4., 4.)
                        .rounded(px(9. * s))
                        .bg(rgb(0xFFFFFF)),
                )
                .child(block(0., 8., 10., 8.).child(triangle(10. * s, 8. * s, 0xFFFFFF)))
                .child(block(8., 10., 10., 6.).child(triangle(10. * s, 6. * s, 0xFFFFFF)));
        }
        Family::Doc => {
            box_ = box_
                .child(block(0., 0., 18., 2.).bg(rgb(ink)))
                .child(block(0., 5., 18., 2.).bg(rgb(ink)))
                .child(block(0., 10., 13., 2.).bg(rgb(0x7A7672)))
                .child(block(0., 15., 16., 2.).bg(rgb(0x7A7672)));
        }
        Family::Sheet => {
            let edge = 0x7F9E88;
            box_ = box_
                .child(block(0., 0., 8., 8.).bg(rgb(ink)))
                .child(block(10., 0., 8., 8.).bg(rgb(ink)))
                .child(block(0., 10., 8., 8.).bg(rgb(edge)))
                .child(block(10., 10., 8., 8.).bg(rgb(edge)));
        }
        Family::Slide => {
            box_ = box_
                .child(block(0., 1., 18., 12.).bg(rgb(ink)).rounded(px(2. * s)))
                .child(block(5., 4., 6., 6.).child(triangle(6. * s, 6. * s, 0xFFFFFF)))
                .child(
                    block(4., 15., 10., 3.)
                        .bg(rgb(0xD98A76))
                        .rounded(px(1. * s)),
                );
        }
        Family::Code => {
            let lite = 0x6D9BCB;
            box_ = box_
                .child(block(0., 0., 3., 18.).bg(rgb(ink)))
                .child(block(3., 0., 4., 3.).bg(rgb(ink)))
                .child(block(3., 15., 4., 3.).bg(rgb(ink)))
                .child(block(15., 0., 3., 18.).bg(rgb(ink)))
                .child(block(11., 0., 4., 3.).bg(rgb(ink)))
                .child(block(11., 15., 4., 3.).bg(rgb(ink)))
                .child(block(8., 8., 3., 2.).bg(rgb(lite)));
        }
        Family::Zip => {
            box_ = box_
                .child(block(1., 0., 16., 18.).bg(rgb(ink)).rounded(px(2. * s)))
                .child(block(8., 0., 2., 13.).bg(rgb(0xFFFFFF)))
                .child(
                    block(7., 13., 4., 5.)
                        .bg(rgb(0xFFFFFF))
                        .rounded(px(1. * s)),
                );
        }
        Family::Audio => {
            let lite = 0xE29BB8;
            box_ = box_
                .child(block(0., 6., 3., 6.).bg(rgb(ink)))
                .child(block(4., 2., 3., 14.).bg(rgb(ink)))
                .child(block(8., 0., 3., 18.).bg(rgb(ink)))
                .child(block(12., 4., 3., 10.).bg(rgb(lite)))
                .child(block(16., 1., 2., 16.).bg(rgb(lite)));
        }
        Family::Video => {
            let lite = 0xB08CAD;
            box_ = box_
                .child(block(0., 2., 18., 13.).bg(rgb(ink)).rounded(px(3. * s)))
                .child(block(6., 5., 6., 7.).child(triangle(6. * s, 7. * s, 0xFFFFFF)))
                .child(
                    block(2., 16., 4., 2.)
                        .bg(rgb(lite))
                        .rounded(px(1. * s)),
                )
                .child(
                    block(12., 16., 4., 2.)
                        .bg(rgb(lite))
                        .rounded(px(1. * s)),
                );
        }
        // 文件夹与未知族不画字标（前者走纸夹造型，后者直接写扩展名）。
        Family::Dir | Family::Unknown => {}
    }
    box_.into_any_element()
}

/// 文件夹：纸夹造型，**画在卡片纸面上，不另铺白纸**。
///
/// 稿里 `.fi.dir { background: transparent; box-shadow: none }` —— 文件夹本身就是那张「纸」，
/// 再套一层白纸（或描边）就变成「白底上贴一块牛皮贴纸」，44px 下最像积木的就是那个框。
/// 三段结构不许整块填满（稿的「实现红线」）：tag 16×7 @(1,5) → 2px 白缝 → body 40×29 @(1,14)，
/// 两侧各留 1px 让卡片纸色露出来；body 里 3 条浅色内容线（12×2 @ 21/26/31）。
fn dir_glyph(width: f32, height: f32, small: bool) -> AnyElement {
    let mut folder = div().w(px(width)).h(px(height));
    if small {
        // 列表版 20×24：tag 8×3 @(1,3) + body 16×13 @(1,7)，一条 8×1 内容线。
        return folder
            .child(
                at(1., 3., 8., 3.)
                    .bg(rgb(DIR_TAB))
                    .rounded_tl(px(1.))
                    .rounded_tr(px(1.)),
            )
            .child(
                at(1., 7., 16., 13.)
                    .bg(rgb(DIR_KRAFT))
                    .rounded(px(2.))
                    .child(
                        at(3., 5., 8., 1.)
                            .bg(rgb(DIR_LINE))
                            .rounded(px(1.)),
                    ),
            )
            .into_any_element();
    }
    // 大尺寸 44×54（坐标全是稿里的绝对纸内坐标）。
    folder = folder
        .child(
            at(1., 5., 16., 7.)
                .bg(rgb(DIR_TAB))
                .rounded_tl(px(2.))
                .rounded_tr(px(2.)),
        )
        .child(
            at(1., 14., 40., 29.)
                .bg(rgb(DIR_KRAFT))
                .rounded(px(4.))
                .child(
                    at(6., 7., 12., 2.)
                        .bg(rgb(DIR_LINE))
                        .rounded(px(1.)),
                )
                .child(
                    at(6., 12., 12., 2.)
                        .bg(rgb(DIR_LINE))
                        .rounded(px(1.)),
                )
                .child(
                    at(6., 17., 8., 2.)
                        .bg(rgb(DIR_LINE))
                        .rounded(px(1.)),
                ),
        )
        // DIR 格式条：稿的 .fmt 在 bottom 4（y 37..50），压在 body 下缘之上，
        // 画在 body 之后才能盖住，读作「文件夹上的标签」。
        .child(
            at(4., 37., 36., 13.)
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(DIR_STRIP))
                .rounded(px(3.))
                .child(
                    div()
                        .text_size(px(8.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(DIR_INK))
                        .child(ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, "card.file.directory_badge")),
                ),
        );
    folder.into_any_element()
}

/// 卡片里的格式图标（44×54）：纸 + 折角 + 字标 + 格式条；文件夹走纸夹造型。
///
/// `path` 用来取扩展名（格式条与未知族中央字都要它）。
/// 返回的元素**有真实尺寸、不绝对定位**：卡片和预览列表都把它当普通子节点摆。
pub fn card_icon(path: &std::path::Path, is_dir: bool) -> AnyElement {
    let family = Family::of_path(path, is_dir);
    if family == Family::Dir {
        return dir_glyph(CARD_ICON_W, CARD_ICON_H, false);
    }
    // 纸：两层叠出 1px 描边（直接画 border 会改尺寸）。
    let paper = div()
        .w(px(CARD_ICON_W))
        .h(px(CARD_ICON_H))
        .bg(rgb(PAPER_EDGE))
        .rounded(px(6.));
    let mut inner = at(1., 1., CARD_ICON_W - 2.0, CARD_ICON_H - 2.0)
        .bg(rgb(PAPER))
        .rounded(px(5.))
        .overflow_hidden();
    // 折角：右上角一个 12×12 直角在右上的三角（稿 `.ear` 的 border-top + border-left 写法），
    // 不是一块方块 —— 方块会读成「缺角补丁」。
    inner = inner
        .child(at(CARD_ICON_W - 13., 0., 12., 12.).child(fold_corner(12.)))
        .child(at(13., 13., 18., 18.).child(glyph(family, 18.)));
    let label = ext_label(path);
    if family == Family::Unknown {
        // 未知族：中央直接写扩展名（无格式条）。
        inner = inner.child(
            at(2., 18., 40., 18.)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(rgb(family.color()))
                        .child(unknown_label(path)),
                ),
        );
    } else if !label.is_empty() {
        // 格式条：族色 12% 底 + 族色深字。
        inner = inner.child(
            at(4., 37., 36., 13.)
                .flex()
                .items_center()
                .justify_center()
                .bg(ui_kit::theme::with_alpha(rgb(family.color()), 31))
                .rounded(px(3.))
                .child(
                    div()
                        .text_size(px(8.5))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(family.color()))
                        .child(label),
                ),
        );
    }
    paper.child(inner).into_any_element()
}

/// 预览列表里的小纸型（20×24）：白纸 + 6×6 折角 + 8×8 族字标；文件夹用纸夹造型。
///
/// 稿的 `.fi.sm`：ear 6px、glyph 8×8 @ (6,6)、`fmt` 隐藏。8px 下画细节会糊，
/// 所以列表版只保留「一眼能分族」的色块 + 折角。
pub fn row_icon(family: Family) -> AnyElement {
    if family == Family::Dir {
        return dir_glyph(ROW_ICON_W, ROW_ICON_H, true);
    }
    let paper = div()
        .w(px(ROW_ICON_W))
        .h(px(ROW_ICON_H))
        .bg(rgb(PAPER_EDGE))
        .rounded(px(4.));
    let inner = at(1., 1., ROW_ICON_W - 2.0, ROW_ICON_H - 2.0)
        .bg(rgb(PAPER))
        .rounded(px(3.))
        .overflow_hidden()
        .child(at(ROW_ICON_W - 7., 0., 6., 6.).child(fold_corner(6.)))
        // 族字标按 8×8 画（与卡片同一套造型缩放），不是一个色块 ——
        // 20×24 下才是「能分出文件类型」，也才是稿里 `.fi.sm .glyph` 的意思。
        .child(at(6., 6., 8., 8.).child(glyph(family, 8.)));
    paper.child(inner).into_any_element()
}

#[cfg(test)]
mod tests {
    // 显式导入：`use super::*` 会把整个 line 模块的类型拖进来，测试宏展开会爆递归上限。
    use super::{ext_label, unknown_label, Family};
    use std::path::Path;

    /// ① 扩展名大小写、带点、无扩展名三种情况都要判对（`a.PNG` 与 `a.png` 同族）。
    #[test]
    fn family_from_extension() {
        assert_eq!(Family::of(Some("PNG")), Family::Image);
        assert_eq!(Family::of(Some("png")), Family::Image);
        assert_eq!(Family::of(Some(".Jpg")), Family::Image);
        assert_eq!(Family::of(Some("RS")), Family::Code);
        assert_eq!(Family::of(Some("mp4")), Family::Video);
        assert_eq!(Family::of(None), Family::Unknown);
        assert_eq!(Family::of(Some("")), Family::Unknown);
        assert_eq!(Family::of(Some("xyz")), Family::Unknown);
        // 目录优先于扩展名：叫 `a.png` 的文件夹也是文件夹。
        assert_eq!(Family::of_path(Path::new("C:/a.PNG"), true), Family::Dir);
        assert_eq!(Family::of_path(Path::new("C:/a.PNG"), false), Family::Image);
    }

    /// 格式条文字：4 字内原样，超出取前 3 +「…」，没扩展名给空串。
    #[test]
    fn ext_label_truncates_to_four_chars() {
        assert_eq!(ext_label(Path::new("a.docx")), "DOCX");
        assert_eq!(ext_label(Path::new("a.torrent")), "TOR…");
        assert_eq!(ext_label(Path::new("noext")), "");
        // 未知族中央字：没扩展名写 FILE。
        assert_eq!(unknown_label(Path::new("noext")), "FILE");
        assert_eq!(unknown_label(Path::new("a.xyz")), "XYZ");
    }

    /// 十族各自有独立颜色，且都取自现有八色 + 牛皮（防以后随手加新色相）。
    #[test]
    fn families_use_existing_palette_only() {
        let palette = [
            0xC0553B, 0xC08A2E, 0x4A7C59, 0x2F6F6B, 0x2B6CB0, 0x8A5A87, 0xD373A0, 0x4A4E56,
        ];
        for family in [
            Family::Image,
            Family::Doc,
            Family::Sheet,
            Family::Slide,
            Family::Code,
            Family::Zip,
            Family::Audio,
            Family::Video,
        ] {
            assert!(
                palette.contains(&family.color()),
                "{family:?} 的色 {:06X} 不在八色里",
                family.color()
            );
        }
        // 文件夹用牛皮、未知用墨灰：两族也必须与八色都不撞，避免和格式族混淆。
        assert!(!palette.contains(&Family::Dir.color()));
        assert!(!palette.contains(&Family::Unknown.color()));
    }
}
