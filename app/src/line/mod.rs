//! 剪切板绳的静态版式（M1）：一根下垂的绳子 + 几张示例卡片。
//!
//! 这里只做“看得见的骨架”，数据先写死；后续 M2 再接入剪贴板真实数据。
//! 几何沿用现有实现：卡片 170×150，间距 18（ptch 188），绳子
//! ropeY = 36 + 4·sag·f(1−f)，sag = min(30, W×0.018)。

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::*;

pub(crate) mod cards;
pub(crate) mod category;
mod catpick;
mod dye;
pub(crate) mod clip;
pub(crate) mod fileicon;
mod fold;
mod jolt;
mod menu;
pub(crate) mod note;
mod overlays;
pub(crate) mod peekimg;
mod render;
mod top;
mod multi;
mod slide;
mod wind;

use cards::{card, item_missing, parse_hex_color, temp_text_file};
use clip::peg;
use menu::{CardMenu, MenuAction};
use wind::{slots_for, Wind};
use clip_core::scale::{self as card_scale, pitch};
mod scale;
mod search;
use fold::{range_of, range_of_at, Range};
use jolt::Jolt;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::shell::app_state;
use crate::clipboard;
use crate::shell::settings;
use crate::shell::theme::{Palette, ThemeId};
use crate::storage::timefmt;

/// 绳子与卡片的主视图。
pub struct LineView {
    frames: crate::motion::FrameClock,
    sync_badges: multi::SyncBadges,
    /// 当前主题调色板。
    palette: Palette,
    /// 本次按下是否落在卡片/按钮上；是的话不触发「点空白关闭」。
    swallow_blank: bool,
    /// 当前要展示的剪贴板记录（来自监听线程）。
    items: Vec<clip_core::model::ClipItem>,
    /// 刚刚复制成功的卡片 id 与起始时刻：卡片正中那块「已复制」纸片的动效按它算进度。
    copied: HashMap<u64, Instant>,
    /// 单击复制先挂在这里，等一个双击间隔再真的写剪贴板。
    /// 双击的第一下也是一次单击，不等就变成「想编辑却把内容复制走」。
    pending_copy: HashMap<u64, Instant>,
    /// 悬停中的卡片 id，用于显示四角操作。
    hovered: Option<u64>,
    /// 点击四角按钮时置位，避免同一次点击也触发卡片复制。
    skip_card_click: bool,
    /// 按下起点：文件/图片卡按下后移动超过阈值即拖出（卡片 id + 按下坐标）。
    drag_origin: Option<(u64, Point<Pixels>)>,
    /// 本次手势已触发拖出，松手后不再当作点击复制。
    dragged: bool,
    /// 类型筛选；None 表示全部。
    filter: Option<clip_core::model::Kind>,
    /// 图片路径代数（`clipboard::asset_epoch`）：重压换过文件就跟着重解路径。
    asset_epoch: u64,
    /// 全文搜索命中的卡片 id（库里全文扫出来的；None = 还没算出来，先在摘要上过滤）。
    search_hits: Option<std::collections::HashSet<u64>>,
    search_deep: HashMap<u64, Option<String>>,
    hit_focus: Option<(u64, usize)>,
    hit_step: i32,
    clear_search_pending: bool,
    note_hovered: Option<u64>,
    /// 搜索代数：每次输入自增，晚到的旧结果丢掉，避免回滚成上个关键字的命中。
    search_epoch: u64,
    /// 打开编辑器时的原文（全文），用于「未保存」判断。
    editing_original: String,
    /// 只看收藏。
    favorites_only: bool,
    /// 搜索框状态与当前查询词。
    search: Entity<InputState>,
    query: String,
    /// 搜索框订阅句柄。
    _search_sub: Subscription,
    /// 当前页码（0 起）。
    page: usize,
    /// 平滑滚动的当前位移（逻辑像素）。
    scroll_offset: f32,
    /// 平滑滚动的目标位移。
    scroll_target: f32,
    /// 是否正在做滚动动画。
    scroll_animating: bool,
    /// 动画起点（用于按时间插值，帧率无关）。
    scroll_anim_start: Option<std::time::Instant>,
    /// 边界阴影的起点：翻页一开始置为当前时刻，之后按 `edge_shade(已过秒数)` 拉浓再退回去。
    /// 稿子的可选项「边界阴影随滚动变浓」—— 静止时一条都不画，只有滚动那一小会儿才有。
    scroll_shade_at: Option<std::time::Instant>,
    /// 动画起点位移。
    scroll_from: f32,
    /// 动画目标位移。
    scroll_to: f32,
    /// 动画时长（秒）。
    scroll_duration: f32,
    /// 滚轮累计量：触控板小步长先攒够一格再翻页。
    scroll_accum: f32,
    /// 每页卡片数（渲染时按窗口宽度计算）。
    page_size: usize,
    layout_scale: u8,
    /// 正在预览的卡片 id。
    preview: Option<u64>,
    /// 无边框大图（已下线）：图片卡改成独立预览窗，见 `preview/mod.rs`。
    /// 预览/大图用的图片缓存：按显示尺寸解码，有预算、关掉就扔（见 `peekimg.rs`）。
    images: peekimg::ImageCache,
    /// 预览浮层在窗口内的范围，用于判断点击是否落在预览卡片内。
    preview_bounds: Option<Bounds<Pixels>>,
    /// 预览打开动画的起点（落回绳上 + 淡入）。
    preview_at: Option<Instant>,
    /// 正在淡出的预览（id + 起点）：关闭也要有 140ms 的收尾。
    preview_closing: Option<(u64, Instant)>,
    /// 右键菜单状态（目标卡片、位置、开合计时）。
    menu: Option<CardMenu>,
    /// 右键菜单的命中范围，用来判断这次点击是不是点在菜单里。
    menu_bounds: Option<Bounds<Pixels>>,
    sync_targets: Vec<crate::storage::sync_lan_service::Peer>,
    sync_scroll: ScrollHandle,
    sync_menu_activity: Option<menu::SyncMenuActivity>,
    sync_menu_dav_registered: bool,
    /// 正在编辑的卡片 id（双击文字卡进入）。
    editing: Option<u64>,
    /// 编辑浮层的多行输入状态。
    editor: Entity<TextareaState>,
    /// 整理后的撤销提示：整理前快照 + 起始时刻 + 删除条数（几秒后自动消失）。
    undo_toast: Option<(Vec<clip_core::model::ClipItem>, Instant, usize)>,
    /// 编辑浮层范围，与稿纸同尺寸（640×300）。
    editor_bounds: Option<Bounds<Pixels>>,
    /// 编辑浮层的打开动画起点（落 8px / 120ms + 90ms 淡入）。
    editor_at: Option<Instant>,
    /// 编辑浮层的关闭动画起点（上抬 6px / 90ms，走完才真正清掉 editing）。
    editor_closing: Option<Instant>,
    /// 保存成功反馈起点（「已保存 ✓」600ms 后回灰，纸面上扬 2px / 60ms）。
    editor_saved: Option<Instant>,
    /// 第一次按 Esc 的「再按一次丢弃修改」提示起点（3 秒后复原）。
    editor_esc_warn: Option<Instant>,
    /// 编辑器事件订阅：Ctrl+Enter 保存、输入变化时刷新字数与按钮态。
    _editor_sub: Subscription,
    /// 按日期时选中的那一段（四段互斥单选，默认今日）。互斥由结构保证，不是靠遍历清空集合。
    selected_date: Range,
    /// 切段时间戳：牌子上抬一下、新那排落绳、绳结横移都按它算进度。
    date_switch_at: Option<Instant>,
    /// 绳结上一次的水平位置（张数变了才横移 140ms；切换选中项不动）。
    knot_x: f32,
    /// 绳结横移的起点（上一帧画在的位置）。
    knot_from_x: f32,
    /// 绳结从上一个位置开始横移的时刻。
    knot_move_at: Option<Instant>,
    /// 是否显示右侧的折叠卡片（「按日期」按钮控制）。
    date_fold: bool,
    /// 全部分类（按 sort_order）与每个分类的卡片数。
    categories: Vec<clip_core::model::Category>,
    /// 分类 id → 卡片数。
    category_counts: HashMap<i64, i64>,
    /// 当前按哪个分类筛选（None = 不按分类筛）。
    category_filter: Option<i64>,
    /// 分类胶囊是否折成「●●● +N」……已不再折叠（改成 80% 窗宽内横向滚动）。
    /// 分类管理面板是否打开。
    cat_manager: bool,
    /// 分类管理面板的命中范围（点外面关）。
    cat_manager_bounds: Option<Bounds<Pixels>>,
    /// 「添加到分类」弹窗（右键菜单的下一层）：目标卡片 / 位置 / 打开时刻。
    cat_pick: Option<catpick::CatPick>,
    /// 弹窗的命中范围（Esc 与点外关闭都按它判）。
    cat_pick_bounds: Option<Bounds<Pixels>>,
    /// 管理面板里正在编辑的分类 id（None = 新建）。
    cat_editing: Option<i64>,
    /// 管理面板里当前选中的颜色（#RRGGBB 整数）。
    cat_color: i64,
    /// 分类名输入框。
    cat_name: Entity<InputState>,
    cat_scroll: ScrollHandle,
    dye_input: Entity<InputState>,
    _dye_sub: Subscription,
    dye_drag: Option<dye::DyeArea>,
    dye_hsv: (f32, f32, f32),
    /// 管理面板里拖拽排序的进度（被拖的行、目标行、是否真拖起来了）。
    cat_row_drag: Option<category::CatRowDrag>,
    /// 底栏胶囊拖拽排序的进度（被拖的胶囊）。
    pill_drag: Option<category::PillDrag>,
    /// 光标当前悬停在哪颗分类胶囊上：胶囊拖拽的按下判定与落点都靠它（不靠坐标计算）。
    hovered_pill: Option<i64>,
    /// 拖过胶囊之后那一下松手不能再被当成「点胶囊筛选」。
    skip_pill_click: bool,
    /// 拖过管理面板里的一行之后，那一下松手不能再被当成「选中这一行」。
    skip_row_click: bool,
    /// 自定义取色面板是否展开。
    cat_picker: bool,
    /// 管理面板里的一行错误提示（重名 / 空名）。
    cat_status: Option<String>,
    /// 归类成功后的短提示（「已归到 分类名」），1.2s 散。
    cat_toast: Option<(String, Instant)>,
    /// 可见卡片在窗口里的范围（备注弹窗贴着被点的那张卡下方弹，靠它定位）。
    card_bounds: HashMap<u64, Bounds<Pixels>>,
    /// 右键按下后挂起的场景：点按（<250ms 且没动）弹菜单，长按或厨出去就是拖拽归类。
    /// 按下时记下这张卡的起点，位松手时靠 `moved` 分流。
    /// 拖拽起始动效的起点：光环扩散 + 提示淡入，走完自动置 None。
    drag_anim: Option<Instant>,
    /// 备注弹窗：目标卡片、打开/关闭/保存起点、命中范围、原文。
    note_target: Option<u64>,
    note_bounds: Option<Bounds<Pixels>>,
    note_closing: Option<Instant>,
    note_saved: Option<Instant>,
    note_original: String,
    /// 备注输入框：单行（备注条 34 高就是输入框本体，不做多行弹窗）。
    note_editor: Entity<InputState>,
    /// 备注输入框订阅（Ctrl+Enter 保存、输入变化刷新按钮态）。
    _note_sub: Subscription,
    /// 右键长按拖卡归类：目标卡片、按下时刻、按下位置、当前位置、是否已进入拖拽。
    cat_drag_card: Option<(u64, Instant, Point<Pixels>, Point<Pixels>, bool)>,
    /// 拖拽时高亮到哪颗分类胶囊（分类 id）。
    cat_drop_target: Option<i64>,
    /// 多选选中的卡片 id。
    selected: HashSet<u64>,
    multi: bool,
    multi_expanded: bool,
    selection_anchor: Option<u64>,
    visible_ids: Vec<u64>,
    batch_category: Option<Vec<u64>>,
    /// 当前行数（日期头 + 卡片），分页按它算总页数。
    rows_total: usize,
    layout_slots: usize,
    top_collapsed: bool,
    top_transition: Option<Instant>,
    toolbar_slide: Option<slide::Slide>,
    toolbar_top_count: usize,
    card_slides: HashMap<u64, slide::CardSlides>,
    jump_pending: Option<u64>,
    top_flash: Option<(u64, Instant, bool)>,
    /// 新卡片落绳动画：卡片 id 与起始时刻。
    drop_in: Option<(u64, Instant)>,
    /// 上一帧最前面一条的 id，用来发现「有新卡片到了」。
    front_id: Option<u64>,
    /// 平滑滚动时的风动状态（每卡位移 + 抬起量）。
    wind: Wind,
    /// 风动槽位锚点：本次翻页屏幕扫过的第一张卡的绝对序号。
    /// 渲染按 `index - 锚点` 取槽位，不对绝对序号取——否则第二页起序号超过槽位容量，卡片恒为零。
    wind_anchor: usize,
    /// 反馈动效（换一批 / 改一张之后的晃动）：与风动分开存，各写各的那份位移。
    jolt: Jolt,
    /// 复制飞回动画。
    fly: Option<FlyGhost>,
    /// 每张卡片中心的窗口坐标，复制飞回时当起点。
    card_centers: HashMap<u64, Point<Pixels>>,
    /// 搜索框是否聚焦（空格预览要避让输入）。
    search_focused: bool,
    /// 是否已经做过一次「清掉默认焦点」。
    blurred_once: bool,
    /// 胶囊条横向偏移（px，0 = 最左）：分类装不下时用两端箭头翻页。
    pill_dx: f32,
    /// 胶囊条能偏移的上限（内容宽 − 80% 窗宽，渲染时算）。
    pill_max_dx: f32,
    /// 全局状态订阅：设置窗口切换主题时收到通知并重绘。
    _sub: Subscription,
}

/// 胶囊条的横向偏移夹到 [0, max]（max 为 0 或负数时就是 0）。
fn pill_dx_clamped(dx: f32, max: f32) -> f32 {
    dx.clamp(0., max.max(0.))
}

/// 胶囊条的实测结果（prepaint 时记录）：(最左胶囊左边, 最右可见胶囊右边, 画出来的个数)。
/// 被裁掉不画的胶囊拿不到 bounds，所以只能量到「看得见的那一段」——翻页按段宽推算。
/// 搜索框在窗口内的范围（prepaint 时记录，根层按下时判断是否点在搜索框里）。
static SEARCH_BOUNDS: std::sync::Mutex<Option<(f32, f32, f32, f32)>> =
    std::sync::Mutex::new(None);

/// 复制飞回动画：从卡片中心飞向鼠标落点，随后淡出。
#[derive(Clone, Copy)]
struct FlyGhost {
    /// 起点（卡片中心）。
    from: Point<Pixels>,
    /// 终点（鼠标位置）。
    to: Point<Pixels>,
    /// 动画开始时刻。
    start: Instant,
}

impl LineView {
    /// 按主题创建视图。
    pub fn new(theme: ThemeId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 订阅全局设置：主题变化时刷新调色板。
        cx.observe_global::<crate::shell::update::Badge>(|_, cx| cx.notify()).detach();
        let sub = cx.observe_global::<app_state::AppState>(|this, cx| {
            let state = app_state::read(cx);
            this.palette = crate::shell::theme::palette_with_accent(state.theme, &state.settings.accent);
            this.refresh_sync_badges(cx);
            cx.notify();
        });
        let items = clipboard::store().lock().unwrap().clone();
        // 记住最前面一条，后续发现变化时触发落绳动画。
        let front_id = items.iter().find(|item| item.topped_at.is_none()).map(|item| item.id);
        // 搜索框：输入即过滤。
        // 搜索框占位文案跟随语言设置。
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::shell::i18n::t(lang, "search"))
        });
        // 双击编辑用的多行输入框。
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        // 编辑器事件：Ctrl+Enter 保存；每次输入变化都要刷新字数与「保存」按钮态。
        let editor_sub = cx.subscribe_in(&editor, window, |this, _state, event, _window, cx| {
            match event {
                InputEvent::PressEnter { secondary: true, .. } => this.save_edit(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        let search_sub = cx.subscribe_in(&search, window, |this, state, event, _window, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = state.read(cx).value().to_string();
                this.reset_search_results();
                // 全文搜索：先按摘要即时过滤，120ms 内没有新的输入再到库里扫全文。
                let epoch = this.search_epoch;
                let needle = this.query.trim().to_string();
                if !needle.is_empty() {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(120))
                            .await;
                        // 全表扫正文放到后台线程，别卡住这一帧。
                        let hits = cx
                            .background_executor()
                            .spawn(async move { clipboard::search_ids(&needle) })
                            .await;
                        let set: std::collections::HashSet<u64> = hits.into_iter().collect();
                        let _ = this.update(cx, |view, cx| {
                            if view.search_epoch == epoch {
                                view.search_hits = Some(set);
                                view.page = 0;
                                view.scroll_offset = 0.0;
                                view.scroll_target = 0.0;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                cx.notify();
            } else if matches!(event, InputEvent::Focus) {
                this.search_focused = true;
                crate::platform::esc_hook::set_search_focused(true);
                cx.notify();
            } else if matches!(event, InputEvent::Blur) {
                this.search_focused = false;
                crate::platform::esc_hook::set_search_focused(false);
                cx.notify();
            }
        });
        // 分类：启动读一次，之后增删改都重读（量小，几十行）。
        let categories = clipboard::categories();
        let mut category_counts = clipboard::category_counts();
        category_counts.retain(|id, _| categories.iter().any(|cat| cat.id == *id));
        // 分类名输入框（管理面板里新建/改名共用）。
        let cat_name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::shell::i18n::t(lang, "category_name_hint"))
        });
        let dye_input = cx.new(|cx| InputState::new(window, cx).placeholder("#C0553B"));
        let dye_sub = cx.subscribe_in(&dye_input, window, |this, _, event, window, cx| {
            if this.cat_picker {
                match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.apply_dye(window, cx),
                    _ => {}
                }
            }
        });
        // 备注输入框：单行（Enter 保存、Esc 关、改动即回显）。
        let note_editor = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::shell::i18n::t(lang, "note_placeholder"))
        });
        let note_sub = cx.subscribe_in(&note_editor, window, |this, _state, event, _window, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.save_note(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        // 定时把监听线程的列表同步到界面（300ms 一次，变化才重绘）。
        cx.spawn(async move |this, cx| {
            // 菜单打开时把轮询加快到 30ms：钩子只能把按键存下来，
            // 得靠这一拍 notify 才能把按键送进 render 去执行（否则菜单静止时根本不画帧）。
            let mut wait_ms: u64 = 300;
            let mut zoom_delta = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(wait_ms))
                    .await;
                // 托盘菜单的「设置」不能在托盘线程开 GPUI 窗口，交给界面线程处理。
                if crate::platform::tray::take_action() == Some(crate::platform::tray::TrayAction::OpenSettings) {
                    let _ = this.update(cx, |_view, cx| {
                        crate::shell::settings::open(cx);
                    });
                }
                // Esc：按图层从最上层关闭（预览弹窗 → 编辑浮层 → 多选 → 收起绳子）。
                if crate::platform::esc_hook::take_escape() {
                    let _ = this.update(cx, |view, cx| {
                        // 分类管理面板在最上层（画在菜单/预览之后）：先关它。
                        if view.cat_picker {
                            view.close_dye(cx);
                        } else if view.cat_manager {
                            view.close_cat_manager(cx);
                        } else if view.cat_pick.is_some() {
                            // 再下一层是「添加到分类」弹窗。
                            view.close_cat_pick(cx);
                        } else if crate::preview::is_open() {
                            // 无边框预览卡是独立窗口，比菜单/纸卡都上：先关它。
                            crate::preview::close();
                        } else if view.menu.is_some() {
                            if !view.close_sync_menu(cx) {
                                view.close_menu(cx);
                            }
                        } else if view.note_target.is_some() {
                            // 备注输入条开着：Esc 只收输入条，不能把整根绳子收起来
                            // （用户 2026-11-26：按 Esc 把晾衣绳关了）。
                            view.close_note(cx);
                        } else if view.preview.is_some() {
                            view.close_preview(cx);
                        } else if view.editing.is_some() {
                            if view.editor_dirty(cx) && view.editor_esc_warn.is_none() {
                                view.editor_esc_warn = Some(Instant::now());
                                // 3 秒后提示自动复原（期间用户继续改东西也不影响）。
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_secs(3))
                                        .await;
                                    let _ = this.update(cx, |view, cx| {
                                        if view.editor_esc_warn.is_some() {
                                            view.editor_esc_warn = None;
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            } else {
                                view.close_editor(cx);
                            }
                        } else if view.search_focused || !view.query.is_empty() || !view.search.read(cx).value().is_empty() {
                            view.clear_search_pending = true;
                        } else if !view.selected.is_empty() {
                            view.selected.clear();
                            view.selection_anchor = None;
                        } else if view.multi {
                            view.multi = false;
                        } else {
                            crate::platform::esc_hook::hide_rope();
                        }
                        cx.notify();
                    });
                }
                zoom_delta += crate::platform::global_click::take_card_wheel();
                let steps = zoom_delta / 120;
                zoom_delta %= 120;
                if steps != 0 {
                    let _ = this.update(cx, |_, cx| {
                        let previous = card_scale::percent();
                        let value = (i32::from(previous) + steps).clamp(i32::from(card_scale::MIN), i32::from(card_scale::MAX)) as u8;
                        if value != previous {
                            let settings = app_state::update(cx, |settings| settings.card_scale = value);
                            let _ = clip_store::settings::save_settings(&settings);
                        }
                    });
                }
                let hit_step = crate::platform::esc_hook::take_hit_steps();
                if hit_step != 0 {
                    let _ = this.update(cx, |view, cx| {
                        view.hit_step = hit_step;
                        cx.notify();
                    });
                }
                // 空格预览：钩子线程置位，这里打开/关闭预览弹窗。
                if crate::platform::esc_hook::take_space_preview() {
                    let _ = this.update(cx, |view, cx| {
                        if view.search_focused {
                            view.search_focused = false;
                            crate::platform::esc_hook::set_search_focused(false);
                        }
                        if view.preview.is_some() {
                            view.close_preview(cx);
                        } else if let Some(id) = view
                            .hovered
                            .or_else(|| view.items.first().map(|item| item.id))
                        {
                            view.open_preview(id, cx);
                        }
                        cx.notify();
                    });
                }
                // OLE 拖拽是模态循环，期间任何实体更新都会互锁，直接跳过这一拍。
                if crate::platform::drag_out::is_dragging() {
                    continue;
                }
                let updated = this.update(cx, |view, cx| {
                    view.refresh_sync_badges(cx);
                    view.refresh_sync_menu(cx);
                    let snapshot = clipboard::store().lock().unwrap().clone();
                    // 图片卡正文恒空、指纹恒同，换过落盘文件只能靠代数发现。
                    let epoch = clipboard::asset_epoch();
                    let changed = snapshot.len() != view.items.len()
                        || epoch != view.asset_epoch
                        || snapshot.iter().zip(&view.items).any(|(a, b)|
                            (a.id, a.content_hash, a.topped_at, a.ts, a.sync_conflict, a.dav_synced)
                                != (b.id, b.content_hash, b.topped_at, b.ts, b.sync_conflict, b.dav_synced)
                                || a.image_path != b.image_path || a.thumb_path != b.thumb_path
                                || a.files != b.files || a.pending_files != b.pending_files);
                    view.asset_epoch = epoch;
                    if changed {
                        // 最前面换了 id 说明来了新卡片，触发落绳动画。
                        let front = snapshot.iter().find(|item| item.topped_at.is_none()).map(|item| item.id);
                        if front != view.front_id {
                            if let Some(id) = front {
                                view.drop_in = Some((id, std::time::Instant::now()));
                            }
                            view.front_id = front;
                        }
                        if !view.selected.is_empty() {
                            view.selected.retain(|id| snapshot.iter().any(|item| item.id == *id));
                        }
                        view.items = snapshot;
                        cx.notify();
                    }
                    // 菜单按键已到、还没被 render 取走：催一帧；
                    // 同时把下一拍的间隔调好（菜单开着用短拍，平时还是 300ms）。
                    if crate::platform::esc_hook::menu_key_pending() {
                        cx.notify();
                    }
                    wait_ms = if view.menu.is_some() || view.search_focused || !view.query.is_empty() { 30 } else { 300 };
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            frames: Default::default(),
            sync_badges: multi::SyncBadges::current(cx),
            palette: crate::shell::theme::palette_with_accent(
                theme,
                &app_state::read(cx).settings.accent,
            ),
            swallow_blank: false,
            search_focused: false,
            blurred_once: false,
            pill_dx: 0.,
            pill_max_dx: 0.,
            items,
            copied: HashMap::new(),
            pending_copy: HashMap::new(),
            hovered: None,
            skip_card_click: false,
            drag_origin: None,
            dragged: false,
            filter: None,
            search_hits: None,
            search_deep: HashMap::new(),
            hit_focus: None,
            hit_step: 0,
            clear_search_pending: false,
            note_hovered: None,
            search_epoch: 0,
            asset_epoch: clipboard::asset_epoch(),
            editing_original: String::new(),
            favorites_only: false,
            search,
            query: String::new(),
            _search_sub: search_sub,
            page: 0,
            scroll_offset: 0.0,
            scroll_target: 0.0,
            scroll_animating: false,
            scroll_anim_start: None,
            scroll_shade_at: None,
            scroll_from: 0.0,
            scroll_to: 0.0,
            scroll_duration: 0.22,
            scroll_accum: 0.0,
            page_size: 8,
            layout_scale: card_scale::percent(),
            preview: None,
            images: peekimg::ImageCache::new(clip_store::IMAGE_CACHE_BUDGET),
            preview_bounds: None,
            preview_at: None,
            preview_closing: None,
            menu: None,
            menu_bounds: None,
            sync_targets: Vec::new(),
            sync_scroll: ScrollHandle::new(),
            sync_menu_activity: None,
            sync_menu_dav_registered: false,
            editing: None,
            editor,
            editor_at: None,
            editor_closing: None,
            editor_saved: None,
            editor_esc_warn: None,
            _editor_sub: editor_sub,
            undo_toast: None,
            editor_bounds: None,
            selected_date: Range::Today,
            date_switch_at: None,
            knot_x: 0.0,
            knot_from_x: 0.0,
            knot_move_at: None,
            date_fold: false,
            categories,
            category_counts,
            category_filter: None,
            cat_manager: false,
            cat_manager_bounds: None,
            cat_pick: None,
            cat_pick_bounds: None,
            cat_editing: None,
            cat_color: crate::line::category::DEFAULT_CATEGORY_COLOR,
            cat_name,
            cat_scroll: ScrollHandle::new(),
            dye_input,
            _dye_sub: dye_sub,
            dye_drag: None,
            dye_hsv: (0., 0., 0.),
            cat_row_drag: None,
            pill_drag: None,
            hovered_pill: None,
            skip_pill_click: false,
            skip_row_click: false,
            cat_picker: false,
            cat_status: None,
            cat_toast: None,
            card_bounds: HashMap::new(),
            drag_anim: None,
            note_target: None,
            note_bounds: None,
            note_closing: None,
            note_saved: None,
            note_original: String::new(),
            note_editor,
            _note_sub: note_sub,
            cat_drag_card: None,
            cat_drop_target: None,
            selected: HashSet::new(),
            multi: false,
            multi_expanded: false,
            selection_anchor: None,
            visible_ids: Vec::new(),
            batch_category: None,
            rows_total: 0,
            layout_slots: 0,
            top_collapsed: app_state::read(cx).settings.top_collapsed,
            top_transition: None,
            toolbar_slide: None,
            toolbar_top_count: 0,
            card_slides: HashMap::new(),
            jump_pending: None,
            top_flash: None,
            drop_in: None,
            front_id,
            wind: Wind::new(12),
            wind_anchor: 0,
            jolt: Jolt::new(20),
            fly: None,
            card_centers: HashMap::new(),
            _sub: sub,
        }
    }

    /// 翻页：平滑模式走动画，翻页模式直接跳。
    fn turn_page(&mut self, step: i32, smooth: bool, cx: &mut Context<Self>) {
        let page_size = self.page_size.max(1);
        let pages = ((self.layout_slots.max(1) + page_size - 1) / page_size).max(1) as i32;
        let page = (self.page as i32 + step).clamp(0, pages - 1) as usize;
        if page == self.page {
            return;
        }
        self.page = page;
        self.scroll_target = (page * page_size) as f32 * pitch();
        if smooth {
            // 时间驱动的缓动：按真实时间插值，掉帧也不会变慢。
            self.scroll_from = self.scroll_offset;
            self.scroll_to = self.scroll_target;
            self.scroll_anim_start = Some(std::time::Instant::now());
            self.scroll_duration = 0.22;
            self.scroll_animating = true;
            // 边界阴影开始拉浓；直跳（不顺滑）不算滚动，所以只在 smooth 这一支置位。
            self.scroll_shade_at = Some(std::time::Instant::now());
            // 起风：阵风是不是这一次有，看设置开关 + 页号播种。
            // 槽位锚点取两个端点里更靠前的那张卡：下滚时旧页在前，上滚时新页在前。
            let anchor_from = (self.scroll_from.min(self.scroll_to) / pitch()).floor().max(0.0) as usize;
            self.wind_anchor = anchor_from.saturating_sub(1);
            let prefs = app_state::read(cx).settings.clone();
            let slots = slots_for(page_size);
            self.wind
                .begin(page, slots, prefs.wind_gusts, prefs.reduced_motion);
        } else {
            self.scroll_offset = self.scroll_target;
            self.scroll_animating = false;
            self.wind.stop();
        }
        cx.notify();
    }

    /// 推进一帧滚动动画：按经过时间做 ease-out 插值，完成即停。
    fn advance_scroll(&mut self) {
        let Some(start) = self.scroll_anim_start else {
            self.scroll_animating = false;
            return;
        };
        let progress =
            (start.elapsed().as_secs_f32() / self.scroll_duration.max(0.001)).clamp(0.0, 1.0);
        // ease-out cubic：起步快、收尾稳。
        let eased = 1.0 - (1.0 - progress).powi(3);
        self.scroll_offset = self.scroll_from + (self.scroll_to - self.scroll_from) * eased;
        if progress >= 1.0 {
            self.scroll_offset = self.scroll_to;
        }
        // 风动与滚动同步推进：滚动到位后还要跑完收尾波，期间继续约下一帧。
        // 槽位覆盖本次翻页会扫过的整两屏卡片，所以翻到哪一页都有风。
        let visible = self.page_size.max(1);
        let slots = slots_for(visible);
        let moving = self
            .wind
            .advance(start.elapsed().as_secs_f32(), self.scroll_duration, slots, visible, true);
        if progress >= 1.0 && !moving {
            self.scroll_animating = false;
            self.scroll_anim_start = None;
        }
    }

    /// A·「拨一下绳」：筛选变化后整排抖一次（类型胶囊 / 分类胶囊 / 再点一次取消）。
    ///
    /// 空列表没有可动的对象，直接不播；风动也写横移，起手前必须先把它归零。
    pub(super) fn start_row_jolt(&mut self, cx: &mut Context<Self>) {
        if self.visible_card_count() == 0 {
            return;
        }
        self.wind.stop();
        let reduced = app_state::read(cx).settings.reduced_motion;
        self.jolt.begin_row(reduced, slots_for(self.page_size.max(1)));
        cx.notify();
    }

    /// B·「捏一下」：稿纸里保存成功后，只让被改的那张卡抖一下。
    pub(super) fn start_single_jolt(&mut self, id: u64, cx: &mut Context<Self>) {
        let reduced = app_state::read(cx).settings.reduced_motion;
        self.jolt.begin_single(id, reduced);
        cx.notify();
    }

    /// 反馈动效收尾：返回是否还需要继续画帧（false 时已清零，渲染层不再预约下一帧）。
    pub(super) fn settle_jolt(&mut self) -> bool {
        self.jolt.settle()
    }

    /// 一条卡片是否通过当前的类型筛选 / 搜索 / 分类筛选（不含日期折叠）。
    ///
    /// 渲染与「空列表不播动效」的判断共用这一个口径，避免两处筛选条件写歪。
    pub(super) fn card_passes_filters(&self, item: &clip_core::model::ClipItem) -> bool {
        matches_filter(item, self.filter, self.favorites_only)
            && self.query_matches(item)
            && self
                .category_filter
                .map(|id| item.category_id == Some(id))
                .unwrap_or(true)
    }

    /// 当前真正会摆到绳上的卡片数（按日期时只剩选中的那一段）。
    fn visible_card_count(&self) -> usize {
        let selected = self.selected_date;
        let date_fold = self.date_fold;
        self.items
            .iter()
            .filter(|item| {
                self.card_passes_filters(item) && (!date_fold || item.topped_at.is_some() || range_of(item.ts) == selected)
            })
            .count()
    }

    /// 切一段时间：四段互斥，只换 `selected_date` 一个值。
    ///
    /// 再点已选中的那段 = 回今日（稿子的口径：「已展开 · 再点收起」）。
    fn select_date(&mut self, range: Range) {
        let next = if self.selected_date == range {
            Range::Today
        } else {
            range
        };
        if next == self.selected_date {
            return;
        }
        self.selected_date = next;
        // 切段的动效全按这个时刻算进度：牌子抬 2px / 新那排落绳 / 札抬落。
        self.date_switch_at = Some(Instant::now());
        // 换的是内容，滚动位移回到第一页，否则新那段会从中间开始显示。
        self.page = 0;
        self.scroll_target = 0.0;
        self.scroll_offset = 0.0;
        self.scroll_animating = false;
        self.scroll_anim_start = None;
    }

    /// 打开预览：图片卡直接开无边框预览窗（独立窗，可缩放），其它类型回纸卡浮层。
    fn open_preview(&mut self, id: u64, cx: &mut Context<Self>) {
        // 图片卡：新窗口，纸卡预览不参与（多图网格点格子也走同一条路）。
        if let Some(item) = self.items.iter().find(|item| item.id == id) {
            if item.kind == clip_core::model::Kind::Image {
                if let Some(target) = crate::preview::Target::of_item(item) {
                    crate::preview::open(target, cx);
                    return;
                }
            }
        }
        self.preview = Some(id);
        self.preview_closing = None;
        self.preview_at = Some(Instant::now());
        // 浮层一开，按下那张卡的拖出意图就作废（否则在预览里按住一挪会拖文件）。
        self.drag_origin = None;
        cx.notify();
    }

    /// 关闭预览：保留 140ms 上抬 + 淡出，帧同样由 render 预约。
    fn close_preview(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.preview.take() else {
            return;
        };
        self.preview_at = None;
        self.preview_closing = Some((id, Instant::now()));
        cx.notify();
    }

    /// 收尾：动画走完了就清状态（由 render 每帧调一次）。
    fn settle_preview_anim(&mut self) -> bool {
        let mut active = false;
        if let Some(start) = self.preview_at {
            if start.elapsed().as_secs_f32() >= 0.19 {
                self.preview_at = None;
            } else {
                active = true;
            }
        }
        if let Some((_, start)) = self.preview_closing {
            if start.elapsed().as_secs_f32() >= 0.14 {
                self.preview_closing = None;
                self.preview_bounds = None;
            } else {
                active = true;
            }
        }
        active
    }

    /// 打开右键菜单：预览/编辑打开时不响应（菜单会盖住它们，逻辑上也対不上）。
    fn open_menu(&mut self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.preview.is_some()
            || self.preview_closing.is_some()
            || self.editing.is_some()
        {
            return;
        }
        self.menu = Some(CardMenu::new(id, at));
        // 同上：菜单一开就不再给这张卡记拖出。
        self.drag_origin = None;
        cx.notify();
    }

    /// 收起菜单：留 90ms 上抬淡出，帧同样由 render 预约。
    fn close_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if menu.closing.is_none() {
            menu.closing = Some(Instant::now());
        }
        cx.notify();
    }

    /// 菜单动画收尾：关闭满 90ms 就彻底清掉；返回是否还需要继续画帧。
    fn settle_menu_anim(&mut self) -> bool {
        let Some(menu) = self.menu else {
            return false;
        };
        match menu.closing {
            Some(start) => {
                if start.elapsed().as_secs_f32() >= 0.09 {
                    self.menu = None;
                    self.menu_bounds = None;
                    false
                } else {
                    true
                }
            }
            // 出现动画 120ms，走完就停帧（静止时零重绘）。
            None => menu.opened.elapsed().as_secs_f32() < 0.12,
        }
    }

    /// 单击复制：先挂起，等一个双击间隔再真的写剪贴板。
    ///
    /// 双击的第一下在 gpui 里就是一次普通单击（click_count=1），当场复制就会
    /// 「想进编辑却把内容复制走了」。所以挂到 pending_copy，等双击窗口过去再落；
    /// 双击只取消同一卡的单击；另一张卡的单击继续排队。
    fn queue_copy(&mut self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        let start = Instant::now();
        self.pending_copy.insert(id, start);
        let wait = crate::platform::global_click::double_click_ms();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(wait))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.pending_copy.get(&id) != Some(&start) {
                    return;
                }
                view.pending_copy.remove(&id);
                if let Some(item) = view.items.iter().find(|card| card.id == id).cloned()
                    && view.copy_item(&item, cx)
                {
                    if let Some(from) = view.card_centers.get(&id).copied() {
                        view.fly = Some(FlyGhost {
                            from,
                            to: at,
                            start: Instant::now(),
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 执行一条菜单动作；执行完统一收起菜单（删除除外，卡片已经没了）。
    fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        let Some(id) = self.menu.map(|menu| menu.id) else {
            return;
        };
        if let MenuAction::Multi(action) = action {
            let at = self.menu.unwrap().at;
            self.close_menu(cx);
            self.run_multi(action, at, cx);
            return;
        }
        if id == top::STACK_ID {
            if action == MenuAction::TopExpand { self.toggle_top_collapse(cx); }
            if action == MenuAction::TopClear {
                let ids: Vec<_> = self.items.iter().filter(|item| item.topped_at.is_some()).map(|item| item.id).collect();
                self.change_top(&ids, false, true, cx);
            }
            self.menu = None;
            self.menu_bounds = None;
            cx.notify();
            return;
        }
        let Some(item) = self.items.iter().find(|item| item.id == id).cloned() else {
            self.menu = None;
            self.menu_bounds = None;
            return;
        };
        match action {
            MenuAction::Copy => {
                self.copy_item(&item, cx);
            }
            MenuAction::Preview => self.preview_card(id, cx),
            MenuAction::Pin => {
                let pinned = clipboard::toggle_pin(id);
                if let Some(entry) = self.items.iter_mut().find(|item| item.id == id) {
                    entry.pinned = pinned;
                }
            }
            MenuAction::Top => self.change_top(&[id], item.topped_at.is_none(), false, cx),
            MenuAction::TopExpand | MenuAction::TopClear | MenuAction::Multi(_) => {},
            MenuAction::Sync => { self.open_sync_menu(cx); return; }
            MenuAction::Edit => self.begin_edit_full(id, window, cx),
            MenuAction::Note => self.open_note(id, window, cx),
            // 删备注：清空正文（clear_note），内存里同步成 None，弹一条 1.2s 提示。
            MenuAction::DeleteNote => {
                clipboard::set_note(id, "");
                if let Some(entry) = self.items.iter_mut().find(|entry| entry.id == id) {
                    entry.note = None;
                }
                self.refresh_search(cx);
                self.cat_toast = Some((crate::shell::i18n::t(lang, "note_deleted").to_string(), Instant::now()));
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1200))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.cat_toast.is_some() {
                            view.cat_toast = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            // 打开所在目录：文件卡给第一个文件所在目录（本身是文件夹就开它），
            // 图片卡给图片所在目录。一律交给 Windows 外壳（不自己碰 GPUI）。
            MenuAction::OpenDir => {
                let target = match item.kind {
                    clip_core::model::Kind::Image => item
                        .image_path
                        .as_ref()
                        .and_then(|path| path.parent().map(|dir| dir.to_path_buf())),
                    _ => item.files.first().map(|path| {
                        if path.is_dir() {
                            path.clone()
                        } else {
                            path.parent().map(|dir| dir.to_path_buf()).unwrap_or_else(|| path.clone())
                        }
                    }),
                };
                if let Some(path) = target {
                    if let Err(err) = crate::platform::shell_open::open_path(&path) {
                        eprintln!("打开所在目录失败：{err}");
                    }
                }
            }
            // 添加到分类：弹下一层「分类弹窗」（含「无分类」与「新建分类」入口）。
            MenuAction::AddCategory => {
                if let Some(menu) = self.menu {
                    self.open_cat_pick(menu.id, menu.at, cx);
                    return;
                }
            }
            MenuAction::Delete => {
                clipboard::remove_item(id);
                self.items.retain(|item| item.id != id);
                self.selected.remove(&id);
                if self.hovered == Some(id) {
                    self.hovered = None;
                }
                // 卡片没了，菜单也跟着散，不走淡出（没有可指的纸）。
                self.menu = None;
                self.menu_bounds = None;
                cx.notify();
                return;
            }
        }
        self.close_menu(cx);
    }

    /// 把一条记录写回剪贴板，成功后点亮「已复制」并在 900ms 后清掉。
    /// 卡片点击与右键菜单共用这一个入口，免得两处各写一份。
    fn copy_item(&mut self, item: &clip_core::model::ClipItem, cx: &mut Context<Self>) -> bool {
        let result = match item.kind {
            clip_core::model::Kind::Text | clip_core::model::Kind::Link | clip_core::model::Kind::Color => {
                // 内存里只有 160 字摘要，复制必须取全文，否则长文本会被截断。
                let full = clipboard::full_text(item.id).unwrap_or_else(|| item.text.clone());
                clipboard::copy_text(&full)
            }
            clip_core::model::Kind::File if item.pending_files > 0 => Err("本机缺少文件，无法复制整张卡片".into()),
            clip_core::model::Kind::File if item.files.is_empty() => Err("文件列表为空".into()),
            clip_core::model::Kind::File => clipboard::copy_files(&item.files),
            clip_core::model::Kind::Image => item
                .image_path
                .as_ref()
                .map(|path| clipboard::copy_image(path))
                .unwrap_or_else(|| Err("图片路径不存在".into())),
        };
        match result {
            Ok(()) => {
                // 自写剪贴板会被监听器去重，在成功回写后主动发一次通知。
                crate::notify::copied(item, None);
                // 粘贴次数：卡片被复制回剪贴板就算一次。
                self.record_card_copy(&[item.id], cx);
                let at = Instant::now();
                self.copied.insert(item.id, at);
                cx.notify();
                let id = item.id;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1120))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.copied.get(&id) == Some(&at) {
                            view.copied.remove(&id);
                            cx.notify();
                        }
                    });
                })
                .detach();
                true
            }
            Err(err) => {
                eprintln!("复制失败：{err}");
                false
            }
        }
    }

    /// 打开预览浮层，并把这条的备注载入编辑器（链接卡用）。
    /// 打开预览浮层（链接卡不再有备注编辑，只展示内容）。
    fn preview_card(&mut self, id: u64, cx: &mut Context<Self>) {
        self.editing = None;
        self.open_preview(id, cx);
        cx.notify();
    }

    /// 打开编辑浮层（稿纸卡），正文由数据层取全文。
    ///
    /// 卡片列表里只剩 preview 摘要（≤160 字），所以三个入口（双击 / 右键「编辑内容」/
    /// 悬停左下 ✎）都得先回数据层拿全文；拿不到（已被淘汰/替换）才回退到摘要，
    /// 不能直接把空串塞进编辑器——那就是「点 ✎ 打开是空的」那个 bug。
    fn begin_edit_full(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let full = clipboard::full_text(id).unwrap_or_else(|| {
            self.items
                .iter()
                .find(|item| item.id == id)
                .map(|item| item.text.clone())
                .unwrap_or_default()
        });
        self.begin_edit(id, &full, window, cx);
    }

    /// 打开编辑浮层（稿纸卡），并把卡片内容放进编辑器。
    fn begin_edit(&mut self, id: u64, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // 预览和编辑互斥：这里直接清掉，不留淡出残影盖在稿纸上。
        self.preview = None;
        self.preview_at = None;
        self.preview_closing = None;
        self.preview_bounds = None;
        self.editing = Some(id);
        self.editor_at = Some(Instant::now());
        self.editor_closing = None;
        self.editor_saved = None;
        self.editor_esc_warn = None;
        // 双击进编辑：把第一下点击挂起的复制取消掉。
        self.pending_copy.remove(&id);
        // 双击/点 ✎ 时卡片自己也收到了按下（会武装 drag_origin）。进了编辑页面键就
        // 交回稿纸，这个残留必须清掉：在稿纸里按住左键框选文字时鼠标一移 > 6px 就会
        // 被拖出逻辑接手，启动 OLE 模态拖拽 → 卡死闪退。
        self.drag_origin = None;
        let text = text.to_string();
        // 「未保存」判断与保存对比都拿这份全文，列表里的摘要不能用。
        self.editing_original = text.clone();
        self.editor
            .update(cx, |state, cx| state.set_value(text, window, cx));
        // 打开后直接聚焦输入框，省得用户再点一下。
        let handle = self.editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// 编辑器里的当前文本。
    fn editor_value(&self, cx: &Context<Self>) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// 编辑器内容与原文是否不同（决定「保存」亮不亮、Esc 要不要二次确认）。
    fn editor_dirty(&self, cx: &Context<Self>) -> bool {
        // 没在编辑就没有「未保存」这回事。
        if self.editing.is_none() {
            return false;
        }
        self.editor.read(cx).value().as_ref() != self.editing_original
    }

    /// 保存编辑结果：先写 SQLite，再刷新绳上的摘要；稿纸短暂显示「已保存」。
    ///
    /// 没改动、或字数超限时不做事（此时按钮本来就是灰的，防止快捷键也能穿过去）。
    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editing else {
            return;
        };
        let text = self.editor_value(cx);
        if text.chars().count() > EDIT_LIMIT {
            return;
        }
        if text == self.editing_original {
            return;
        }
        // 落库 + 摘要回填都交给 clipboard（内存里不留全文）。
        let Some(updated) = clipboard::update_text(id, &text) else {
            crate::notify::notice(crate::notify::Class::Error, "save_failed", "");
            return;
        };
        if let Some(card) = self.items.iter_mut().find(|card| card.id == id) {
            card.text = updated.text;
            card.content_hash = updated.content_hash;
        }
        let query = self.search.read(cx).value();
        if !query.trim().is_empty() {
            self.refresh_search(cx);
        }
        self.editing_original = text;
        self.editor_saved = Some(Instant::now());
        // 绳上那张卡也要有反馈：稿纸盖住正中几张时靠稿纸下沉（见 overlays），
        // 卡片露出来的时候靠这一下横移。
        self.start_single_jolt(id, cx);
        // 600ms 后把「已保存 ✓」换回常态（上扬 2px 的动画只跑前 120ms）。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.editor_saved.is_some() {
                    view.editor_saved = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 关闭编辑浮层：留 90ms 上抬淡出，真正清状态交给 settle_editor_anim。
    fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_none() || self.editor_closing.is_some() {
            return;
        }
        self.editor_closing = Some(Instant::now());
        cx.notify();
    }

    /// 编辑浮层动画收尾：关闭满 90ms 就清掉状态；返回是否还要继续画帧。
    fn settle_editor_anim(&mut self) -> bool {
        let mut active = false;
        if let Some(start) = self.editor_at {
            if start.elapsed().as_secs_f32() >= 0.12 {
                self.editor_at = None;
            } else {
                active = true;
            }
        }
        if let Some(start) = self.editor_closing {
            if start.elapsed().as_secs_f32() >= 0.09 {
                self.editor_closing = None;
                self.editing = None;
                self.editor_bounds = None;
                self.editor_esc_warn = None;
                self.editor_saved = None;
            } else {
                active = true;
            }
        }
        // 保存成功后的下沉回落跑 160ms（设计稿：「上扬 2px」换成「下沉 3px 回落」）。
        if let Some(start) = self.editor_saved {
            if start.elapsed().as_secs_f32() < 0.16 {
                active = true;
            }
        }
        active
    }
}

/// 编辑内容的字数上限（超过就不允许保存，只改字色不铺红底）。
const EDIT_LIMIT: usize = 20_000;

/// 开合动画的缓动（三次 ease-out）：120ms 这种时长用它跟贝塞尔视觉上分不出来。
pub(super) fn ease_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

impl LineView {
    fn reset_search_results(&mut self) {
        self.page = 0;
        self.scroll_offset = 0.0;
        self.scroll_target = 0.0;
        self.scroll_animating = false;
        self.scroll_anim_start = None;
        self.jump_pending = None;
        self.search_hits = None;
        self.search_deep.clear();
        self.hit_focus = None;
        self.hit_step = 0;
        self.note_hovered = None;
        self.search_epoch = self.search_epoch.wrapping_add(1);
    }

    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let needle = self.query.trim().to_owned();
        if needle.is_empty() { return; }
        self.search_epoch = self.search_epoch.wrapping_add(1);
        self.search_deep.clear();
        self.search_hits = None;
        self.hit_focus = None;
        let epoch = self.search_epoch;
        cx.spawn(async move |this, cx| {
            let hits = cx.background_executor().spawn(async move { clipboard::search_ids(&needle) }).await;
            let _ = this.update(cx, |view, cx| {
                if view.search_epoch == epoch {
                    view.search_hits = Some(hits.into_iter().collect());
                    cx.notify();
                }
            });
        }).detach();
    }

    /// 一条卡片是否命中当前搜索词。
    ///
    /// 命中集（库里全文扫出来的）到了就按 id 判；还没到就先在摘要与文件名上
    /// 即时过滤一次，别让输入看起来没反应。
    pub(super) fn query_matches(&self, item: &clip_core::model::ClipItem) -> bool {
        if self.query.trim().is_empty() {
            return true;
        }
        if let Some(hits) = &self.search_hits {
            return hits.contains(&item.id);
        }
        matches_query(item, &self.query.trim().to_ascii_lowercase())
    }
}

/// 判断一条记录是否命中搜索词（内容或文件名）。只用于命中集到达前的即时过滤。
fn matches_query(item: &clip_core::model::ClipItem, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    item.text.to_ascii_lowercase().contains(query)
        || item.note.as_deref().is_some_and(|note| note.to_ascii_lowercase().contains(query))
        || item.files.iter().any(|path| path.to_string_lossy().to_ascii_lowercase().contains(query))
}

/// 判断一条记录是否通过当前筛选。
fn matches_filter(
    item: &clip_core::model::ClipItem,
    filter: Option<clip_core::model::Kind>,
    favorites_only: bool,
) -> bool {
    if favorites_only && !item.pinned {
        return false;
    }
    match filter {
        Some(kind) => item.kind == kind,
        None => true,
    }
}

const ROPE_END_Y: f32 = 78.;
const ROPE_STROKE: Pixels = px(4.);

fn rope_sag(width: f32) -> f32 {
    (width * 0.018).min(30.)
}

/// 绳线中心的高度：两端 81px，中间下垂，以同一曲线定位绳结。
fn rope_y(x: f32, width: f32) -> f32 {
    let width = width.max(1.);
    let f = (x / width).clamp(0., 1.);
    ROPE_END_Y + 4. * rope_sag(width) * f * (1. - f)
}

/// 绘制与 `rope_y` 一致的曲线。
fn rope_element(rope_color: Rgba) -> impl IntoElement {
    canvas(
        move |bounds, _window, _cx| {
            let w = bounds.size.width;
            let control_drop = px(rope_sag(w.as_f32()) * (4. / 3.));
            let x0 = bounds.origin.x;
            let y0 = bounds.origin.y + px(ROPE_END_Y);
            let mut builder = PathBuilder::stroke(ROPE_STROKE);
            builder.move_to(point(x0, y0));
            // 注意参数顺序：cubic_bezier_to(终点, 控制点 A, 控制点 B)。
            builder.cubic_bezier_to(
                point(x0 + w, y0),
                point(x0 + w * (1. / 3.), y0 + control_drop),
                point(x0 + w * (2. / 3.), y0 + control_drop),
            );
            builder.build().ok()
        },
        move |_bounds, path, window, _cx| {
            if let Some(path) = path {
                window.paint_path(path, rope_color);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// 晾衣绳文字整体缩放（百分比）。
static TEXT_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
use crate::shell::theme::rs;

/// 按当前字号百分比缩放一个像素值。
pub(crate) fn fs(value: f32) -> gpui_kit::Pixels {
    let scale = TEXT_SCALE.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0;
    gpui_kit::px(value * scale)
}

/// 在应用设置时同步字号（钳制到设置允许范围）。
pub(crate) fn set_font_scale(font_scale: u8) {
    TEXT_SCALE.store(font_scale.clamp(90, 130) as u32, std::sync::atomic::Ordering::Relaxed);
}





#[cfg(test)]
mod pill_tests {
    // 只测纯函数：胶囊条的横向偏移夹取（滚轮滚过头 / 往回滚 / 内容不够宽）。
    use super::pill_dx_clamped;

    #[test]
    fn pill_offset_stays_in_range() {
        // 往右滚过头：停在 0，不会把胶囊推到框外露出空白。
        assert_eq!(pill_dx_clamped(-120., 400.), 0.);
        // 往左滚过头：停在内容末尾，不会滚出无限空白。
        assert_eq!(pill_dx_clamped(9999., 400.), 400.);
        // 内容没超出（max=0）：怎么滚都还是 0。
        assert_eq!(pill_dx_clamped(50., 0.), 0.);
        assert_eq!(pill_dx_clamped(-50., -10.), 0.);
    }
}
