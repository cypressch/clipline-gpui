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
        "folder" => ("文件夹", "Folder"),
        "dir_label" => ("目录", "Folder"),
        "copy_all" => ("全部复制", "Copy all"),
        "copy_first" => ("复制第一个", "Copy first"),
        "open_first" => ("打开第一个", "Open first"),
        "reveal" => ("在资源管理器中显示", "Show in Explorer"),
        "open_dir" => ("打开所在目录", "Open containing folder"),
        // 大图浮层右下角：应用内怎么看都是缩小版，想看原尺寸就交给系统看图器。
        "open_in_viewer" => ("用系统看图器打开", "Open in Photos"),
        "pics" => ("张", "pics"),
        "items" => ("项", "items"),
        "favorites" => ("收藏", "Favorites"),
        "tidy" => ("整理", "Tidy"),
        "undo" => ("撤销", "Undo"),
        "copy" => ("复制", "Copy"),
        "preview" => ("预览", "Preview"),
        // 无边框预览卡左上角的信息面板（七行）。
        "info_source" => ("来源", "Source"),
        "info_format" => ("格式", "Format"),
        "info_size" => ("大小", "Size"),
        "info_zoom" => ("缩放", "Zoom"),
        "info_name" => ("名称", "Name"),
        "info_time" => ("最近复制", "Copied"),
        "info_paste" => ("粘贴次数", "Pastes"),
        // 预览卡：缩放=适应窗口那一档的注解、操作提示、读不出图片时的占位文案。
        "fit_window" => ("适应窗口", "fit"),
        "preview_hint" => ("滚轮缩放 · Esc 关闭", "Scroll to zoom · Esc to close"),
        "cannot_preview" => ("无法预览这张图片", "Can't preview this image"),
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
        // 按日期的时间分段（稿 v4）：今日是底座，后三段是右侧时间札。
        "today" => ("今日", "Today"),
        "board_today" => ("当前卡片为 今日卡片", "Showing today's cards"),
        "board_range" => ("当前卡片为", "Showing"),
        "back_today" => ("回今日", "Back to today"),
        "tap_to_open" => ("点开看这", "Tap to open"),
        "opened_tap_close" => ("已展开 · 再点收起", "Open · tap to close"),
        "opened_tag" => ("已展开", "Open"),
        "items_unit" => ("条", "items"),
        "empty_today_title" => ("今天还没有复制过东西", "Nothing copied today yet"),
        "empty_today_hint" => (
            "这条绳上只挂今天的卡片，往前翻还可以看：",
            "This line shows today only. You can look further back:"
        ),
        "look_recent" => ("看三天内", "See last 3 days"),
        "within3" => ("三天内", "Last 3 days"),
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
        // 右键菜单新增：删备注 / 加到分类；分类弹窗里的「无分类」与「新建分类」。
        "delete_note" => ("删除备注", "Delete note"),
        "add_to_category" => ("添加到分类", "Add to category"),
        "no_category" => ("无分类", "No category"),
        "new_category" => ("新建分类", "New category"),
        "category_cleared" => ("已取消分类", "Category cleared"),
        "note_deleted" => ("备注已删除", "Note deleted"),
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
        // 图片入库压缩（档位只管新图，已有图靠重压按钮）。
        "compress_tier" => ("图片压缩", "Image compression"),
        "compress_tier_desc" => (
            "无损逐像素相同；高保真（q90）与更小（q80）会丢细节，不可逆。jpg 与超大图保持原样，档位只管新图。",
            "Lossless keeps every pixel; High (q90) and Smaller (q80) lose detail for good. JPEGs and very large images stay as they are. Applies to new images only.",
        ),
        "compress_lossless" => ("无损", "Lossless"),
        "compress_high" => ("高保真", "High"),
        "compress_small" => ("更小", "Smaller"),
        "repack" => ("重压已有图片", "Recompress stored images"),
        "repack_desc" => (
            "按当前档位重做存量图片（同档位已处理过的会跳过），失败的单张跳过、原图不动。",
            "Recompress stored images with the current setting. Images already done at this level are skipped; failures keep the original.",
        ),
        "repack_start" => ("开始重压", "Start"),
        "repack_cancel" => ("停", "Stop"),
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

/// 计数胶囊 / 页脚按钮上的短量词：只报数量，不再重复「文件夹」这类类型词
/// （类型已经由旁边的类型胶囊说了，写「文件夹 · 3 个文件夹」是同一行报两遍）。
pub fn count_pill(lang: Lang, n: usize, unit: &'static str) -> String {
    match (lang, unit) {
        (Lang::Zh, "pics") => format!("{n} 张"),
        (Lang::Zh, "items") => format!("{n} 个项目"),
        (Lang::Zh, _) => format!("{n} 个"),
        (Lang::En, "pics") => format!("{n} images"),
        (Lang::En, _) => format!("{n} items"),
    }
}

/// 「N 个文件 / N 个文件夹 / N 个项目」这类计数文案。
///
/// `unit` 只收三个值：`file` / `folder` / 其它一律当「项」。
/// 中文带量词「个」，英文直接复数（不带数量与单位的空格差异交给 format）。
pub fn count_label(lang: Lang, n: usize, unit: &'static str) -> String {
    let (zh, en) = match unit {
        "folder" => ("文件夹", "folders"),
        "file" => ("文件", "files"),
        "pics" => ("张", "images"),
        _ => ("项目", "items"),
    };
    match lang {
        // 图片用「张」，不能套「个」：中文说「3 张」不是「3 个张」。
        Lang::Zh if unit == "pics" => format!("{n} 张"),
        Lang::Zh => format!("{n} 个{zh}"),
        Lang::En => format!("{n} {en}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 计数文案：中文带「个」，英文复数；三种单位都要对。
    #[test]
    fn count_labels_read_naturally() {
        assert_eq!(count_label(Lang::Zh, 8, "file"), "8 个文件");
        assert_eq!(count_label(Lang::Zh, 3, "folder"), "3 个文件夹");
        assert_eq!(count_label(Lang::Zh, 6, "items"), "6 个项目");
        assert_eq!(count_label(Lang::En, 8, "file"), "8 files");
        assert_eq!(count_label(Lang::En, 3, "folder"), "3 folders");
        assert_eq!(count_label(Lang::En, 6, "items"), "6 items");
        assert_eq!(count_label(Lang::Zh, 3, "pics"), "3 张");
        assert_eq!(count_label(Lang::En, 3, "pics"), "3 images");
    }

    /// 胶囊口径只写量词：文件夹/文件「3 个」、混合「6 个项目」、图片「3 张」。
    #[test]
    fn count_pills_skip_the_type_word() {
        assert_eq!(count_pill(Lang::Zh, 3, "folder"), "3 个");
        assert_eq!(count_pill(Lang::Zh, 8, "file"), "8 个");
        assert_eq!(count_pill(Lang::Zh, 6, "items"), "6 个项目");
        assert_eq!(count_pill(Lang::Zh, 3, "pics"), "3 张");
        assert_eq!(count_pill(Lang::En, 3, "pics"), "3 images");
    }
}
