//! 剪切板绳的静态版式（M1）：一根下垂的绳子 + 几张示例卡片。
//!
//! 这里只做“看得见的骨架”，数据先写死；后续 M2 再接入剪贴板真实数据。
//! 几何沿用现有实现：卡片 170×150，间距 18（ptch 188），绳子
//! ropeY = 36 + 4·sag·f(1−f)，sag = min(30, W×0.018)。

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

mod actions;
mod hooks;
pub use hooks::{Hooks, UpdateBadge, register_hooks};
pub mod category;
mod catpick;
mod dye_picker;
mod fold;
mod jolt;
mod menu;
mod media_send;
mod note_editor;
mod overlays;
mod render;

fn update_if_changed<T: PartialEq>(current: &mut T, next: T) -> bool {
    if *current == next { return false; }
    *current = next;
    true
}

fn history_differs(a: &[clip_core::model::ClipItem], b: &[clip_core::model::ClipItem]) -> bool {
    a.len() != b.len() || a.iter().zip(b).any(|(a, b)| {
        (a.id, a.content_hash, a.topped_at, a.ts, a.sync_conflict, a.dav_state, a.sensitive, &a.code_language)
            != (b.id, b.content_hash, b.topped_at, b.ts, b.sync_conflict, b.dav_state, b.sensitive, &b.code_language)
            || a.image_path != b.image_path || a.thumb_path != b.thumb_path
            || a.files != b.files || a.pending_files != b.pending_files
    })
}
mod top;
mod multi;
mod scroll_motion;
mod slide;
mod wind;

use ui_card::scale;
use ui_card::{clip, fileicon, search};
use ui_card::cards::{item_missing, parse_hex_color};
use ui_card::clip::peg;
use ui_card::{fs, peekimg};
use ui_kit::theme::rs;
use menu::{CardMenu, MenuAction};
use wind::{slots_for, Wind};
use clip_core::scale::{self as card_scale, pitch};
use fold::{range_of, range_of_at, Range};
use jolt::Jolt;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use ui_kit::app_state;
use crate::hooks::settings;
use ui_kit::theme::{Palette, ThemeId};

/// 绳子与卡片的主视图。
pub struct LineView {
    vertical: render::VerticalState,
    frames: ui_kit::motion::FrameClock,
    _heartbeat: Task<()>,
    _update_badge_sub: Subscription,
    sync_badges: multi::SyncBadges,
    dav_transfer_progress: Option<multi::DavTransferProgress>,
    status_filter: render::status_filter::StatusFilter,
    dav_panels: multi::DavPanels,
    /// 左上角专用工作集内存纸签。
    memory_badge: multi::MemoryBadge,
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
    /// 按下起点：长按后进入绳内排序或跨窗投递（卡片 id + 按下坐标）。
    drag_origin: Option<(u64, Point<Pixels>)>,
    /// 本次手势已触发拖出，松手后不再当作点击复制。
    dragged: bool,
    carry: render::carry::Carry,
    /// 类型筛选；None 表示全部。
    filter: Option<clip_core::model::Kind>,
    code_only: bool,
    /// 图片路径代数（`clip_store::history::asset_epoch`）：重压换过文件就跟着重解路径。
    asset_epoch: u64,
    privacy_epoch: u64,
    /// 绳上卡面缩略图的解码缓存；预算与预览窗分开，超预算立即交还 atlas。
    images: peekimg::ImageCache,
    /// 缓存对应的图片路径代数；变化时整块清空，避免留着旧文件纹理。
    images_epoch: u64,
    /// 全文搜索命中的卡片 id（库里全文扫出来的；None = 还没算出来，先在摘要上过滤）。
    search_hits: Option<std::collections::HashSet<u64>>,
    search_deep: HashMap<u64, Option<String>>,
    hit_focus: Option<(u64, usize)>,
    hit_step: i32,
    clear_search_pending: bool,
    note_hovered: Option<u64>,
    /// 搜索代数：每次输入自增，晚到的旧结果丢掉，避免回滚成上个关键字的命中。
    search_epoch: u64,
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
    horizontal_smooth: bool,
    smooth_limit: f32,
    smooth_motion: scroll_motion::ScrollMotion,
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
    page_jump: Option<Instant>,
    page_input: Entity<InputState>,
    page_editing: bool,
    _page_input_sub: Subscription,
    /// 滚轮累计量：触控板小步长先攒够一格再翻页。
    scroll_accum: f32,
    /// 每页卡片数（渲染时按窗口宽度计算）。
    page_size: usize,
    layout_scale: u8,
    paper: Option<overlays::PaperWindow>,
    /// 右键菜单状态（目标卡片、位置、开合计时）。
    menu: Option<CardMenu>,
    /// 右键菜单的命中范围，用来判断这次点击是不是点在菜单里。
    menu_bounds: Option<Bounds<Pixels>>,
    sync_targets: Vec<::sync::sync_lan_service::Peer>,
    sync_scroll: ScrollHandle,
    sync_menu_activity: Option<menu::SyncMenuActivity>,
    sync_queue_revision: Option<u64>,
    media_index: render::card_transfer::MediaIndex,
    sync_receipts: HashMap<usize, ::sync::sync_activity::SendReceipt>,
    sync_sent_since: Option<Instant>,
    sync_menu_dav_pending: Option<Vec<u64>>,
    sync_menu_dav_checked: Option<Instant>,
    /// 整理后的撤销提示：整理前快照 + 起始时刻 + 删除条数（几秒后自动消失）。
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
    dye_drag: Option<dye_picker::DyeArea>,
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
    pocket: render::rope_pocket::RopePocket,
    cloud_log: multi::CloudLog,
    toolbar_top_count: usize,
    card_slides: HashMap<u64, slide::CardSlides>,
    /// 悬停在同步冲突标签上的卡片 id 与起始时刻，驱动标签的呼吸/抬升动效。
    conflict_hover: Option<(u64, Instant)>,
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
        let update_badge_sub = cx.observe_global::<crate::UpdateBadge>(|_, cx| cx.notify());
        let sub = cx.observe_global::<app_state::AppState>(|this, cx| {
            let state = app_state::read(cx);
            this.palette = ui_kit::theme::palette_with_accent(state.theme, &state.settings.accent);
            let privacy_epoch = clip_store::privacy::epoch();
            if this.privacy_epoch != privacy_epoch {
                this.privacy_epoch = privacy_epoch;
                this.close_paper(cx);
                this.note_target = None;
                this.note_closing = None;
                this.note_bounds = None;
                this.items = clip_store::history::store().lock().unwrap().clone();
            }
            this.refresh_sync_badges(cx);
            this.refresh_memory_badge(cx);
            cx.notify();
        });
        let items = clip_store::history::store().lock().unwrap().clone();
        // 记住最前面一条，后续发现变化时触发落绳动画。
        let front_id = items.iter().find(|item| item.topped_at.is_none()).map(|item| item.id);
        // 搜索框：输入即过滤。
        // 搜索框占位文案跟随语言设置。
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(ui_kit::i18n::t(lang, "search.placeholder"))
        });
        let search_sub = cx.subscribe_in(&search, window, |this, state, event, _window, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = state.read(cx).value().to_string();
                if !this.query.is_empty() {
                    this.status_filter.clear();
                }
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
                            .spawn(async move { clip_store::history::search_ids(&needle) })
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
                clip_win::esc_hook::set_search_focused(true);
                cx.notify();
            } else if matches!(event, InputEvent::Blur) {
                this.search_focused = false;
                clip_win::esc_hook::set_search_focused(false);
                cx.notify();
            }
        });
        let page_input = cx.new(|cx| InputState::new(window, cx));
        let page_input_sub = cx.subscribe_in(&page_input, window, |view, state, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => {
                    let value = state.read(cx).value().trim().parse::<usize>();
                    if let Ok(page) = value && (1..=view.page_count()).contains(&page) {
                        view.page_editing = false;
                        window.blur(cx);
                        view.goto_page(page - 1, cx);
                        cx.notify();
                    }
                }
                InputEvent::Blur if view.page_editing => {
                    view.page_editing = false;
                    cx.notify();
                }
                _ => {}
            }
        });
        // 分类：启动读一次，之后增删改都重读（量小，几十行）。
        let categories = clip_store::history::categories();
        let mut category_counts = clip_store::history::category_counts();
        category_counts.retain(|id, _| categories.iter().any(|cat| cat.id == *id));
        // 分类名输入框（管理面板里新建/改名共用）。
        let cat_name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(ui_kit::i18n::t(lang, "rope.category.name_hint"))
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
            InputState::new(window, cx).placeholder(ui_kit::i18n::t(lang, "note.note_placeholder"))
        });
        let note_sub = cx.subscribe_in(&note_editor, window, |this, _state, event, _window, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.save_note(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        // 输入唤醒主循环，数据变更继续由保险丝检查。
        let wake = clip_win::input_wake::subscribe(window);
        let heartbeat_task = cx.spawn(async move |this, cx| {
            let mut heartbeat = heartbeat_wait::Heartbeat::new(Instant::now());
            let mut menu_open = false;
            let mut zoom_delta = 0;
            loop {
                let timer = cx.background_executor().timer(heartbeat.delay(Instant::now(), menu_open));
                if heartbeat_wait::wait(wake.as_ref(), timer).await {
                    break;
                }
                heartbeat.advance(Instant::now());
                // OLE 拖拽是模态循环，跳拍时保留输入标志。
                if clip_win::drag_out::is_dragging() {
                    continue;
                }
                #[cfg(debug_assertions)]
                let mut probe = heartbeat_probe::Tick::begin();
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.activate(); }
                // Esc：按图层从最上层关闭（预览弹窗 → 编辑浮层 → 多选 → 收起绳子）。
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.reset_mark(); }
                let escape = clip_win::esc_hook::take_escape();
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.input(escape); }
                if escape {
                    let _ = this.update(cx, |view, cx| {
                        if view.drag_origin.take().is_some() {
                            clip_win::global_click::track_drop(false);
                            view.carry.cancel();
                            view.dragged = true;
                            cx.notify();
                            return;
                        }
                        // 分类管理面板在最上层（画在菜单/预览之后）：先关它。
                        if view.cat_picker {
                            view.close_dye(cx);
                        } else if view.cat_manager {
                            view.close_cat_manager(cx);
                        } else if view.cat_pick.is_some() {
                            // 再下一层是「添加到分类」弹窗。
                            view.close_cat_pick(cx);
                        } else if crate::hooks::preview::is_open() {
                            // 无边框预览卡是独立窗口，比菜单/纸卡都上：先关它。
                            crate::hooks::preview::close();
                        } else if view.menu.is_some() {
                            if !view.close_sync_menu(cx) {
                                view.close_menu(cx);
                            }
                        } else if view.note_target.is_some() {
                            // 备注输入条开着：Esc 只收输入条，不能把整根绳子收起来
                            // （用户 2026-11-26：按 Esc 把晾衣绳关了）。
                            view.close_note(cx);
                        } else if view.page_editing {
                            view.page_editing = false;
                        } else if view.status_filter.close_menu() || view.vertical.close_popup() {
                            // 先收起纵向筛选纸片。
                        } else if view.vertical.search_open || view.search_focused || !view.query.is_empty() || !view.search.read(cx).value().is_empty() {
                            view.clear_search_pending = true;
                        } else if !view.selected.is_empty() {
                            view.selected.clear();
                            view.selection_anchor = None;
                        } else if view.multi {
                            view.multi = false;
                        } else {
                            clip_win::esc_hook::hide_rope();
                        }
                        heartbeat_notify(cx);
                    });
                }
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.reset_mark(); }
                let wheel = clip_win::global_click::take_card_wheel();
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.input(wheel != 0); }
                if let Some((fraction, held)) = clip_win::global_click::take_bead_drag() {
                    let _ = this.update(cx, |view, cx| view.drag_vertical_bead(fraction, held, cx));
                }
                let rope_wheel = clip_win::global_click::take_rope_wheel();
                if rope_wheel != 0 {
                    let _ = this.update(cx, |view, cx| view.rope_wheel(rope_wheel, cx));
                }
                zoom_delta += wheel;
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
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.reset_mark(); }
                let hit_step = clip_win::esc_hook::take_hit_steps();
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.input(hit_step != 0); }
                if hit_step != 0 {
                    let _ = this.update(cx, |view, cx| {
                        view.hit_step = hit_step;
                        heartbeat_notify(cx);
                    });
                }
                // 空格预览：钩子线程置位，这里打开/关闭预览弹窗。
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.reset_mark(); }
                let preview = clip_win::esc_hook::take_space_preview();
                #[cfg(debug_assertions)]
                if let Some(probe) = &mut probe { probe.input(preview); }
                if preview {
                    let _ = this.update(cx, |view, cx| {
                        if view.search_focused {
                            view.search_focused = false;
                            clip_win::esc_hook::set_search_focused(false);
                        }
                        if crate::hooks::preview::is_open() {
                            crate::hooks::preview::close();
                        } else if view.paper.as_ref().is_some_and(|paper| paper.preview && paper.alive(cx)) {
                            view.close_paper(cx);
                        } else if let Some(id) = view
                            .hovered
                            .or_else(|| view.items.first().map(|item| item.id))
                        {
                            view.open_preview(id, cx);
                        }
                        heartbeat_notify(cx);
                    });
                }

                let updated = this.update(cx, |view, cx| {
                    #[cfg(debug_assertions)]
                    if let Some(probe) = &mut probe { probe.reset_mark(); }
                    view.refresh_sync_badges(cx);
                    view.refresh_dav_panels(cx);
                    view.refresh_memory_badge(cx);
                    #[cfg(debug_assertions)]
                    if let Some(probe) = &mut probe { probe.segment(1); }
                    view.refresh_sync_menu(cx);
                    #[cfg(debug_assertions)]
                    if let Some(probe) = &mut probe { probe.segment(2); }
                    if view.media_index.refresh() { heartbeat_notify(cx); }
                    #[cfg(debug_assertions)]
                    if let Some(probe) = &mut probe { probe.segment(3); }
                    if clip_win::esc_hook::menu_key_pending() {
                        heartbeat_notify(cx);
                    }
                    let history = clip_store::history::store().lock().unwrap();
                    // 图片卡正文恒空、指纹恒同，换过落盘文件只能靠代数发现。
                    let epoch = clip_store::history::asset_epoch();
                    let snapshot = (epoch != view.asset_epoch || history_differs(&history, &view.items)).then(|| history.clone());
                    drop(history);
                    view.asset_epoch = epoch;
                    if let Some(snapshot) = snapshot {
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
                        heartbeat_notify(cx);
                    }
                    #[cfg(debug_assertions)]
                    if let Some(probe) = &mut probe { probe.segment(4); }
                    menu_open = view.menu.is_some();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            frames: Default::default(),
            _heartbeat: heartbeat_task,
            _update_badge_sub: update_badge_sub,
            sync_badges: multi::SyncBadges::current(cx),
            dav_transfer_progress: None,
            status_filter: Default::default(),
            dav_panels: Default::default(),
            memory_badge: multi::MemoryBadge::current(cx),
            palette: ui_kit::theme::palette_with_accent(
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
            carry: Default::default(),
            filter: None,
            code_only: false,
            search_hits: None,
            search_deep: HashMap::new(),
            hit_focus: None,
            hit_step: 0,
            clear_search_pending: false,
            note_hovered: None,
            search_epoch: 0,
            asset_epoch: clip_store::history::asset_epoch(),
            privacy_epoch: clip_store::privacy::epoch(),
            images: peekimg::ImageCache::new(clip_store::IMAGE_CACHE_BUDGET),
            images_epoch: clip_store::history::asset_epoch(),
            favorites_only: false,
            search,
            query: String::new(),
            _search_sub: search_sub,
            page: 0,
            scroll_offset: 0.0,
            scroll_target: 0.0,
            horizontal_smooth: app_state::read(cx).settings.scroll_mode == "smooth",
            smooth_limit: 0.,
            smooth_motion: Default::default(),
            scroll_animating: false,
            scroll_anim_start: None,
            scroll_shade_at: None,
            scroll_from: 0.0,
            scroll_to: 0.0,
            scroll_duration: 0.22,
            page_jump: None,
            page_input,
            page_editing: false,
            _page_input_sub: page_input_sub,
            scroll_accum: 0.0,
            page_size: 8,
            layout_scale: card_scale::percent(),
            paper: None,
            menu: None,
            menu_bounds: None,
            sync_targets: Vec::new(),
            sync_scroll: ScrollHandle::new(),
            sync_menu_activity: None,
            sync_queue_revision: None,
            media_index: Default::default(),
            sync_receipts: HashMap::new(),
            sync_sent_since: None,
            sync_menu_dav_pending: None,
            sync_menu_dav_checked: None,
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
            cat_color: crate::category::DEFAULT_CATEGORY_COLOR,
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
            vertical: render::VerticalState::new(app_state::read(cx).settings.line_layout),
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
            pocket: Default::default(),
            cloud_log: Default::default(),
            toolbar_top_count: 0,
            card_slides: HashMap::new(),
            conflict_hover: None,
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

}

#[cfg(debug_assertions)]
mod heartbeat_probe;
mod heartbeat_wait;

#[inline(always)]
fn heartbeat_notify(cx: &mut Context<LineView>) {
    #[cfg(debug_assertions)]
    heartbeat_probe::notify(cx);
    #[cfg(not(debug_assertions))]
    cx.notify();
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
