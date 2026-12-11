//! 菜单状态、行构建与主菜单定位。

use crate::*;
use ui_kit::i18n::{Lang, t};

/// 菜单主层宽度：最长行 + 24；176 是稿里的下限，这里文案已定，直接用 196。
pub(super) const MENU_W: f32 = 196.0;
/// 行高。
pub(super) const ROW_H: f32 = 32.0;
/// 虚线分隔占的高度（1px 线 + 上下各 5px）。
pub(super) const DIVIDER_H: f32 = 11.0;
/// 菜单上下内边距。
pub(super) const MENU_PAD_Y: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuAction {
    /// 复制回剪贴板。
    Copy,
    /// 打开预览浮层。
    Preview,
    /// 收藏 / 取消收藏。
    Pin,
    Top,
    TopExpand,
    TopClear,
    Multi(crate::multi::Action),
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
    Sync,
    /// 删除这张卡。
    Delete,
}

/// 一行菜单项（文案已按语言解析好，字形与快捷键直接给静态字符串）。
pub(super) struct MenuRow {
    /// 左侧图标字形。
    pub(super) glyph: &'static str,
    /// 行文案。
    pub(super) label: &'static str,
    /// 右侧快捷键提示；没有就不占位。
    pub(super) key: Option<&'static str>,
    /// 是否可点（失效卡的「预览」是灰的）。
    pub(super) enabled: bool,
    /// 删除行：红字 + 红色图标。
    pub(super) danger: bool,
    /// 这一行之前画一条虚线分隔。
    pub(super) divider: bool,
    /// 点击动作。
    pub(super) action: MenuAction,
}

/// 一张卡的右键菜单状态。
#[derive(Clone, Copy)]
pub(crate) struct CardMenu {
    /// 目标卡片 id。
    pub(crate) id: u64,
    /// 打开时的光标位置（菜单以它为原点 +8,+6）。
    pub(crate) at: Point<Pixels>,
    /// 出现时刻，用来算开合动画。
    pub(crate) opened: Instant,
    /// 关闭动画起点；Some 表示正在收起。
    pub(crate) closing: Option<Instant>,
    /// 当前悬停行（决定悬停底与左侧竖条）。
    pub(crate) hover: Option<usize>,
    pub(crate) sync_bounds: Option<Bounds<Pixels>>,
    pub(super) sync_choice: Option<usize>,
    pub(super) sync_opened: Instant,
    pub(super) sync_keyboard: bool,
}

pub(super) fn supported(item: &clip_core::model::ClipItem) -> bool {
    matches!(
        item.kind,
        clip_core::model::Kind::Text | clip_core::model::Kind::Link | clip_core::model::Kind::Color
    )
}

fn sync_row(lang: Lang, enabled: bool) -> MenuRow {
    MenuRow {
        glyph: "⇄",
        label: t(lang, "settings.window.data_sync"),
        key: Some("›"),
        enabled,
        danger: false,
        divider: false,
        action: MenuAction::Sync,
    }
}

pub(super) fn multi_rows(lang: Lang, supported: bool) -> Vec<MenuRow> {
    let mut rows: Vec<_> = crate::multi::ACTIONS
        .into_iter()
        .map(|(action, glyph, key)| {
            let danger = action == crate::multi::Action::Delete;
            MenuRow {
                glyph,
                label: t(lang, key),
                key: None,
                enabled: true,
                danger,
                divider: danger,
                action: MenuAction::Multi(action),
            }
        })
        .collect();
    let mut row = sync_row(lang, supported);
    row.label = t(lang, "rope.menu.sync.send_selected");
    let before_delete = rows.iter().position(|row| row.danger).unwrap_or(rows.len());
    rows.insert(before_delete, row);
    rows
}

pub(super) fn stack_rows(lang: Lang) -> Vec<MenuRow> {
    [
        ("▾", "top.expand_all", MenuAction::TopExpand, false),
        ("⇧", "top.clear_all", MenuAction::TopClear, true),
    ]
    .into_iter()
    .map(|(glyph, label, action, danger)| MenuRow {
        glyph,
        label: t(lang, label),
        action,
        danger,
        key: None,
        enabled: true,
        divider: danger,
    })
    .collect()
}

impl CardMenu {
    /// 以光标位置新建一个刚打开的菜单。
    pub(crate) fn new(id: u64, at: Point<Pixels>) -> Self {
        Self {
            id,
            at,
            opened: Instant::now(),
            closing: None,
            hover: Some(0),
            sync_bounds: None,
            sync_choice: None,
            sync_opened: Instant::now(),
            sync_keyboard: false,
        }
    }
}

/// 按卡片类型拼菜单项：文字/颜色多一项「编辑内容」，链接多一项「编辑备注」。
pub(super) fn rows_for(item: &clip_core::model::ClipItem, lang: Lang) -> Vec<MenuRow> {
    let invalid = clip_store::item_file_invalid(item);
    let mut rows = vec![
        MenuRow {
            glyph: "⧉",
            label: t(lang, "app.copy"),
            key: Some("↵"),
            enabled: item.pending_files == 0,
            danger: false,
            divider: false,
            action: MenuAction::Copy,
        },
        MenuRow {
            glyph: "⌕",
            label: t(lang, "card.preview"),
            key: None,
            // 源文件没了的卡片预览出来也是空的，直接给灰的。
            enabled: !invalid,
            danger: false,
            divider: false,
            action: MenuAction::Preview,
        },
        MenuRow {
            glyph: if item.pinned { "★" } else { "☆" },
            label: t(lang, if item.pinned { "card.unpin" } else { "card.pin" }),
            key: None,
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::Pin,
        },
        MenuRow {
            glyph: "⇧",
            label: t(
                lang,
                if item.topped_at.is_some() {
                    "top.unpin"
                } else {
                    "top.pin"
                },
            ),
            key: None,
            enabled: true,
            danger: false,
            divider: false,
            action: MenuAction::Top,
        },
    ];
    // 备注：所有卡片类型都能加（图片/文件也有备注）。
    rows.push(MenuRow {
        glyph: if item.note.is_some() { "✎" } else { "＋" },
        label: if item.note.is_some() {
            t(lang, "note.edit_note")
        } else {
            t(lang, "note.add_note")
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
            label: t(lang, "note.delete_note"),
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
        // 一律交给 Win32 外壳（clip_win::shell_open），不自己调 GPUI。
        clip_core::model::Kind::File | clip_core::model::Kind::Image => {
            rows.push(MenuRow {
                glyph: "▸",
                label: t(lang, "card.open_dir"),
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
            label: t(lang, "note.edit_content"),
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
        label: t(lang, "rope.category.add_to_category"),
        key: None,
        enabled: true,
        danger: false,
        divider: true,
        action: MenuAction::AddCategory,
    });
    rows.push(sync_row(lang, supported(item)));
    rows.push(MenuRow {
        glyph: "×",
        label: t(lang, "app.delete"),
        key: Some("Del"),
        enabled: true,
        danger: true,
        divider: true,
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
pub(crate) fn place(at: Point<Pixels>, h: f32, viewport: Size<Pixels>) -> Point<Pixels> {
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

#[cfg(test)]
mod tests {
    use super::{MENU_W, MenuAction, menu_height, place, rows_for};
    use clip_core::model::{ClipItem, Kind};
    use gpui_kit::{point, px, size};
    use ui_kit::i18n::{Lang, t};

    /// 造一条测试卡片（不碰真实剪贴板数据）。
    fn item(kind: Kind, pinned: bool) -> ClipItem {
        let mut item = ClipItem::fresh(1, kind, "x".into(), None, Vec::new(), 0, None, None);
        item.pinned = pinned;
        item
    }

    /// 数据同步插在归类与删除之间，删除前有独立分隔。
    #[test]
    fn menu_height_matches_draft() {
        let text = rows_for(&item(Kind::Text, false), Lang::Zh);
        assert_eq!(text.len(), 9);
        assert_eq!(text[3].action, MenuAction::Top);
        assert_eq!(menu_height(&text), 322.0);
        let mut noted = item(Kind::Text, false);
        noted.note = Some("memo".into());
        assert_eq!(menu_height(&rows_for(&noted, Lang::Zh)), 354.0);
        assert_eq!(text.last().map(|row| row.action), Some(MenuAction::Delete));

        // 文件卡和图片卡保留相同行数，但不开放正文副本发送。
        let file = rows_for(&item(Kind::File, false), Lang::Zh);
        assert_eq!(file.len(), 9);
        assert_eq!(menu_height(&file), 322.0);
        assert!(
            file.iter()
                .filter(|row| !row.enabled)
                .all(|row| row.action == MenuAction::Sync)
        );
        assert!(
            !file
                .iter()
                .find(|row| row.action == MenuAction::Sync)
                .unwrap()
                .enabled
        );
        let image = rows_for(&item(Kind::Image, false), Lang::Zh);
        assert_eq!(image.len(), 9);
        assert_eq!(menu_height(&image), 322.0);
        // 文件夹卡与普通文件卡同高（以前文件夹多一行，现在都走「打开所在目录」）。
        let mut dir = item(Kind::File, false);
        dir.files = vec![std::path::PathBuf::from("D:素材")];
        dir.dir_flags = vec![true];
        let dir_rows = rows_for(&dir, Lang::Zh);
        assert_eq!(dir_rows.len(), 9);
        assert_eq!(menu_height(&dir_rows), 322.0);
        assert!(dir_rows.iter().any(|row| row.action == MenuAction::OpenDir));
    }

    /// 链接卡：与文字/颜色卡一样有「编辑内容」与「添加备注」；收藏行反映当前状态。
    #[test]
    fn link_rows_use_edit_and_pin_state() {
        let link = rows_for(&item(Kind::Link, true), Lang::Zh);
        assert_eq!(link.len(), 9);
        assert!(link.iter().any(|row| row.action == MenuAction::Edit));
        assert_eq!(link[2].glyph, "★");
        assert_eq!(link[2].label, t(Lang::Zh, "card.unpin"));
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
        rows_for(it, Lang::Zh)
            .into_iter()
            .map(|row| row.action)
            .collect()
    }

    /// 「删除备注」只在真有备注时出现 —— 没备注时给这行等于骗人。
    #[test]
    fn delete_note_row_only_with_a_note() {
        assert!(
            actions(&item_with(Kind::Text, Some("待办：改 bug"), false))
                .contains(&MenuAction::DeleteNote)
        );
        assert!(!actions(&item_with(Kind::Text, None, false)).contains(&MenuAction::DeleteNote));
        // 图片卡写了备注也有这一行。
        assert!(
            actions(&item_with(Kind::Image, Some("截图：登录页"), false))
                .contains(&MenuAction::DeleteNote)
        );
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
            let cat = list
                .iter()
                .position(|action| *action == MenuAction::AddCategory);
            let del = list.iter().position(|action| *action == MenuAction::Delete);
            assert!(cat.is_some(), "{kind:?} 缺「添加到分类」");
            assert_eq!(list[cat.unwrap() + 1], MenuAction::Sync);
            assert_eq!(del.unwrap(), list.len() - 1, "{kind:?} 删除必须是最后一行");
        }
    }
}
