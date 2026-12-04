//! 卡片右键菜单（方案 C：一叠便签 + 卡通回形针）。
//!
//! 稿与数值出处：design/clipline-rope/menu.html、docs/IMPLEMENTATION.md 的 16.5「卡片右键菜单」。
//! 这个文件只管菜单的模型、几何与绘制；点下去做什么由 line::LineView 的 run_menu_action 执行。

use super::*;
use super::clip;
use crate::shell::i18n::{t, Lang};
use crate::shell::theme::with_alpha;

/// 菜单主层宽度：最长行 + 24；176 是稿里的下限，这里文案已定，直接用 196。
const MENU_W: f32 = 196.0;
/// 行高。
const ROW_H: f32 = 32.0;
/// 虚线分隔占的高度（1px 线 + 上下各 5px）。
const DIVIDER_H: f32 = 11.0;
/// 菜单上下内边距。
const MENU_PAD_Y: f32 = 6.0;
/// 便签后面两层往下露出的距离（第三层比第二层多露 5）。
const SHEET_SLACK: f32 = 10.0;
/// 回形针外框（v4：21×42 → 14×24，面积不到原来的四成）。
///
/// 竖线位置、三个半径、切口高度全从这里推，改尺寸只动这几个常量。
/// 注意：四根竖线 + 墨线描边在 14 宽时已接近下限（相邻白缝只剩 1.1），
/// 再往下缩就必须同时把墨线降到 2.5 以下，否则四根线会糊成一块。
const CLIP_W: f32 = 14.0;
/// 回形针高度。
const CLIP_H: f32 = 22.0;
/// 回形针相对便签左边缘的横向位置：纸外 7、纸上 7（往右下收了一档）。
const CLIP_LEFT: f32 = -6.0;
/// 回形针顶边：纸外 9、纸上 15（高度的 62% 咬在纸上）。
const CLIP_TOP: f32 = -8.0;

/// 菜单项点击后执行的动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MenuAction {
    /// 复制回剪贴板。
    Copy,
    /// 打开预览浮层。
    Preview,
    /// 收藏 / 取消收藏。
    Pin,
    Top,
    TopExpand,
    TopClear,
    Multi(super::multi::Action),
    /// 编辑卡片正文（文字 / 颜色 / 链接卡）。
    Edit,
    /// 添加 / 编辑备注（所有类型都能加）。
    Note,
    /// 删掉这张卡的备注（只有有备注的卡才有这一行）。
    DeleteNote,
    /// 打开卡片内容所在的目录（文件 / 图片 / 文件夹都有；走 Win32 外壳）。
    OpenDir,
    /// 给这张卡挑一个分类（弹下一层分类弹窗，含「无分类」）。
    AddCategory,
    /// 删除这张卡。
    Delete,
}

/// 一行菜单项（文案已按语言解析好，字形与快捷键直接给静态字符串）。
pub(super) struct MenuRow {
    /// 左侧图标字形。
    glyph: &'static str,
    /// 行文案。
    label: &'static str,
    /// 右侧快捷键提示；没有就不占位。
    key: Option<&'static str>,
    /// 是否可点（失效卡的「预览」是灰的）。
    enabled: bool,
    /// 删除行：红字 + 红色图标。
    danger: bool,
    /// 这一行之前画一条虚线分隔。
    divider: bool,
    /// 点击动作。
    action: MenuAction,
}

/// 一张卡的右键菜单状态。
#[derive(Clone, Copy)]
pub(super) struct CardMenu {
    /// 目标卡片 id。
    pub id: u64,
    /// 打开时的光标位置（菜单以它为原点 +8,+6）。
    pub at: Point<Pixels>,
    /// 出现时刻，用来算开合动画。
    pub opened: Instant,
    /// 关闭动画起点；Some 表示正在收起。
    pub closing: Option<Instant>,
    /// 当前悬停行（决定悬停底与左侧竖条）。
    pub hover: Option<usize>,
}

fn multi_rows(lang: Lang) -> Vec<MenuRow> {
    super::multi::ACTIONS.into_iter().map(|(action, glyph, key)| {
        let danger = action == super::multi::Action::Delete;
        MenuRow { glyph, label: t(lang, key), key: None, enabled: true, danger, divider: danger, action: MenuAction::Multi(action) }
    }).collect()
}

fn stack_rows(lang: Lang) -> Vec<MenuRow> {
    [("▾", "top_expand_all", MenuAction::TopExpand, false), ("⇧", "top_clear_all", MenuAction::TopClear, true)]
        .into_iter().map(|(glyph, label, action, danger)| MenuRow {
            glyph, label: t(lang, label), action, danger, key: None, enabled: true, divider: danger,
        }).collect()
}

impl CardMenu {
    /// 以光标位置新建一个刚打开的菜单。
    pub(super) fn new(id: u64, at: Point<Pixels>) -> Self {
        Self {
            id,
            at,
            opened: Instant::now(),
            closing: None,
            hover: Some(0),
        }
    }
}

/// 按卡片类型拼菜单项：文字/颜色多一项「编辑内容」，链接多一项「编辑备注」。
pub(super) fn rows_for(item: &clipboard::ClipItem, lang: Lang) -> Vec<MenuRow> {
    let invalid = super::cards::item_invalid(item);
    let mut rows = vec![
        MenuRow {
            glyph: "⧉",
            label: t(lang, "copy"),
            key: Some("↵"),
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::Copy,
        },
        MenuRow {
            glyph: "⌕",
            label: t(lang, "preview"),
            key: None,
            // 源文件没了的卡片预览出来也是空的，直接给灰的。
            enabled: !invalid,
            danger: false,
            divider: false,
            action: MenuAction::Preview,
        },
        MenuRow {
            glyph: if item.pinned { "★" } else { "☆" },
            label: t(lang, if item.pinned { "unpin" } else { "pin" }),
            key: None,
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::Pin,
        },
        MenuRow {
            glyph: "⇧",
            label: t(lang, if item.topped_at.is_some() { "untop" } else { "top_card" }),
            key: None, enabled: true, danger: false, divider: false, action: MenuAction::Top,
        },
    ];
    // 备注：所有卡片类型都能加（图片/文件也有备注）。
    rows.push(MenuRow {
        glyph: if item.note.is_some() { "✎" } else { "＋" },
        label: if item.note.is_some() {
            t(lang, "edit_note")
        } else {
            t(lang, "add_note")
        },
        key: None,
        enabled: true,
        danger: false,
        divider: false,
        action: MenuAction::Note,
    });
    // 删除备注：只有真写过备注的卡片才给这一行（没有备注时这行不出现，免得点了个寂寞）。
    if item.note.is_some() {
        rows.push(MenuRow {
            glyph: "⌫",
            label: t(lang, "delete_note"),
            key: None,
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::DeleteNote,
        });
    }
    match item.kind {
        // 文件卡与图片卡都给「打开所在目录」（用户 2026-11-29：原来只有文件夹类型才有）。
        // 文件卡打开第一个文件所在目录（本身是文件夹就打开它），图片卡打开图片所在目录；
        // 一律交给 Win32 外壳（platform::shell_open），不自己调 GPUI。
        clipboard::Kind::File | clipboard::Kind::Image => {
            rows.push(MenuRow {
                glyph: "▸",
                label: t(lang, "open_dir"),
                key: None,
                // 源文件已经不存在就没得开。
                enabled: !invalid,
                danger: false,
                divider: false,
                action: MenuAction::OpenDir,
            });
        }
        // 文字 / 颜色 / 链接卡：正文可改，进编辑浮层（链接不再有单独的「编辑备注」）。
        _ => rows.push(MenuRow {
            glyph: "✎",
            label: t(lang, "edit_content"),
            key: None,
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::Edit,
        }),
    }
    // 添加到分类：弹下一层分类弹窗（含「无分类」），与拖拽归类是同一个写库入口。
    rows.push(MenuRow {
        glyph: "◈",
        label: t(lang, "add_to_category"),
        key: None,
        enabled: true,
        danger: false,
        divider: true,
        action: MenuAction::AddCategory,
    });
    rows.push(MenuRow {
        glyph: "✕",
        label: t(lang, "delete"),
        key: Some("Del"),
        enabled: true,
        danger: true,
        divider: false,
        action: MenuAction::Delete,
    });
    rows
}

/// 菜单总高：行 + 虚线 + 上下内边距（5 行 1 条线 = 183，与稿一致）。
pub(super) fn menu_height(rows: &[MenuRow]) -> f32 {
    let dividers = rows.iter().filter(|row| row.divider).count() as f32;
    rows.len() as f32 * ROW_H + dividers * DIVIDER_H + MENU_PAD_Y * 2.0
}

/// 菜单左上角位置：光标 +8,+6，右/下越界翻转，最后整体钳在窗口内（四边留 8px）。
pub(super) fn place(at: Point<Pixels>, h: f32, viewport: Size<Pixels>) -> Point<Pixels> {
    let vw = viewport.width.as_f32();
    let vh = viewport.height.as_f32();
    let mut x = at.x.as_f32() + 8.0;
    let mut y = at.y.as_f32() + 6.0;
    // 右边放不下就翻到光标左侧，下边放不下就翻到光标上方。
    if x + MENU_W + 8.0 > vw {
        x = at.x.as_f32() - MENU_W - 8.0;
    }
    if y + h + 8.0 > vh {
        y = at.y.as_f32() - h - 6.0;
    }
    // 翻完还可能出界（窗口比菜单还小时），统一钳回来。
    x = x.clamp(8.0, (vw - MENU_W - 8.0).max(8.0));
    y = y.clamp(8.0, (vh - h - 8.0).max(8.0));
    point(px(x), px(y))
}

/// 回形针（菜单版）：路径与配色复用 line/clip.rs，尺寸仍按 CLIP_W×CLIP_H（14×22）。
///
/// `dy` 是出现动画的位移（从 -4 落回 0），跟菜单一起淡入淡出。
fn paperclip(palette: Palette, dy: f32) -> AnyElement {
    let body = clip::paperclip_canvas(palette, CLIP_W, CLIP_H, clip::ClipPen::MENU, dy);
    div()
        .absolute()
        // 位置：纸外露 6、纸上咬 8——纸边正好压在两个下弯之间，读作「夹住」。
        .left(px(CLIP_LEFT))
        .top(px(CLIP_TOP + dy))
        .w(px(CLIP_W))
        .h(px(CLIP_H))
        .child(body)
        // 14×22 这个尺寸不再画高光：线身只有 2.0 宽，再叠一条 1.2 的白条
        // 会把线身切断，看起来像脏点（与设计稿 16×32 那版同一结论）。
        .into_any_element()
}

/// 虚线分隔：主线 172 宽按 4px 线段 + 4px 间隔摆，跟稿里的 repeating-gradient 一致。
fn divider() -> AnyElement {
    let mut row = div()
        .h(px(1.))
        .mx(px(12.))
        .my(px(5.))
        .flex()
        .gap(px(4.));
    for _ in 0..21 {
        row = row.child(div().w(px(4.)).h(px(1.)).bg(rgb(0xE3DDD8)));
    }
    row.into_any_element()
}

impl LineView {
    /// 菜单用键盘操作（↑↓ 换行 / ↵ 执行 / Del 删除）。
    ///
    /// 绳子窗口不抢焦点，键盘事件是 esc_hook 的全局钩子拦下来送到这里的。
    /// 返回前不改状态也会 notify：高亮行要跟着变。
    pub(super) fn handle_menu_key(
        &mut self,
        vk: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.menu else {
            return;
        };
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        let rows = if menu.id == super::top::STACK_ID { stack_rows(lang) }
            else if self.selected.contains(&menu.id) { multi_rows(lang) }
            else if let Some(item) = self.items.iter().find(|item| item.id == menu.id) { rows_for(item, lang) }
            else { self.menu = None; self.menu_bounds = None; return; };
        // 0x0D 回车 / 0x2E Del / 0x26 ↑ / 0x28 ↓（与 Win32 虚拟键码一致）。
        match vk {
            0x0D => {
                let index = menu.hover.unwrap_or(0);
                if let Some(row) = rows.get(index) {
                    if row.enabled {
                        self.run_menu_action(row.action, window, cx);
                    }
                }
            }
            0x2E => self.run_menu_action(if self.selected.contains(&menu.id) { MenuAction::Multi(super::multi::Action::Delete) } else { MenuAction::Delete }, window, cx),
            0x26 | 0x28 => {
                let step: i32 = if vk == 0x26 { -1 } else { 1 };
                let len = rows.len() as i32;
                if len == 0 {
                    return;
                }
                let mut index = menu.hover.unwrap_or(0) as i32;
                // 跳过灰掉的行（失效卡的「预览」），循环一圈总能停在可用的行上。
                for _ in 0..len {
                    index = (index + step).rem_euclid(len);
                    if rows[index as usize].enabled {
                        break;
                    }
                }
                if let Some(menu) = self.menu.as_mut() {
                    menu.hover = Some(index as usize);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 渲染右键菜单；没有菜单（或卡片已不存在）时返回空列表。
    pub(super) fn render_menu(
        &mut self,
        lang: Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(menu) = self.menu else {
            return Vec::new();
        };
        let rows = if menu.id == super::top::STACK_ID { stack_rows(lang) }
            else if self.selected.contains(&menu.id) { multi_rows(lang) }
            else if let Some(item) = self.items.iter().find(|item| item.id == menu.id) { rows_for(item, lang) }
            else { self.menu = None; self.menu_bounds = None; return Vec::new(); };
        let menu_h = menu_height(&rows);
        let pos = place(menu.at, menu_h, size(width, height));
        // 命中范围含便签下面露出的那截，点到纸边也算「菜单内」。
        self.menu_bounds = Some(Bounds {
            origin: pos,
            size: size(px(MENU_W), px(menu_h + SHEET_SLACK)),
        });

        // 开合：出现落 10px/120ms + 90ms 淡入；关闭上抬 6px/90ms 淡出。只动 top 与 opacity。
        let closing = menu.closing;
        let (dy, alpha, clip_dy) = match closing {
            Some(start) => {
                let p = (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0);
                (-6.0 * p, 1.0 - p, -2.0 * p)
            }
            None => {
                let t = menu.opened.elapsed().as_secs_f32();
                let rise = ease_out(t / 0.12);
                let clip = ease_out(t / 0.10);
                (-10.0 * (1.0 - rise), (t / 0.09).clamp(0.0, 1.0), -4.0 * (1.0 - clip))
            }
        };

        // 便签叠：后两层不用 transform（GPUI 没有），靠 left/right/top/bottom 撑出「一叠」。
        let sheet_3 = div()
            .absolute()
            .left(px(6.))
            .right(px(6.))
            .top(px(8.))
            .bottom(px(-10.))
            .bg(rgba(0xFFFFFFD1))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .shadow_sm();
        let sheet_2 = div()
            .absolute()
            .left(px(3.))
            .right(px(3.))
            .top(px(4.))
            .bottom(px(-5.))
            .bg(rgba(0xFFFFFFEB))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            .shadow_sm();
        let mut front = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .bottom(px(0.))
            .py(px(MENU_PAD_Y))
            .flex()
            .flex_col()
            .bg(rgb(0xFFFFFF))
            .rounded_tl(rs(10.))
            .rounded_tr(rs(10.))
            .rounded_bl(rs(10.))
            .rounded_br(rs(10.))
            // 稿里的两层投影：0 8 22 rgba(62,52,46,.18) + 0 2 6 rgba(62,52,46,.10)。
            .shadow(vec![
                BoxShadow::new(px(0.), px(8.), Hsla::from(rgba(0x3E342E2E))).blur_radius(px(22.)),
                BoxShadow::new(px(0.), px(2.), Hsla::from(rgba(0x3E342E1A))).blur_radius(px(6.)),
            ])
            // 菜单面板要挡住背后的卡片：不然点菜单行时那张卡也会收到按下（武装拖出、
            // 按住一挪就成了 OLE 拖拽），悬停也会让卡片自己浮起来。
            .occlude();

        for (index, row) in rows.iter().enumerate() {
            if row.divider {
                front = front.child(divider());
            }
            let hovered = menu.hover == Some(index) && !closing.is_some();
            let danger = row.danger;
            let enabled = row.enabled;
            // 文字色：删除红、禁用次要灰、正常墨色（都按稿的对比度）。
            let text_color = if danger {
                rgb(0xC0352B)
            } else if !enabled {
                rgb(0x6F666B)
            } else {
                rgb(0x2E2A2C)
            };
            // 图标色：悬停跟强调色，删除浅红，禁用降到 45%（文字仍是 5.5:1）。
            let icon_color = if !enabled {
                with_alpha(rgb(0x9A918C), 115)
            } else if danger {
                rgb(0xD5857F)
            } else if hovered {
                palette.accent
            } else {
                rgb(0x9A918C)
            };
            let action = row.action;
            let mut entry = div()
                .id(ElementId::Name(format!("menu-row-{index}").into()))
                .h(px(ROW_H))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(9.))
                .text_size(fs(13.))
                .text_color(text_color)
                // 行自己也吞掉按下，别让根层把这一下当成「点空白」收起绳子。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .on_hover(cx.listener(move |this, is_hovered: &bool, _window, cx| {
                    if *is_hovered {
                        let changed = this.menu.as_ref().map(|menu| menu.hover) != Some(Some(index));
                        if changed {
                            if let Some(menu) = this.menu.as_mut() {
                                menu.hover = Some(index);
                            }
                            cx.notify();
                        }
                    }
                }));
            if hovered {
                entry = entry
                    .bg(with_alpha(palette.accent, 20))
                    // 悬停：左侧 2px 强调色竖条，上下各缩进 6。
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(6.))
                            .bottom(px(6.))
                            .w(px(2.))
                            .bg(palette.accent)
                            .rounded_tl(rs(2.))
                            .rounded_tr(rs(2.))
                            .rounded_bl(rs(2.))
                            .rounded_br(rs(2.)),
                    );
            }
            entry = entry.child(
                div()
                    .w(px(14.))
                    .flex()
                    .justify_center()
                    .text_size(fs(12.))
                    .text_color(icon_color)
                    .child(row.glyph),
            );
            entry = entry.child(div().child(row.label));
            entry = entry.child(div().flex_1());
            if let Some(key) = row.key {
                entry = entry.child(
                    div()
                        .text_size(fs(10.5))
                        .text_color(rgb(0xA79E99))
                        .child(key),
                );
            }
            if enabled {
                entry = entry.cursor_pointer().on_click(cx.listener(
                    move |this, _event, window, cx| {
                        this.run_menu_action(action, window, cx);
                    },
                ));
            } else {
                entry = entry.cursor_default();
            }
            front = front.child(entry);
        }
        // 回形针最后画：压在便签内容之上，随菜单一起位移淡入。
        front = front.child(paperclip(palette, clip_dy));

        vec![div()
            .absolute()
            .left(pos.x)
            .top(pos.y + px(dy))
            .w(px(MENU_W))
            .h(px(menu_h))
            .opacity(alpha)
            .child(sheet_3)
            .child(sheet_2)
            .child(front)
            .into_any_element()]
    }
}

#[cfg(test)]
mod tests {
    // 注意：这里不能 `use super::*`——那会把 gpui_kit 的 `test` 宏带进来，
    // 把内建的 `#[test]` 顶掉，编译直接报「expanding #[test] 递归超限」。
    use super::{clip::clip_colors, menu_height, place, rows_for, MenuAction, MENU_W};
    use crate::clipboard::{ClipItem, Kind};
    use crate::shell::i18n::{t, Lang};
    use gpui_kit::{point, px, size};

    /// 造一条测试卡片（不碰真实剪贴板数据）。
    fn item(kind: Kind, pinned: bool) -> ClipItem {
        let mut item = ClipItem::fresh(1, kind, "x".into(), None, Vec::new(), 0, None, None);
        item.pinned = pinned;
        item
    }

    /// 置顶菜单插在收藏之后，基础 8 行 279px，有备注时 9 行 311px。
    #[test]
    fn menu_height_matches_draft() {
        let text = rows_for(&item(Kind::Text, false), Lang::Zh);
        assert_eq!(text.len(), 8);
        assert_eq!(text[3].action, MenuAction::Top);
        assert_eq!(menu_height(&text), 279.0);
        let mut noted = item(Kind::Text, false);
        noted.note = Some("memo".into());
        assert_eq!(menu_height(&rows_for(&noted, Lang::Zh)), 311.0);
        assert_eq!(text.last().map(|row| row.action), Some(MenuAction::Delete));

        // 文件卡与图片卡不再分叉：两者都是 8 行（都有「打开所在目录」）。
        let file = rows_for(&item(Kind::File, false), Lang::Zh);
        assert_eq!(file.len(), 8);
        assert_eq!(menu_height(&file), 279.0);
        assert!(file.iter().all(|row| row.enabled));
        let image = rows_for(&item(Kind::Image, false), Lang::Zh);
        assert_eq!(image.len(), 8);
        assert_eq!(menu_height(&image), 279.0);
        // 文件夹卡与普通文件卡同高（以前文件夹多一行，现在都走「打开所在目录」）。
        let mut dir = item(Kind::File, false);
        dir.files = vec![std::path::PathBuf::from("D:素材")];
        dir.dir_flags = vec![true];
        let dir_rows = rows_for(&dir, Lang::Zh);
        assert_eq!(dir_rows.len(), 8);
        assert_eq!(menu_height(&dir_rows), 279.0);
        assert!(dir_rows.iter().any(|row| row.action == MenuAction::OpenDir));
    }

    /// 链接卡：与文字/颜色卡一样有「编辑内容」与「添加备注」；收藏行反映当前状态。
    #[test]
    fn link_rows_use_edit_and_pin_state() {
        let link = rows_for(&item(Kind::Link, true), Lang::Zh);
        assert_eq!(link.len(), 8);
        assert!(link.iter().any(|row| row.action == MenuAction::Edit));
        assert_eq!(link[2].glyph, "★");
        assert_eq!(link[2].label, t(Lang::Zh, "unpin"));
    }

    /// 定位：右下角要翻转，翻不进去就钳在窗口内。
    #[test]
    fn place_flips_and_clamps() {
        let viewport = size(px(920.), px(427.));
        // 左上角光标：直接 +8,+6。
        let near = place(point(px(100.), px(100.)), 183., viewport);
        assert_eq!((near.x.as_f32(), near.y.as_f32()), (108., 106.));
        // 右下角光标：翻到光标左上也仍在窗口内。
        let far = place(point(px(900.), px(420.)), 183., viewport);
        assert!(far.x + px(MENU_W) + px(8.) <= px(920.));
        assert!(far.y + px(183.) + px(8.) <= px(427.));
        // 窗口比菜单还小：钳到 8px，不出负坐标。
        let tiny = place(point(px(4.), px(4.)), 183., size(px(120.), px(100.)));
        assert_eq!((tiny.x.as_f32(), tiny.y.as_f32()), (8., 8.));
    }

    /// 回形针线身跟着主题走：粉主题提亮后是 #E780A3，石墨改用 peg_top 且墨线更深。
    #[test]
    fn clip_colors_follow_theme() {
        let pink = crate::shell::theme::ThemeId::Pink.palette();
        let (wire, ink) = clip_colors(pink);
        assert_eq!(
            (
                (wire.r * 255.0).round() as u32,
                (wire.g * 255.0).round() as u32,
                (wire.b * 255.0).round() as u32
            ),
            (0xE7, 0x80, 0xA3)
        );
        assert_eq!(
            ((ink.r * 255.0).round() as u32, (ink.g * 255.0).round() as u32),
            (0x2E, 0x2A)
        );
        let graphite = crate::shell::theme::ThemeId::Graphite.palette();
        let (wire, ink) = clip_colors(graphite);
        // 石墨：线身取 peg_top(#5C616A) 提亮到 #797D85，墨线压深到 #1C1E22。
        assert_eq!(
            (
                (wire.r * 255.0).round() as u32,
                (wire.g * 255.0).round() as u32,
                (wire.b * 255.0).round() as u32
            ),
            (0x79, 0x7D, 0x85)
        );
        assert_eq!((ink.r * 255.0).round() as u32, 0x1C);
    }
    /// 造一张「带备注 / 文件是目录」的卡片（复用 fresh，只补这次要用的字段）。
    fn item_with(kind: Kind, note: Option<&'static str>, dir: bool) -> ClipItem {
        let files = if kind == Kind::File {
            vec![std::path::PathBuf::from("C:/work/a.txt")]
        } else {
            Vec::new()
        };
        let mut it = ClipItem::fresh(1, kind, "x".into(), None, files, 0, None, None);
        it.note = note.map(|text| text.to_string());
        if kind == Kind::File {
            it.dir_flags = vec![dir];
        }
        it
    }

    fn actions(it: &ClipItem) -> Vec<MenuAction> {
        rows_for(it, Lang::Zh).into_iter().map(|row| row.action).collect()
    }

    /// 「删除备注」只在真有备注时出现 —— 没备注时给这行等于骗人。
    #[test]
    fn delete_note_row_only_with_a_note() {
        assert!(actions(&item_with(Kind::Text, Some("待办：改 bug"), false)).contains(&MenuAction::DeleteNote));
        assert!(!actions(&item_with(Kind::Text, None, false)).contains(&MenuAction::DeleteNote));
        // 图片卡写了备注也有这一行。
        assert!(actions(&item_with(Kind::Image, Some("截图：登录页"), false)).contains(&MenuAction::DeleteNote));
        // 写了备注的卡片整体高一行。
        let with_note = rows_for(&item_with(Kind::Text, Some("x"), false), Lang::Zh);
        let without = rows_for(&item_with(Kind::Text, None, false), Lang::Zh);
        assert_eq!(menu_height(&with_note) - menu_height(&without), 32.0);
    }

    /// 「打开所在目录」：普通文件卡 / 文件夹卡 / 图片卡都有，文字卡没有。
    #[test]
    fn open_dir_row_covers_file_and_image() {
        assert!(actions(&item_with(Kind::File, None, false)).contains(&MenuAction::OpenDir));
        assert!(actions(&item_with(Kind::File, None, true)).contains(&MenuAction::OpenDir));
        assert!(actions(&item_with(Kind::Image, None, false)).contains(&MenuAction::OpenDir));
        assert!(!actions(&item_with(Kind::Text, None, false)).contains(&MenuAction::OpenDir));
        // 旧动作 OpenFolder 已被 OpenDir 取代（枚举里没有它了，编译期就挡住回退）。
    }

    /// 「添加到分类」在所有类型上都在，并且排在删除之前（危险项永远最后一行）。
    #[test]
    fn add_category_sits_before_delete() {
        for kind in [Kind::Text, Kind::Link, Kind::Color, Kind::Image, Kind::File] {
            let list = actions(&item_with(kind, None, false));
            let cat = list.iter().position(|action| *action == MenuAction::AddCategory);
            let del = list.iter().position(|action| *action == MenuAction::Delete);
            assert!(cat.is_some(), "{kind:?} 缺「添加到分类」");
            assert!(cat.unwrap() < del.unwrap(), "{kind:?} 删除必须是最后一行");
        }
    }
}

