//! 极简双语文案：中文 / English。
//!
//! 语言设置：auto（跟随系统）/ zh / en。文案按 key 查表，漏掉的 key 原样返回便于排查。

use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// 界面语言。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// 中文。
    Zh,
    /// English。
    En,
}

/// 把设置里的语言键解析成具体语言；auto 跟随系统 UI 语言。
pub fn resolve(setting: &str) -> Lang {
    match setting {
        "zh" => Lang::Zh,
        "en" => Lang::En,
        _ => {
            if system_is_chinese() {
                Lang::Zh
            } else {
                Lang::En
            }
        }
    }
}

/// 系统 UI 语言是否中文（主语言 ID 为 0x04）。
fn system_is_chinese() -> bool {
    let id = unsafe { GetUserDefaultUILanguage() };
    (id & 0x3FF) == 0x04
}

/// 取文案。
pub fn t(lang: Lang, key: &'static str) -> &'static str {
    let (zh, en) = match key {
        "all" => ("全部", "All"),
        "tagline" => ("晾衣绳剪贴板", "Clipboard clothesline"),
        "text" => ("文字", "Text"),
        "link" => ("链接", "Link"),
        "color" => ("颜色", "Color"),
        "image" => ("图片", "Image"),
        "file" => ("文件", "File"),
        "favorites" => ("收藏", "Favorites"),
        "tidy" => ("整理", "Tidy"),
        "undo" => ("撤销", "Undo"),
        "copy" => ("复制", "Copy"),
        "preview" => ("预览", "Preview"),
        "pin" => ("收藏", "Pin"),
        "unpin" => ("取消收藏", "Unpin"),
        "edit_content" => ("编辑内容", "Edit"),
        "delete" => ("删除", "Delete"),
        "cancel" => ("取消", "Cancel"),
        "save" => ("保存", "Save"),
        "saved_ok" => ("已保存 ✓", "Saved ✓"),
        "unsaved" => ("未保存", "Unsaved"),
        "discard_hint" => ("再按 Esc 丢弃修改", "Press Esc again to discard"),
        "chars" => ("字", "chars"),
        "over_by" => ("超出", "over by"),
        "settings" => ("设置", "Settings"),
        "copied" => ("已复制", "Copied"),
        "empty_hint" => (
            "复制文字、链接或颜色，就会挂在这里",
            "Copy text, links or colors to hang them here",
        ),
        "selected" => ("已选", "Picked"),
        
        "missing" => ("源文件已失效", "Source file missing"),
        "image_missing" => ("图片已失效", "Image file missing"),
        "fold" => ("点击折叠", "click to fold"),
        "folded" => ("已折叠", "folded"),
        "within3" => ("三日内", "Within 3 days"),
        "within_week" => ("一周内", "Within a week"),
        "older" => ("更早前", "Earlier"),
        "by_date" => ("按日期", "By date"),
        "search" => ("搜索…", "Search…"),
        "general" => ("常规", "General"),
        "invoke" => ("呼出与快捷键", "Hotkey"),
        "clipboard" => ("剪贴板", "Clipboard"),
        "look" => ("外观", "Appearance"),
        "theme" => ("主题", "Theme"),
        "theme_hint" => (
            "粉色为新增默认主题，原 5 套主题全部保留。",
            "Pink is the new default; the original five themes are kept.",
        ),

        "category_manage" => ("分类管理", "Categories"),
        "category_new" => ("新建分类", "New category"),
        "category_edit" => ("编辑这个分类", "Editing category"),
        "category_empty" => ("还没有分类，起个名字加一个吧", "No categories yet"),
        "category_name_hint" => ("分类名（最多 12 个字）", "Category name"),
        "category_preview" => ("分类预览", "Preview"),
        "add_note" => ("添加备注", "Add note"),
        "edit_note" => ("编辑备注", "Edit note"),
        "note_title" => ("备注", "Note"),
        "note_placeholder" => ("写点备注…", "Add a note…"),
        "note_clear" => ("删除备注", "Clear note"),
        "category_section" => ("分类与备注", "Categories & notes"),
        "category_card_style" => ("卡片分类标记", "Category mark"),
        "category_style_band" => ("顶部色带", "Top band"),
        "category_style_label" => ("牛皮标签", "Kraft label"),
        "category_style_tint" => ("整纸淡染", "Paper tint"),
        "note_card_style" => ("备注展示", "Note display"),
        "note_style_strip" => ("纸底便签", "Bottom strip"),
        "note_style_ticket" => ("竖票", "Vertical ticket"),
        "note_style_stub" => ("卡下票根", "Hanging stub"),
        "note_editor" => ("备注输入", "Note editor"),
        "note_editor_paper" => ("便签纸", "Note paper"),
        "note_editor_receipt" => ("小票", "Receipt"),
        "retention" => ("卡片保留", "Keep cards"),
        "show_source" => ("显示来源信息", "Show source app"),
        "show_source_desc" => (
            "关闭后不再记录新卡片的来源与图标（已有卡片保持原样），卡片左下角也不显示来源徽标。",
            "When off, new cards stop recording the source app and its icon; existing cards keep theirs, and the badge is hidden.",
        ),
        "scroll_mode" => ("滚动方式", "Scroll"),
        "scroll_pages" => ("翻页", "By page"),
        "scroll_smooth" => ("平滑滚动", "Smooth"),
        "hotkey" => ("呼出快捷键", "Shortcut"),
        "rebind" => ("改键", "Change"),
        "capturing" => ("请按下新的组合键…", "Press the new shortcut…"),
        "rebind_hint" => (
            "点「改键」后按下新的组合键（可带 Ctrl / Alt / Shift / Win）。",
            "Click Change, then press a new combination (Ctrl / Alt / Shift / Win).",
        ),
        "invalid_hotkey" => ("这个组合键不能用", "That shortcut can't be used"),
        "hotkey_taken" => (
            "组合键被其它程序占用，点「改键」换一个",
            "That shortcut is taken — click Change",
        ),
        "rebound" => ("快捷键已更新", "Shortcut updated"),
        "lang" => ("语言", "Language"),
        "lang_auto" => ("跟随系统", "System"),
        "lang_zh" => ("中文", "中文"),
        "line_display" => ("晾衣绳出现在", "Rope appears at"),
        "display_cursor" => ("跟随鼠标", "Follow cursor"),
        "display_top" => ("主屏顶部", "Top of screen"),
        "autostart" => ("开机自启动", "Launch at startup"),
        "reduced_motion" => ("减少动效", "Reduce motion"),
        "wind_gusts" => ("偶发阵风", "Occasional gust"),
        "gust_hint" => ("减少动效已开启", "Reduced motion is on"),
        "on" => ("已开启", "On"),
        "off" => ("已关闭", "Off"),
        "tray_hint" => (
            "托盘图标在系统通知区域，右键可显示绳子、打开设置或退出。",
            "Tray icon lives in the notification area; right-click for the menu.",
        ),
        "reduced_motion_desc" => (
            "关掉滚动时的横向摆动，只留卡片轻轻抬起；晕动敏感或想更省电时打开。",
            "No sideways sway while scrolling, only a slight lift.",
        ),
        "wind_gusts_desc" => (
            "滚动时偶尔来一次更大的摆动，更活泼；默认关闭，喜欢有风的感觉再开。",
            "Adds an occasional stronger sway while scrolling. Off by default.",
        ),
        "autostart_failed" => ("设置自启动失败", "Failed to change autostart"),
        "save_failed" => ("保存设置失败", "Failed to save settings"),
        _ => (key, key),
    };
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}
