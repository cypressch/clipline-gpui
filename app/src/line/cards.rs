//! 卡片元素与卡片属性判定：失效判定、颜色解析、文件类型配色、卡片外观、临时拖出文件。

use gpui_kit::*;

use crate::clipboard;
use crate::shell::theme::Palette;
use crate::line::clip::{peg_at, ClipStyle};
use crate::line::{fs, rs};
/// 图片卡落盘的文件还能不能当缩略图用：存在、非空、PNG 头正确。
fn image_file_ok(path: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 8];
    file.read_exact(&mut head).is_ok() && head == *b"\x89PNG\r\n\x1a\n"
}


/// 卡片是否失效：文件卡源文件全没了；图片卡文件缺失、为空或不是有效 PNG（缩略图缺失也算）。
pub(super) fn item_invalid(item: &clipboard::ClipItem) -> bool {
    match item.kind {
        clipboard::Kind::File => !item.files.is_empty() && item.files.iter().all(|path| !path.exists()),
        clipboard::Kind::Image => item
            .image_path
            .as_ref()
            .map(|path| !image_file_ok(path))
            .unwrap_or(true),
        _ => false,
    }
}

/// 解析 #RGB / #RRGGBB / #RRGGBBAA；解析不了返回 None（保留原样显示）。
pub(super) fn parse_hex_color(text: &str) -> Option<Rgba> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |slice: &str| u8::from_str_radix(slice, 16).ok();
    match hex.len() {
        3 => {
            let mut digits = hex.chars();
            let expand = |ch: char| -> Option<u32> { Some(ch.to_digit(16)? * 17) };
            let r = expand(digits.next()?)?;
            let g = expand(digits.next()?)?;
            let b = expand(digits.next()?)?;
            Some(rgba((r << 24) | (g << 16) | (b << 8) | 0xff))
        }
        6 => {
            let r = byte(&hex[0..2])? as u32;
            let g = byte(&hex[2..4])? as u32;
            let b = byte(&hex[4..6])? as u32;
            Some(rgba((r << 24) | (g << 16) | (b << 8) | 0xff))
        }
        8 => {
            let r = byte(&hex[0..2])? as u32;
            let g = byte(&hex[2..4])? as u32;
            let b = byte(&hex[4..6])? as u32;
            let a = byte(&hex[6..8])? as u32;
            Some(rgba((r << 24) | (g << 16) | (b << 8) | a))
        }
        _ => None,
    }
}


/// 文件类型对应的标签底色（与现有 ClipLine 的分色保持一致）。
#[allow(dead_code)]
pub(super) fn file_color(ext: &str) -> Rgba {
    match ext {
        "doc" | "docx" => rgb(0x2b6cb0),
        "xls" | "xlsx" | "csv" => rgb(0x2f855a),
        "ppt" | "pptx" => rgb(0xdd6b20),
        "pdf" => rgb(0xc53030),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => rgb(0x805ad5),
        "mp4" | "mov" | "avi" | "mkv" => rgb(0xd53f8c),
        "mp3" | "wav" | "flac" => rgb(0xb7791f),
        "zip" | "rar" | "7z" | "tar" | "gz" => rgb(0x8b5a2b),
        "rs" | "js" | "ts" | "py" | "java" | "go" | "c" | "cpp" | "h" => rgb(0x4a5568),
        _ => rgb(0xa0aec0),
    }
}


/// 渲染一张卡片：白色纸卡 + 顶部夹子 + 正文。
///
/// selected：多选选中（左上角打勾 + 顶部强调条）；missing：文件已失效（整卡置灰）。
#[allow(clippy::too_many_arguments)]
pub(super) fn card(
    palette: Palette,
    // 夹子款式：五款同尺寸，只换造型（见 line/clip.rs）。
    clip_style: ClipStyle,
    id: u64,
    badge: usize,
    x: Pixels,
    y: Pixels,
    body: AnyElement,
    actions: AnyElement,
    source: Option<String>,
    source_icon: Option<std::path::PathBuf>,
    copied: bool,
    copied_label: &'static str,
    accent: Rgba,
    selected: bool,
    hovered: bool,
    pinned: bool,
    missing: bool,
    on_press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    // 右键按下：开（或切换）这张卡的右键菜单。
    on_right: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    // 风动抬起量（逻辑像素，0 = 静止）：抬起时给一层更深的阴影。
    wind_lift: f32,
    // 是否是右键菜单目标或正在拖拽的卡片：加 2px 强调色阴影环（不用 border，不占 1px 布局）。
    menu_target: bool,
    // 分类标记（色带 / 牛皮标签 / 整纸淡染）；None = 未分类。
    category_mark: Option<AnyElement>,
    // 备注「贴在纸面上」的那一款（便签条）：必须画在卡片自己的子层里，才盖得住正文。
    // 竖票 / 票根走的是兄弟节点（见 render.rs），不从这里进来。
    note_mark: Option<AnyElement>,
) -> AnyElement {
    let mut element = div()
        .absolute()
        .id(ElementId::Integer(id))
        .on_mouse_down(MouseButton::Left, on_press)
        .on_mouse_down(MouseButton::Right, on_right)
        .on_click(on_click)
        .on_hover(on_hover)
        .left(x)
        .top(y)
        .w(px(180.))
        .h(px(204.))
        .bg(if missing { palette.panel } else { palette.card })
        .rounded_tl(rs(10.))
        .rounded_tr(rs(10.))
        .rounded_bl(rs(10.))
        .rounded_br(rs(10.))
        .shadow_md();
    // 风动抬起时阴影跟着散开：卡片「离开绳面」这层信息只靠影子传达。
    // 右键菜单 / 拖拽目标再加一圈 2px 阴影环（不用 border：阴影不参与布局，也不会在卡内挤掉 1px）。
    // 只在动画/菜单打开时走这条分支，静止仍是上面那个静态 shadow_md，零分配。
    if wind_lift > 0.4 || menu_target {
        let deep = (wind_lift / 6.0).clamp(0.0, 1.0);
        let mut shadows = Vec::with_capacity(3);
        if menu_target {
            shadows.push(
                BoxShadow::new(px(0.), px(0.), Hsla::from(accent))
                    .blur_radius(px(0.))
                    .spread_radius(px(2.)),
            );
        }
        if wind_lift > 0.4 {
            shadows.push(
                BoxShadow::new(px(0.), px(4. + 6. * deep), hsla(0., 0., 0., 0.10 + 0.05 * deep))
                    .blur_radius(px(6. + 12. * deep))
                    .spread_radius(px(-1.)),
            );
            shadows.push(
                BoxShadow::new(px(0.), px(2. + 3. * deep), hsla(0., 0., 0., 0.10))
                    .blur_radius(px(4. + 4. * deep))
                    .spread_radius(px(-2.)),
            );
        } else {
            // 菜单目标静止时的常规卡影（省掉 shadow_md 的默认值，两者不能叠加）。
            shadows.push(
                BoxShadow::new(px(0.), px(4.), hsla(0., 0., 0., 0.10))
                    .blur_radius(px(12.))
                    .spread_radius(px(-1.)),
            );
        }
        element = element.shadow(shadows);
    }
    // 分类标记先放（tint 是整卡蒙层，必须压在正文下面）。
    if let Some(mark) = category_mark {
        element = element.child(mark);
    }
    element = element
        .child(body)
        // 木夹放在图片之后，避免被铺满的图片盖住；
        // 风动抬起时反向补偿，夹子始终贴着绳子（否则 6px 抬起会让夹子悬空）。
        .child(peg_at(palette, clip_style, -wind_lift))
        .child(actions);
    // 便签条贴在纸面上，要盖在正文之上，所以留在卡片子层里。
    if let Some(mark) = note_mark {
        element = element.child(mark);
    }

    // 编号徽标：悬停时淡出，让位给右上角关闭按钮。
    if !hovered {
        element = element.child(
            div()
                .absolute()
                .top(px(8.))
                .right(px(8.))
                .min_w(px(18.))
                .h(px(18.))
                .px_1()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(0xF6F3F1))
                .rounded_tl(rs(6.))
                .rounded_tr(rs(6.))
                .rounded_bl(rs(6.))
                .rounded_br(rs(6.))
                .text_xs()
                .text_color(palette.accent)
                .child(format!("{badge}")),
        );
    }
    // 已收藏：右下角常驻红星（悬停时让位给收藏按钮）。
    if pinned && !hovered {
        // 已收藏：红底白星的“布标”，内圈一圈细白边呼应设计稿的缝边。
        element = element.child(
            div()
                .absolute()
                .right(px(4.))
                .bottom(px(4.))
                .w(px(22.))
                .h(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.accent)
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .shadow_sm()
                .child(
                    div()
                        .w(px(16.))
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(rgba(0xFFFFFF99))
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.))
                        .text_xs()
                        .text_color(rgb(0xFFFFFF))
                        .child("★"),
                ),
        );
    }
    // 来源徽标：卡片左下角，标出这条内容是从哪个应用复制来的。
    // 悬停时让位给左下角的 ✎ 编辑图标（跟编号徽标、收藏星一样，悬停就让路）。
    if let Some(name) = source.filter(|_| !hovered) {
        // 来源：浮起来的“布标胶囊”，图标用来源应用的真实图标，取不到时退回小点。
        let icon: AnyElement = match source_icon {
            Some(path) => div()
                .w(px(12.))
                .h(px(12.))
                .overflow_hidden()
                .rounded_tl(rs(3.))
                .rounded_tr(rs(3.))
                .rounded_bl(rs(3.))
                .rounded_br(rs(3.))
                .child(
                    img(path)
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element(),
            None => div()
                .w(px(12.))
                .h(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .bg(palette.panel)
                .rounded_tl(rs(3.))
                .rounded_tr(rs(3.))
                .rounded_bl(rs(3.))
                .rounded_br(rs(3.))
                .child(
                    div()
                        .w(px(5.))
                        .h(px(5.))
                        .bg(palette.ink_soft)
                        .rounded_tl(rs(2.))
                        .rounded_tr(rs(2.))
                        .rounded_bl(rs(2.))
                        .rounded_br(rs(2.)),
                )
                .into_any_element(),
        };
        element = element.child(
            div()
                .absolute()
                .left(px(10.))
                .bottom(px(7.))
                .max_w(px(104.))
                .overflow_hidden()
                .flex()
                .items_center()
                .gap_1()
                .px(px(8.))
                .py(px(3.))
                .bg(rgb(0xFFFDFB))
                .border_1()
                .border_color(rgba(0xCEC2C0CC))
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .shadow_sm()
                .text_size(fs(8.))
                .text_color(palette.ink_soft)
                .child(icon)
                // 名字过长时自动裁掉，绝不盖住右下角的收藏按钮
                .child(
                    div()
                        .max_w(px(72.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                ),
        );
    }
    // 多选选中：顶部强调条 + 左上角勾。
    if selected {
        element = element
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(180.))
                    .h(px(4.))
                    .bg(accent)
                    .rounded_tl(rs(10.))
                    .rounded_tr(rs(10.)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(10.))
                    .w(px(18.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(accent)
                    .rounded_tl(rs(9.))
                    .rounded_tr(rs(9.))
                    .rounded_bl(rs(9.))
                    .rounded_br(rs(9.))
                    .text_xs()
                    .text_color(rgb(0xffffff))
                    .child("✓"),
            );
    }
    // 复制成功后短暂显示「已复制」。
    if copied {
        element = element.child(
            div()
                .absolute()
                .bottom(px(9.))
                .right(px(10.))
                .text_xs()
                .text_color(accent)
                .child(copied_label),
        );
    }
    element.into_any_element()
}

/// 文件卡是否全部失效：所有源路径都不存在。
pub(super) fn item_missing(item: &clipboard::ClipItem) -> bool {
    item.kind == clipboard::Kind::File
        && !item.files.is_empty()
        && item.files.iter().all(|path| !path.exists())
}

/// 文字/链接/颜色卡拖出时生成的临时文件路径；写失败返回 None。
pub(super) fn temp_text_file(item: &clipboard::ClipItem) -> Option<std::path::PathBuf> {
    let directory = std::env::temp_dir().join("clipline-gpui-drag");
    std::fs::create_dir_all(&directory).ok()?;
    // 链接用 .md、其它用 .txt，跟原版的 text_drag_ext 默认值一致。
    let ext = match item.kind {
        clipboard::Kind::Link => "md",
        _ => "txt",
    };
    let path = directory.join(format!("{}.{ext}", item.id));
    // 拖出去的是文件，内容必须是全文（内存里只有摘要）。
    let full = clipboard::full_text(item.id).unwrap_or_else(|| item.text.clone());
    std::fs::write(&path, full.as_bytes()).ok()?;
    Some(path)
}
