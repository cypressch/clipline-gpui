//! 卡片元素与卡片属性判定：失效判定、颜色解析、文件类型配色、卡片外观、临时拖出文件。

use gpui_kit::*;

use crate::clipboard;
use crate::shell::theme::Palette;
use crate::line::clip::{peg_at, ClipStyle};
use crate::line::{fs, rs};
use super::scale::cs;

// ── 复制成功的提示（卡片正中的「绳子 + 夹子 + 纸片」）──
//
// 用户 2026-11-29：原来的「已复制」小字贴在卡片右下角，**遮住了 ☆ 收藏按钮**，而且
// 太不起眼（看不出到底是哪张卡被复制了）。改成：在被点的那张卡**正中间**垂一条短绳、
// 绳上夹一张「已复制」纸片，纸片从绳上落下来 → 落定 → 淡出，全程晾衣绳的语义。

/// 短绳宽（卡宽 180，居中）。
const COPY_ROPE_W: f32 = 96.0;
/// 纸片尺寸（居中于 180×204 卡）。
const COPY_PAPER_W: f32 = 120.0;
const COPY_PAPER_H: f32 = 38.0;
/// 纸片从绳上落下来的初始偏移（负值 = 起点在落点上方）。
const COPY_DROP: f32 = 16.0;
/// 整段动画时长（秒）：绳 0.14 / 落 0.06~0.26 / 回弹到 0.40 / 停到 0.90 / 淡出到 1.12。
const COPY_MS: f32 = 1.12;

/// ease-out cubic：起手快、收尾慢（绳张开与纸片落定都用它）。
fn ease_out(p: f32) -> f32 {
    1.0 - (1.0 - p).clamp(0.0, 1.0).powi(3)
}

/// 复制提示在某一时刻的几何：`(绳宽, 纸片下落位移, 整体不透明度, 卡片抬起量)`。
///
/// 纯函数，方便单测锁定每一段的边界（快照式的「看着对」不算数）。
/// `elapsed` 单位是秒，超过 [`COPY_MS`] 后返回全零。
pub(super) fn copy_anim(elapsed: f32) -> (f32, f32, f32, f32) {
    let t = elapsed.max(0.0);
    // 绳：0 → 满宽，0.14s ease-out。
    let rope_w = COPY_ROPE_W * ease_out((t / 0.14).min(1.0));
    // 纸片：0.06s 起从绳上落下 16px（ease-out），0.26~0.40s 再小幅回弹 2px。
    let drop_p = ((t - 0.06) / 0.20).clamp(0.0, 1.0);
    let mut drop_dy = -COPY_DROP * (1.0 - ease_out(drop_p));
    if t > 0.26 {
        // 落定后的半波回弹：0 → 2 → 0，读作纸片在绳上晃了一下。
        let settle = ((t - 0.26) / 0.14).clamp(0.0, 1.0);
        drop_dy += 2.0 * (settle * std::f32::consts::PI).sin();
    }
    // 卡片本身抬 3px 再落回（0~0.24s 半波），把「这张卡被点了」再说一遍。
    let lift = 3.0 * ((t / 0.24).clamp(0.0, 1.0) * std::f32::consts::PI).sin();
    // 0.90s 起淡出 + 整体再上提 6px。
    let fade_p = ((t - 0.90) / (COPY_MS - 0.90)).clamp(0.0, 1.0);
    let alpha = 1.0 - fade_p;
    (rope_w, drop_dy - 6.0 * fade_p, alpha, lift)
}
/// 图片卡落盘的文件还能不能当缩略图用：存在、非空、PNG 头正确。
fn image_file_ok(path: &std::path::Path) -> bool {
    use std::io::Read;
    // 只看文件头 12 字节，不解码：这个判定每帧都会调一遍。
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    looks_like_image(&head[..read])
}

/// 文件头是不是认得出来的图片（入库压缩后的图往往是 WebP，不能再只认 PNG）。
///
/// 零字节文件也走这里：`read` 拿到 0 字节，依然算失效。
fn looks_like_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || head.starts_with(b"BM")
        // RIFF....WEBP：容器头里第 8..12 字节才是格式标识。
        || (head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP")
}


/// 卡片是否失效：文件卡源文件全没了；图片卡文件缺失、为空或不是认得的图片（缩略图缺失也算）。
pub(crate) fn item_invalid(item: &clip_core::model::ClipItem) -> bool {
    match item.kind {
        clip_core::model::Kind::File => !item.files.is_empty() && item.files.iter().all(|path| !path.exists()),
        clip_core::model::Kind::Image => item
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


fn dav_status(palette: Palette, synced: bool) -> Div {
    let size = cs(16.);
    let color = if synced { palette.accent } else { palette.ink_soft };
    div()
        .absolute().left(cs(8.)).top(cs(7.)).size(cs(20.))
        .rounded(rs(5.)).bg(palette.card)
        .flex().items_center().justify_center()
        .child(canvas(|_, _, _| (), move |bounds, (), window, _| {
            let p = |x: f32, y: f32| bounds.origin + point(size * (x / 16.), size * (y / 16.));
            let mut path = PathBuilder::stroke(cs(1.25));
            path.move_to(p(5., 12.));
            path.line_to(p(4., 12.));
            path.cubic_bezier_to(p(4., 6.), p(0., 12.), p(0., 6.));
            path.cubic_bezier_to(p(11., 5.), p(5., 1.), p(10., 1.));
            path.cubic_bezier_to(p(12., 12.), p(16., 5.), p(16., 12.));
            if synced {
                path.move_to(p(5.5, 9.5));
                path.line_to(p(7.5, 11.5));
                path.line_to(p(11., 8.));
            } else {
                path.move_to(p(6., 10.));
                path.line_to(p(10., 10.));
            }
            if let Ok(path) = path.build() { window.paint_path(path, color); }
        }).size(size))
}

/// 渲染一张卡片：白色纸卡 + 顶部夹子 + 正文。
///
/// selected：多选选中（右上角打勾 + 顶部强调条）；missing：文件已失效（整卡置灰）。
#[allow(clippy::too_many_arguments)]
pub(super) fn card(
    palette: Palette,
    // 夹子款式：五款同尺寸，只换造型（见 line/clip.rs）。
    clip_style: ClipStyle,
    id: u64,
    badge: usize,
    multi: bool,
    binding: Option<String>,
    search_ticket: Option<(usize, bool, bool)>,
    corner_push: f32,
    x: Pixels,
    y: Pixels,
    body: AnyElement,
    actions: AnyElement,
    source: Option<String>,
    source_icon: Option<std::path::PathBuf>,
    copied: Option<f32>,
    copied_label: &'static str,
    accent: Rgba,
    selected: bool,
    hovered: bool,
    pinned: bool,
    topped: bool,
    top_button: Option<AnyElement>,
    top_flash: Option<(f32, bool)>,
    missing: bool,
    on_press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    // 右键按下：开（或切换）这张卡的右键菜单。
    on_right: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    // 风动抬起量（逻辑像素，0 = 静止）：抬起时给一层更深的阴影。
    wind_lift: f32,
    // 是否是右键菜单目标或正在拖拽的卡片：加 2px 强调色阴影环（不用 border，不占 1px 布局）。
    menu_target: bool,
    // 分类标记（色带 / 牛皮标签 / 整纸淡染）；None = 未分类。
    category_mark: Option<(super::category::CardStyle, AnyElement)>,
    // 备注「贴在纸面上」的那一款（便签条）：必须画在卡片自己的子层里，才盖得住正文。
    // 卡下票根先于卡片绘制（见 render.rs），不从这里进来。
    note_mark: Option<AnyElement>,
    dav_badge: Option<bool>,
    conflict_label: Option<&'static str>,
) -> AnyElement {
    let mut element = div()
        .absolute()
        .id(ElementId::Integer(id))
        .on_mouse_down(MouseButton::Left, on_press)
        .on_mouse_down(MouseButton::Right, on_right)
        .on_click(on_click)
        .left(x)
        .top(y)
        .w(cs(180.))
        .h(cs(204.))
        .bg(if missing { palette.panel } else { palette.card })
        .rounded_tl(rs(10.))
        .rounded_tr(rs(10.))
        .rounded_bl(rs(10.))
        .rounded_br(rs(10.))
        .shadow_md();
    // 风动抬起时阴影跟着散开：卡片「离开绳面」这层信息只靠影子传达。
    // 右键菜单 / 拖拽目标 / 刚复制过的卡再加一圈 2px 阴影环（不用 border：阴影不参与布局，
    // 也不会在卡内挤掉 1px）。只在动画/菜单/复制提示期间走这条分支，静止仍是上面那个
    // 静态 shadow_md，零分配。
    let copy_ring = copied.is_some();
    if wind_lift > 0.4 || menu_target || copy_ring || top_flash.is_some() {
        let deep = (wind_lift / 6.0).clamp(0.0, 1.0);
        let mut shadows = Vec::with_capacity(3);
        if let Some((elapsed, reduced)) = top_flash {
            let p = (elapsed / 0.52).clamp(0., 1.);
            let color = rgba((super::top::AMBER << 8) | if reduced { 255 } else { (89. * (1. - p)) as u32 });
            shadows.push(BoxShadow::new(px(0.), px(0.), Hsla::from(color))
                .spread_radius(px(if reduced { 2. } else { 2. + 8. * p })));
        } else if (menu_target || copy_ring) && !selected {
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
    // 牛皮标签要盖在图片和颜色块上，色带与淡染保留原来的底层顺序。
    match category_mark {
        Some((super::category::CardStyle::Label, mark)) => element = element.child(body).child(mark),
        Some((_, mark)) => element = element.child(mark).child(body),
        None => element = element.child(body),
    }
    if let Some(synced) = dav_badge {
        element = element.child(dav_status(palette, synced));
    }
    element = element.child(actions);
    // 便签条贴在纸面上，要盖在正文之上，所以留在卡片子层里。
    if let Some(mark) = note_mark {
        element = element.child(mark);
    }

    if topped { element = element.child(super::top::stripe()); }
    if let Some(button) = top_button { element = element.child(button); }

    // 键帽保留并滑开，普通编号才在悬停时隐藏。
    if let Some((count, deep, active)) = search_ticket {
        let amber = rgb(0xC08A2E);
        if active { element = element.shadow(vec![BoxShadow::new(px(0.), px(0.), amber.into()).spread_radius(px(2.))]); }
        if !multi {
            element = element.child(div().absolute().right(px(8. + 28. * corner_push)).top(px(7.))
                .w(px(36.)).h(px(18.)).rounded(rs(4.)).border_1().border_color(amber)
                .bg(palette.card).text_color(palette.ink).text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD)
                .flex().items_center().justify_center().gap(px(3.))
                .child(div().text_color(amber).child("⌕"))
                .child(if count > 9 { "9+".into() } else { count.to_string() })
                .children(deep.then(|| div().absolute().right(px(1.)).top(px(1.)).size(px(4.)).rounded(rs(2.)).bg(amber))));
        }
    } else if !multi && let Some(binding) = binding {
        element = element.child(div().absolute().right(px(8. + 28. * corner_push))
            .top(px(7. - 4. * corner_push)).size(px(24.)).rounded(rs(6.))
            .bg(rgb(0xFFFFFF)).border_1().border_color(rgb(0xCFC9C4))
            .shadow(vec![BoxShadow::new(px(0.), px(2. - corner_push), rgb(0xCFC9C4).into())])
            .flex().items_center().justify_center().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0x2A2826)).child(badge.to_string()).id("quick-cap")
            .tooltip(move |_, cx| cx.new(|_| super::multi::Hint(binding.clone())).into()));
    } else if !multi && !hovered {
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
    if multi && hovered && !selected {
        element = element.child(div().absolute().right(px(8.)).top(px(8.)).size(px(16.))
            .rounded(rs(8.)).border_1().border_color(accent).text_color(accent).text_xs()
            .flex().items_center().justify_center().child("✓"));
    }
    // 已收藏：右下角常驻红星（悬停时让位给收藏按钮）。
    if pinned && !hovered {
        // 已收藏只保留红底白星，不再画内侧白圈。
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
                .rounded(rs(11.))
                .shadow_sm()
                .text_xs()
                .text_color(rgb(0xFFFFFF))
                .child("★"),
        );
    }
    // 来源徽标：卡片左下角，标出这条内容是从哪个应用复制来的。
    // 悬停时让位给左下角的 ✎ 编辑图标（跟编号徽标、收藏星一样，悬停就让路）。
    if let Some(name) = source.filter(|_| !hovered && conflict_label.is_none()) {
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
                .rounded(rs(10.))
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
    // 冲突纸签只是状态提示，裁决仍从设置进入；不占四角按钮的位置。
    if let Some(label) = conflict_label {
        element = element.child(
            div()
                .absolute()
                .left(px(30.))
                .right(px(58.))
                .bottom(px(6.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .h(px(18.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .whitespace_nowrap()
                        .bg(palette.panel)
                        .border_1()
                        .border_color(rgb(super::top::AMBER))
                        .rounded(rs(4.))
                        .text_color(palette.ink)
                        .text_size(px(10.))
                        .child(div().size(px(4.)).rounded(rs(2.)).bg(rgb(super::top::AMBER)))
                        .child(label),
                ),
        );
    }
    // 外圈单独描边；内侧强调线留出纸色间隔，避免视觉上与外圈叠厚。
    if selected {
        element = element
            .child(div().absolute().inset(px(-2.)).rounded(rs(12.)).border_2().border_color(accent))
            .child(div().absolute().left(px(8.)).right(px(8.)).top(px(3.)).h(px(4.)).rounded(rs(2.)).bg(accent))
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .top(px(8.))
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
    // 夹子压住纸面及选中线；风动时抵消纸面抬升，保持夹子位置。
    element = element.child(peg_at(palette, clip_style, -wind_lift));
    // 复制成功的提示：卡片正中的「短绳 + 夹子 + 已复制纸片」。
    // 画在最后（卡片子层最上面）—— GPUI 没有 z-index，只认绘制顺序。
    if let Some(elapsed) = copied {
        let (rope_w, drop_dy, alpha, _lift) = copy_anim(elapsed);
        let rope_cy = 96.0;
        let paper_left = (180.0 - COPY_PAPER_W) / 2.0;
        let paper_top = rope_cy + 12.0 + drop_dy;
        // 外圈扩散：0~0.18s 从卡缘向外扩 2→12px 并淡出，读作「章落下去、气浪散开」。
        // 用 BoxShadow 的 spread（不占布局，也不会被卡片圆角裁掉）。
        let ripple_t = (elapsed / 0.18).clamp(0.0, 1.0);
        if ripple_t < 1.0 {
            // 稿子的口径：spread 2 → 10、accent 浓度 22% → 0、180ms。
            // 浓度直接写进阴影颜色（不再靠整个 div 的 opacity 淡），这样扩散的厚度与亮度
            // 是两条独立曲线：半径一直在长、亮度一直在淡，读作「气浪散开」。
            let mut ring = Hsla::from(accent);
            ring.a = 0.22 * (1.0 - ripple_t);
            element = element.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(cs(180.))
                    .h(cs(204.))
                    .rounded_tl(rs(10.))
                    .rounded_tr(rs(10.))
                    .rounded_bl(rs(10.))
                    .rounded_br(rs(10.))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(0.), ring)
                            .blur_radius(px(0.))
                            .spread_radius(px(2.0 + 8.0 * ripple_t)),
                    ]),
            );
        }
        // 短绳：从中心往两边张开。
        element = element.child(
            div()
                .absolute()
                .left(px(90.0 - rope_w / 2.0))
                .top(px(rope_cy))
                .w(px(rope_w))
                .h(px(2.))
                .rounded_tl(rs(1.))
                .rounded_tr(rs(1.))
                .rounded_bl(rs(1.))
                .rounded_br(rs(1.))
                .bg(palette.rope)
                .opacity(alpha),
        );
        // 夹子：骑在绳线上（纸片用同一颗夹子夹住，绳从它中间穿过）。
        element = element.child(
            div()
                .absolute()
                .left(px(90.0 - 7.0))
                .top(px(rope_cy - 8.0))
                .w(px(14.))
                .h(px(16.))
                .rounded_tl(rs(4.))
                .rounded_tr(rs(4.))
                .rounded_bl(rs(3.))
                .rounded_br(rs(3.))
                .bg(palette.peg_top)
                .opacity(alpha),
        );
        // 纸片：「✓ 已复制」。白纸 + 1px 边 + 左 3px 强调条，落定在卡片正中。
        element = element.child(
            div()
                .absolute()
                .left(px(paper_left))
                .top(px(paper_top))
                .w(px(COPY_PAPER_W))
                .h(px(COPY_PAPER_H))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0xE4DAD1))
                .rounded_tl(rs(8.))
                .rounded_tr(rs(8.))
                .rounded_bl(rs(8.))
                .rounded_br(rs(8.))
                .shadow_sm()
                .opacity(alpha)
                .child(
                    div()
                        .w(px(14.))
                        .h(px(14.))
                        .rounded(rs(7.))
                        .bg(accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(fs(9.))
                        .text_color(rgb(0xFFFFFF))
                        .child("✓"),
                )
                .child(
                    div()
                        .text_size(fs(13.))
                        .text_color(palette.ink)
                        .child(copied_label),
                ),
        );
    }
    element.into_any_element()
}

/// 文件卡是否全部失效：所有源路径都不存在。
pub(super) fn item_missing(item: &clip_core::model::ClipItem) -> bool {
    item.kind == clip_core::model::Kind::File
        && !item.files.is_empty()
        && item.files.iter().all(|path| !path.exists())
}

/// 文字/链接/颜色卡拖出时生成的临时文件路径；写失败返回 None。
pub(super) fn temp_text_file(item: &clip_core::model::ClipItem) -> Option<std::path::PathBuf> {
    let directory = std::env::temp_dir().join("clipline-gpui-drag");
    std::fs::create_dir_all(&directory).ok()?;
    // 链接用 .md、其它用 .txt，跟原版的 text_drag_ext 默认值一致。
    let ext = match item.kind {
        clip_core::model::Kind::Link => "md",
        _ => "txt",
    };
    let path = directory.join(format!("{}.{ext}", item.id));
    // 拖出去的是文件，内容必须是全文（内存里只有摘要）。
    let full = clipboard::full_text(item.id).unwrap_or_else(|| item.text.clone());
    std::fs::write(&path, full.as_bytes()).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::{copy_anim, looks_like_image, COPY_DROP, COPY_MS, COPY_PAPER_H, COPY_PAPER_W, COPY_ROPE_W};

    /// 失效判定要认得出 WebP：压缩后落盘的就是它，只认 PNG 会把好卡片全判成失效。
    #[test]
    fn recognises_every_format_we_store() {
        assert!(looks_like_image(b"\x89PNG\r\n\x1a\n...."));
        assert!(looks_like_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]));
        assert!(looks_like_image(b"GIF89a...."));
        assert!(looks_like_image(b"GIF87a...."));
        assert!(looks_like_image(b"BM...."));
        assert!(looks_like_image(b"RIFF\x26\0\0\0WEBPVP8L"));
        // 零字节、认不出来的是失效。
        assert!(!looks_like_image(b""));
        assert!(!looks_like_image(b"RIFFxxxxWAVE"));
        assert!(!looks_like_image(b"hello world!"));
    }

    /// 复制提示的每一段边界：绳张开 → 纸片落下 → 回弹 → 停住 → 淡出归零。
    ///
    /// 这些数字是「看得见 / 看不见」的分界，被谁动一下都会让提示变得不明显或闪一下就没，
    /// 所以按时刻钉死在测试里，而不是靠肉眼看。
    #[test]
    fn copy_notice_has_visible_phases() {
        let (rope0, drop0, alpha0, _) = copy_anim(0.0);
        assert_eq!(rope0, 0.0, "0ms 绳子还没张开");
        assert_eq!(alpha0, 1.0, "从一开始就是可见的（不做淡入，避免像闪烁）");
        assert_eq!(drop0, -COPY_DROP, "纸片从绳上方的起点开始落");

        let (rope_mid, ..) = copy_anim(0.07);
        assert!(rope_mid > 0.0 && rope_mid < COPY_ROPE_W, "绳在 0.14s 内张开：{rope_mid}");

        let (rope_full, drop_done, alpha_hold, _) = copy_anim(0.30);
        assert_eq!(rope_full, COPY_ROPE_W, "0.14s 后绳满宽");
        assert!(drop_done.abs() < 2.5, "0.26s 后纸片已落定（回弹幅度 2px 内）：{drop_done}");
        assert_eq!(alpha_hold, 1.0, "停住阶段完全不透明");

        let (_, _, alpha_late, _) = copy_anim(0.90);
        assert_eq!(alpha_late, 1.0, "0.90s 才开始淡出");

        let (rope_end, drop_end, alpha_end, _) = copy_anim(COPY_MS);
        assert_eq!(alpha_end, 0.0, "1.12s 完全淡出");
        assert!(drop_end < 0.0, "淡出时整体再上提 6px：{drop_end}");
        assert_eq!(rope_end, COPY_ROPE_W, "绳宽不参与淡出，靠 opacity 一起淡");
    }

    /// 纸片与绳都在卡片可视范围里（卡 180×204）：不能被卡片边界裁掉，也不能压到夹子/角标。
    #[test]
    fn copy_paper_fits_inside_the_card() {
        assert!(COPY_PAPER_W <= 180.0, "纸片不能比卡片宽");
        assert!(COPY_PAPER_H <= 204.0);
        // 纸片居中：左右留白相等且 ≥ 20（给角标/✕ 让位）。
        let side = (180.0 - COPY_PAPER_W) / 2.0;
        assert!(side >= 20.0, "左侧留白 {side}");
        // 静止时纸片底 = 绳 y 96 + 12 + 38 = 146，仍在 204 之内，不压到卡底备注条。
        assert!(96.0 + 12.0 + COPY_PAPER_H <= 204.0);
    }
}
