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
        "quick_paste" => ("快捷粘贴", "Quick paste"),
        "quick_desc" => (
            "按热键复制并粘贴绳上对应的前九张卡片",
            "Copy and paste one of the first nine cards with its hotkey",
        ),
        "quick_uniform" => ("统一修饰键", "Same modifiers"),
        "quick_custom" => ("逐卡自定义", "Per card"),
        "quick_slot" => ("第 {n} 张", "Card {n}"),
        "quick_failed" => ("注册失败（可能被占用）", "Could not register (in use?)"),
        "quick_invalid" => (
            "组合键重复或无效，请使用 Ctrl、Alt、Shift 加一个键",
            "Use Ctrl, Alt or Shift with one key; duplicate bindings are not allowed",
        ),
        "quick_mode" => ("配置方式", "Binding mode"),
        "quick_mode_hint" => (
            "统一模式数字 1–9 固定；逐卡模式每张单独改键。",
            "Shared modifiers keep digits 1–9 fixed. Per-card mode sets each shortcut separately.",
        ),
        "quick_modifiers" => ("修饰键", "Modifiers"),
        "quick_modifiers_hint" => (
            "至少留一个修饰键；默认 Ctrl+Alt，避开浏览器占用的 Ctrl+1–9。",
            "Keep at least one modifier. Ctrl+Alt avoids the browser’s Ctrl+1–9 shortcuts.",
        ),
        "quick_pick" => ("改", "Edit"),
        "quick_hint" => (
            "点一格改键，按 Esc 取消；至少用一个 Ctrl / Alt / Shift。重复组合不会保存，小键盘数字单独计算。",
            "Click a slot to edit and press Esc to cancel. Use Ctrl, Alt or Shift. Duplicate shortcuts are rejected. Numpad digits are separate.",
        ),
        "multi" => ("多选", "Select"),
        "multi_expand" => ("展开 ▾", "Expand ▾"),
        "multi_collapse" => ("收起 ▴", "Fold ▴"),
        "multi_hidden" => ("{n} 张在其它筛选下", "{n} hidden by filters"),
        "merge_copy" => ("合并复制", "Merge & copy"),
        "merge_paste" => ("合并粘贴", "Merge & paste"),
        "merge_category" => ("为所选添加分类", "Add category"),
        "merge_delete" => ("删除所选", "Delete selected"),
        "merge_clear" => ("取消所有选中项", "Clear selection"),
        "merge_need_select" => ("先选几张卡片", "Select some cards first"),
        "merge_pasted" => ("已发送粘贴", "Paste shortcut sent"),
        "merge_copy_only" => ("无法粘贴，仅复制", "Could not paste; copied instead"),
        "merge_busy" => ("剪贴板操作繁忙，请重试", "Clipboard busy; try again"),
        "merge_copied" => ("已合并复制", "Merged and copied"),
        "top_card" => ("置顶", "Keep on top"),
        "top_image" => ("图片", "Image"),
        "untop" => ("取消置顶", "Remove from top"),
        "topped_count" => ("已置顶 {n}", "{n} on top"),
        "top_collapse" => ("收起", "Collapse"),
        "top_expand" => ("展开", "Expand"),
        "top_tip_expand" => ("展开所有置顶", "Expand all top cards"),
        "top_tip_collapse" => ("收起所有置顶", "Collapse all top cards"),
        "top_stack_title" => ("置顶 · {n} 张", "{n} on top"),
        "top_expand_all" => ("展开全部置顶", "Expand all"),
        "top_clear_all" => ("取消全部置顶", "Remove all"),
        "top_stack_more" => ("还有 {n} 张", "{n} more"),
        "copy_to_front" => ("复制后放到前排", "Move to front after copy"),
        "copy_to_front_desc" => (
            "再次复制历史卡片时，把它挪到置顶区之后。",
            "Move copied history cards just after the top group.",
        ),
        "copy_jump" => ("复制后跳到卡片", "Jump to the card after copy"),
        "copy_jump_desc" => (
            "复制后自动翻到卡片位置并高亮。",
            "Go to the card and highlight it after copying.",
        ),
        "copy_jump_need_prev" => ("需先开启上一项", "Turn on the row above first"),
        "nt_topped" => ("已置顶 {n} 张", "Pinned {n} to top"),
        "nt_untopped" => ("已取消置顶", "Removed from top"),
        "nt_top_all_off" => ("已取消 {n} 张置顶", "Removed {n} from top"),
        "nt_top_error" => ("未能保存置顶状态", "Could not save top status"),
        "nt_page" => ("通知与音效", "Notifications & sound"),
        "nt_enabled" => ("启用通知", "Enable notifications"),
        "nt_preferences" => ("通知偏好", "Notification preferences"),
        "nt_position" => ("显示位置", "Position"),
        "nt_duration" => ("显示时长", "Duration"),
        "nt_daily" => ("日常提示", "Daily tips"),
        "nt_feedback" => ("操作反馈", "Feedback"),
        "nt_startup" => ("启动提示", "Startup tip"),
        "nt_copy_preview" => ("复制内容预览", "Copied content preview"),
        "nt_status" => ("功能状态提示", "Feature status"),
        "nt_result" => ("操作结果提示", "Action results"),
        "nt_error" => ("警告与错误提示", "Warnings and errors"),
        "nt_sound" => ("音效", "Sound"),
        "nt_sound_startup" => ("启动音效", "Startup sound"),
        "nt_sound_copy" => ("复制音效", "Copy sound"),
        "nt_sound_paste" => ("粘贴音效", "Paste sound"),
        "nt_copy_volume" => ("复制音效音量", "Copy volume"),
        "nt_paste_volume" => ("粘贴音效音量", "Paste volume"),
        "nt_external" => ("加载外部音效", "External sounds"),
        "nt_folder" => ("音效目录", "Sound folder"),
        "nt_open_folder" => ("打开文件夹", "Open folder"),
        "nt_rescan" => ("重扫", "Rescan"),
        "nt_scanning" => ("正在扫描…", "Scanning…"),
        "nt_sound_count" => (
            "已找到 {n} 个音效文件，可在上方下拉选择",
            "Found {n} sounds; choose them above",
        ),
        "nt_peg" => ("木夹轻响", "Wooden clip"),
        "nt_paper" => ("纸页", "Paper"),
        "nt_none" => ("无", "None"),
        "nt_preview" => ("▶ 试听", "▶ Preview"),
        "nt_missing" => ("音效不可用，已静音", "Sound unavailable; muted"),
        "nt_on" => ("开", "On"),
        "nt_off" => ("关", "Off"),
        "nt_2s" => ("2 秒", "2 s"),
        "nt_3s" => ("3 秒", "3 s"),
        "nt_5s" => ("5 秒", "5 s"),
        "nt_until_close" => ("常驻", "Until closed"),
        "top-left" => ("左上", "Top left"),
        "top" => ("顶部", "Top"),
        "top-right" => ("右上", "Top right"),
        "left" => ("左侧", "Left"),
        "screen" => ("屏幕", "Screen"),
        "right" => ("右侧", "Right"),
        "bottom-left" => ("左下", "Bottom left"),
        "bottom" => ("底部", "Bottom"),
        "bottom-right" => ("右下", "Bottom right"),
        "nt_close" => ("关闭通知", "Close notification"),
        "nt_started" => ("ClipLine 已启动", "ClipLine is ready"),
        "nt_copied" => ("已复制 · 直接 Ctrl+V", "Copied · press Ctrl+V"),
        "nt_copied_files" => ("已复制 {n} 个文件", "Copied {n} files"),
        "nt_pinned" => ("已收藏 {n} 张", "Starred {n} clips"),
        "nt_unpinned" => ("已取消收藏", "Removed from favorites"),
        "nt_deleted" => ("已删除 {n} 张", "Deleted {n} clips"),
        "nt_invalid" => ("发现 {n} 张失效卡片", "Found {n} unavailable clips"),
        "nt_organized" => ("整理完成 · 移除 {n} 张", "Organized · removed {n} clips"),
        "nt_undo" => ("已撤销整理", "Organization undone"),
        "nt_cleaned" => (
            "清理完成 · 移除 {n} 张",
            "Cleanup complete · removed {n} clips",
        ),
        "nt_imported" => ("旧数据导入完成", "Legacy import complete"),
        "nt_import_error" => ("旧数据导入失败", "Legacy import failed"),
        "nt_hotkey_error" => (
            "快捷键未生效，请在设置里重新绑定",
            "Hotkey unavailable; rebind it in Settings",
        ),
        "nt_write_error" => (
            "卡片入库失败，仅保留在内存",
            "Clip could not be saved to disk",
        ),
        "nt_settings_error" => ("设置未保存", "Settings not saved"),
        "nt_image_error" => ("无法保存剪贴板图片", "Could not save clipboard image"),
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
            "This line shows today only. You can look further back:",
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
        "note_style_stub" => ("卡下票根", "Hanging stub"),
        "category_color_picker" => ("染色样卡", "Dye swatch"),
        "category_color_invalid" => (
            "请输入有效的 HEX、RGB 或 HSL 色值",
            "Enter a valid HEX, RGB or HSL color",
        ),
        "category_color_apply" => ("用此颜色", "Use color"),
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
        "sync_files_pending" => ("本机缺少文件", "Files missing locally"),
        "sync_card_menu" => ("数据同步", "Data sync"),
        "sync_send_selected" => ("发送选中的 {n} 条…", "Send {n} selected…"),
        "sync_row_offline" => ("离线", "Offline"),
        "sync_row_reconnecting" => ("重连中", "Reconnecting"),
        "sync_row_disconnected" => ("已断开", "Disconnected"),
        "sync_dav_unregistered" => ("未登记", "Not registered"),
        "sync_manage_devices" => ("管理同步设备…", "Manage sync devices…"),
        "sync_no_send_targets" => ("无可用设备 · 去设置", "No targets · See settings"),
        "sync_send_dav_unavailable" => ("发送到 WebDAV · 未接通", "Send to WebDAV · Unavailable"),
        "sync_card_sent" => ("对端已收到正文副本", "Card copies received"),
        "sync_card_send_failed" => ("未确认送达，可重试", "Delivery unconfirmed; retry"),
        "save_failed" => ("保存设置失败", "Failed to save settings"),

        // 数据管理页：概览、保留规则、旧版数据、数据操作、数据位置。
        "data" => ("数据管理", "Data"),
        "about" => ("关于", "About"),
        "data_overview" => ("数据概览", "Overview"),
        "data_overview_desc" => (
            "打开本页时算一次，不自动刷新；量目录时会吃一点 CPU。",
            "Counted once when the page opens. Measuring folders costs a little CPU.",
        ),
        "data_refresh" => ("刷新", "Refresh"),
        "data_counting" => ("统计中…", "Counting…"),
        "data_just_now" => ("刚刚更新", "Updated just now"),
        "comp_total" => ("剪切板条目构成", "Card breakdown"),
        "comp_pinned" => ("收藏", "Pinned"),
        "comp_categorized" => ("已分类", "Categorized"),
        "comp_reclaimable" => ("等待回收的数据", "Waiting to be reclaimed"),
        "comp_foot" => ("总计", "Total"),
        "comp_foot_unit" => ("条卡片", "cards"),
        "dist_kind" => ("条目类型分布", "By type"),
        "dist_source" => ("应用来源分布", "By source app"),
        "dist_source_top" => ("前 8", "Top 8"),
        "dist_source_off" => ("未采集来源", "Source not recorded"),
        "dist_category" => ("分类类型分布", "By category"),
        "dist_storage" => ("存储空间分布", "Disk usage"),
        "storage_db" => ("数据库", "Database"),
        "storage_wal" => ("WAL", "WAL"),
        "storage_images" => ("图片原图", "Original images"),
        "storage_thumbs" => ("缩略图", "Thumbnails"),
        "storage_other" => ("其它数据", "Other data"),
        "mem_board" => ("内存占用", "Memory"),
        "mem_workset" => ("进程工作集", "Working set"),
        "mem_private" => ("进程私用", "Private bytes"),
        "mem_cache" => ("图片解码缓存", "Image cache"),
        "mem_limit" => ("硬指标", "Budget"),
        "mem_limit_unit" => ("上限", "cap"),
        "retention_sec" => ("历史保留", "Retention"),
        "retention_note" => (
            "收藏的卡片不受这两条限制；改完要点一次「立即清理」才删。",
            "Pinned cards are exempt. Nothing is deleted until you press Clean now.",
        ),
        "retention_time" => ("保留时间", "Keep for"),
        "retention_time_desc" => (
            "超过这个时间的卡片会被清掉，收藏的永远留着。",
            "Cards older than this are removed; pinned ones stay.",
        ),
        "retention_limit" => ("保留上限", "Maximum cards"),
        "retention_limit_desc" => (
            "条数超了就按时间从旧到新删，收藏的不算在内。",
            "Oldest cards go first once over the cap; pinned ones don't count.",
        ),
        "retention_unlimited" => ("不限制", "Unlimited"),
        "retention_custom" => ("当前 {n} 条（非预设）", "Currently {n} (custom)"),
        "prune_now" => ("立即清理", "Clean now"),
        "prune_confirm" => ("确定清理", "Confirm"),
        "prune_never" => ("从不自动清理", "Never auto-cleans"),
        "prune_done" => ("已按新规则清理 {n} 条", "Removed {n} by the new rule"),
        "prune_none" => ("按新规则没有要清的卡片", "Nothing matches the new rule"),
        "legacy_sec" => ("旧版数据", "Old data"),
        "legacy_note" => (
            "导入只往新目录写，旧目录不动；重复的卡片会跳过。点「导入…」可以自己选一份 data.json。",
            "Import only writes to the new folder; duplicates are skipped. Import also lets you pick a data.json yourself.",
        ),
        "legacy_row" => ("从旧版 ClipLine 迁移", "Migrate from old ClipLine"),
        "legacy_found" => (
            "在 {path} 找到 {items} 条卡片、{images} 张图片",
            "Found {items} cards and {images} images in {path}",
        ),
        "legacy_none" => (
            "没找到旧版 ClipLine 的数据目录",
            "No old ClipLine data found",
        ),
        "legacy_picked" => (
            "已选 {path}（{items} 条卡片、{images} 张图片）；导入后原文件改名为 .bak",
            "Picked {path} ({items} cards, {images} images); it is renamed to .bak after import",
        ),
        "legacy_pick" => ("选择 data.json…", "Pick data.json…"),
        "legacy_pick_hint" => (
            "旧目录里也没有 data.json，可以点「导入…」自己选一份。",
            "Neither folder has a data.json; press Import to pick one yourself.",
        ),
        "legacy_rescan" => ("重新检测", "Rescan"),
        "legacy_import" => ("导入…", "Import…"),
        "legacy_import_picked" => ("导入这个文件", "Import this file"),
        "legacy_auto" => ("启动时自动检测", "Check at startup"),
        "legacy_auto_desc" => (
            "每次启动扫一遍旧版目录，找到就弹提示窗；关掉只留本行手动导入。",
            "Look for old data at every launch and open the import window; when off, import manually here.",
        ),
        "ops_sec" => ("数据操作", "Data actions"),
        "ops_note" => (
            "先后两步：先扫出到底有多少，再点一次才真删。",
            "Two steps: scan to see how much, then delete on a second press.",
        ),
        "sweep" => ("清理失效文件", "Clean broken files"),
        "sweep_desc" => (
            "源文件已经不在了的文件卡、文件坏了的图片卡，以及没人引用的图片与残留文件。",
            "File cards whose files are gone, image cards whose image is broken, plus unreferenced images and leftovers.",
        ),
        "sweep_scan" => ("扫描", "Scan"),
        "file_cleanup" => ("清理文件卡", "Remove file cards"),
        "file_cleanup_desc" => (
            "删除本机的文件和目录卡，以及可确认的旧文件同步缓存。不删除原文件、图片卡或云端数据。",
            "Remove local file and folder cards and identified legacy file caches. Keeps original files, image cards, and cloud data.",
        ),
        "file_cleanup_found" => (
            "{cards} 张文件卡 · {snapshots} 份快照 · {objects} 个分块目录 · 约 {bytes}",
            "{cards} file cards · {snapshots} snapshots · {objects} block folders · approx. {bytes}",
        ),
        "file_cleanup_confirm" => ("确认清理范围", "Confirm scope"),
        "file_cleanup_final" => ("永久清理", "Remove permanently"),
        "file_cleanup_working" => ("正在核对或清理…", "Checking or removing…"),
        "file_cleanup_done" => (
            "已删除 {cards} 张文件卡，释放 {bytes} 缓存",
            "Removed {cards} file cards and freed {bytes} of cache",
        ),
        "file_cleanup_partial" => (
            "部分缓存未能清理，请重新扫描",
            "Some cache could not be removed; scan again",
        ),
        "file_cleanup_busy_sync" => (
            "同步或维护正在运行，请稍后重试",
            "Sync or maintenance is running; try again later",
        ),
        "file_cleanup_changed" => (
            "清理范围已变化，未删除。请重新扫描",
            "Scope changed; nothing was removed. Scan again",
        ),
        "file_cleanup_db_error" => (
            "无法读取或更新数据库，未清理缓存",
            "Could not read or update the database; cache was not removed",
        ),
        "sweep_clean" => ("清理", "Clean"),
        "sweep_scanning" => ("统计中…", "Scanning…"),
        "sweep_found" => (
            "扫到 {cards} 张失效卡、{orphans} 个孤儿文件（{files} 个残留文件），可释放 {bytes}",
            "Found {cards} broken cards, {orphans} orphans ({files} leftovers), {bytes} reclaimable",
        ),
        "sweep_zero" => ("没有失效卡，也没有孤儿文件", "Nothing broken, no orphans"),
        "sweep_done" => (
            "已清理 {cards} 张失效卡、{rows} 个资源、{files} 个文件，释放 {bytes}",
            "Removed {cards} broken cards, {rows} assets, {files} files; {bytes} freed",
        ),
        "wipe" => ("清空所有剪切板历史数据", "Clear all clipboard history"),
        "wipe_desc" => (
            "删光所有卡片与图片文件；设置、分类、来源图标留着。",
            "Deletes every card and image file. Settings, categories and source icons stay.",
        ),
        "wipe_confirm" => ("确定清空?", "Confirm"),
        "wipe_never" => ("留着", "Keep"),
        "wipe_done" => (
            "已清空 {n} 条，释放 {bytes}",
            "Cleared {n} cards, {bytes} freed",
        ),
        "reset" => ("重置应用程序", "Reset the app"),
        "reset_desc" => (
            "设置、分类、历史全部回到初始状态；不留备份，不可回退。",
            "Settings, categories and history go back to defaults. No backup is kept.",
        ),
        "reset_confirm" => ("确定重置?", "Confirm"),
        "reset_final" => ("再点一次，确认重置", "Press again to reset"),
        "reset_hint" => (
            "不可回退：设置、分类、来源图标、历史都会清空，也不留备份文件。",
            "Irreversible: settings, categories, icons and history are wiped, and no backup file is kept.",
        ),
        "reset_done" => ("已重置，等同首次打开", "Reset — back to a first launch"),
        "location_sec" => ("数据位置", "Data location"),
        "location_note" => (
            "可以搬到别的盘或目录：只复制不移动，旧目录原样留着，重启后生效。",
            "You can move it elsewhere: files are copied, the old folder stays, and it applies after a restart.",
        ),
        "open_folder" => ("打开文件夹", "Open folder"),
        "move_dir" => ("迁移…", "Move…"),
        "move_confirm" => ("确定搬到这里?", "Move here?"),
        "move_never" => ("算了", "Cancel"),
        "move_running" => ("正在复制…", "Copying…"),
        "move_done" => (
            "已复制到 {path}（{bytes}），重启后生效",
            "Copied to {path} ({bytes}); applies after a restart",
        ),
        "restart_now" => ("现在重启", "Restart now"),
        "action_failed" => ("失败", "Failed"),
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
