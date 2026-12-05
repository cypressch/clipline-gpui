//! 晾衣绳的渲染实现：卡片、折叠卡、底部胶囊、预览/编辑浮层与动效。
//!
//! 拆出来是为了让 mod.rs 只保留状态与业务方法；渲染细节集中在这里。


use super::wind::slot_of;
use super::scale::{cs, font as card_font};
use super::*;
use crate::line::cards::item_invalid;
use crate::shell::theme;
use crate::shell::theme::with_alpha;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;

/// 一颗分类胶囊的宽度估算（逻辑 px）：左 padding 8 + 色点 6 + 间距 4 + 名字 +
/// 计数 + 右 padding 8。名字按 CJK ≈ 字号（11px）、ASCII ≈ 6px 估。
///
/// 为什么要估：胶囊条溢出时被裁掉的胶囊不参与绘制，prepaint 拿不到它们的 bounds，
/// 运行时量不出真实内容宽（三种口径试下来都得到「装得下」）。估计值只用来决定箭头
/// 出不出现、翻页边界在哪，误差最多是末尾多一点空白。
fn pill_width_est(name: &str) -> f32 {
    // 稿子（home.html）：26 + 11 × 中文字数，名字最多 8 字 → 最宽 114。
    // ASCII 按半宽算，避免英文分类名被估得过宽。
    let text: f32 = name
        .chars()
        .map(|c| if c.is_ascii() { 6. } else { 11. })
        .sum();
    26. + text
}

/// 保持卡片与夹子的位置；纸顶距绳线中心 6px、距 4px 绳线下缘约 4px。
fn hanging_card_y(center: f32, width: Pixels) -> Pixels {
    // 只移绳和绳结；纸面、夹子及时间札保留原挂点。
    px(rope_y(center, width.as_f32()) + 9.)
}

// 投放提示和目标高亮共用半高圆角，确保两端是完整半圆。
const DROP_PILL_H: Pixels = px(24.);
const DROP_PILL_RADIUS: Pixels = px(12.);

/// 计数吊牌几何（稿：40×24，left 136 / top −30 —— 卡外右上角）。
const TAG_W: f32 = 40.0;
/// 吊牌高度。
const TAG_H: f32 = 24.0;
/// 吊牌左边（136..176，正好在卡片 180 宽之内、夹子 81..99 之外）。
const TAG_LEFT: f32 = 136.0;
/// 吊牌顶边：负数表示在卡片上沿之上。
const TAG_TOP: f32 = -30.0;
/// 细绳长度：吊牌下沿（−30 + 24 = −6）往下 6px 正好接到卡片上沿 y = 0。
/// 用户 2026-11-29 专门提过这根绳不能忘 —— 少了它吊牌就是浮着的。
const TAG_THREAD: f32 = 6.0;

/// 多选堆叠的「＋N」：N = 总项数 − 1，超过 99 显示 99+；只有一项时返回 None（不画纸边也不画吊牌）。
fn stack_badge(total: usize) -> Option<String> {
    let rest = total.saturating_sub(1);
    if rest == 0 {
        return None;
    }
    Some(format!(
        "＋{}",
        if rest > 99 { "99+".to_string() } else { rest.to_string() }
    ))
}

/// 整条胶囊行的估算宽度（含胶囊之间的 4px 间距）。
fn pill_row_width(categories: &[crate::storage::model::Category]) -> f32 {
    if categories.is_empty() {
        return 0.;
    }
    let sum: f32 = categories
        .iter()
        .map(|category| pill_width_est(&category.name))
        .sum();
    sum + (categories.len() - 1) as f32 * 8.
}

impl Render for LineView {
    /// 渲染绳子与示例卡片。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 文字/圆角整体缩放系数（设置页控制，保持原有相对大小）。
        let prefs = app_state::read(cx).settings.clone();
        super::set_scales(prefs.font_scale, prefs.radius_scale);
        if self.layout_scale != scale::percent() {
            self.layout_scale = scale::percent();
            self.page = 0;
            self.scroll_animating = false;
            self.wind.stop();
            self.hovered = None;
            if let Err(err) = crate::platform::win_frame::fit_client_to_monitor(window, scale::window_height()) {
                eprintln!("调整绳窗高度失败：{err}");
            }
        }
        let pitch = scale::pitch();
        if std::mem::take(&mut self.clear_search_pending) {
            // 程序设置 Input 值不保证发出 Change；搜索状态在这里同步清掉。
            self.query.clear();
            self.reset_search_results();
            self.search.update(cx, |state, cx| state.set_value("", window, cx));
            self.search_focused = false;
            crate::platform::esc_hook::set_search_focused(false);
            window.blur(cx);
        }
        let needle = self.query.trim().to_owned();
        let amber = rgb(0xC08A2E);
        crate::platform::esc_hook::set_search_active(!needle.is_empty() && self.editing.is_none()
            && self.note_target.is_none() && !self.cat_manager && self.cat_pick.is_none());
        // 胶囊/设置按钮的透明度由设置页控制（60–100%）。
        let dock_alpha = ((app_state::read(cx).settings.dock_opacity.clamp(60, 100) as u32) * 255 / 100) as u32;
        let dock_bg = crate::shell::theme::with_alpha(self.palette.card, dock_alpha as u8);
        // 同一视图的动效合用一次帧请求；完成状态在本帧绘制前收尾。
        if self.scroll_animating {
            self.advance_scroll();
        }
        let animating = self.scroll_animating
            | (self.jolt.active() && self.settle_jolt())
            | self.settle_preview_anim()
            | self.settle_note_anim()
            | self.settle_menu_anim()
            | self.settle_editor_anim();
        if animating {
            self.frames.request(window, cx);
        }
        // 启动后清一次焦点：搜索框默认不聚焦，空格才用来预览。
        if !self.blurred_once {
            window.blur(cx);
            self.blurred_once = true;
        }
        // 右键菜单的键盘操作：钩子只负责拦键，真正执行放这里（动作要用 window）。
        crate::platform::esc_hook::set_menu_open(self.menu.is_some());
        if let Some(vk) = crate::platform::esc_hook::take_menu_key() {
            self.handle_menu_key(vk, window, cx);
        }
        let width = window.viewport_size().width;
        let palette = self.palette;
        // 夹子款式：设置页切了即时生效（全局状态一变绳子窗口就重绘）。
        let clip_style = crate::line::clip::ClipStyle::from_key(&app_state::read(cx).settings.clip_style);
        // 界面语言（设置页可切换，切换后订阅会触发重绘）。
        let lang = crate::shell::i18n::resolve(&app_state::read(cx).settings.lang);
        // 先应用类型、分类、收藏与搜索，再按同一份结果分段。
        let filtered = self.items.iter().filter(|item| self.card_passes_filters(item));
        let midnight = crate::platform::clock::local_midnight_ms();
        let selected_date = self.selected_date;
        let mut range_counts = [0usize; 3];
        let mut visible_items = Vec::new();
        let mut topped = Vec::new();
        let mut has_filtered_items = false;
        for item in filtered {
            has_filtered_items = true;
            if item.topped_at.is_some() {
                topped.push(item);
                continue;
            }
            if !self.date_fold {
                visible_items.push(item);
                continue;
            }
            let range = range_of_at(item.ts, midnight);
            match range {
                Range::Today => {}
                Range::Recent => range_counts[0] += 1,
                Range::Week => range_counts[1] += 1,
                Range::Older => range_counts[2] += 1,
            }
            if range == selected_date {
                visible_items.push(item);
            }
        }
        self.rows_total = visible_items.len() + topped.len();
        let transition = self.top_transition.map(|at| at.elapsed().as_secs_f32());
        let exit_count = topped.len().min(self.page_size.max(1));
        let exit_time = 0.14 + exit_count.saturating_sub(1) as f32 * 0.022;
        let exiting = self.top_collapsed && !prefs.reduced_motion && transition.is_some_and(|t| t < exit_time);
        let stack = self.top_collapsed && !exiting && !topped.is_empty();
        let mut slots: Vec<_> = if stack { vec![None] } else { topped.iter().copied().map(Some).collect() };
        slots.extend(visible_items.into_iter().map(Some));
        let visible_items = slots;
        self.visible_ids.clear();
        self.visible_ids.extend(visible_items.iter().flatten().map(|item| item.id));
        crate::platform::hotkey::set_slots(self.visible_ids.iter().copied());
        self.layout_slots = visible_items.len();
        let quick = prefs.quick_paste.then(|| (prefs.quick_bindings(), crate::platform::hotkey::quick_status()));
        // 右侧常驻时间札：只保留有卡片的范围，按日期开关控制显隐。
        let fold_ranges: Vec<(Range, usize)> = if self.date_fold {
            Range::all()
                .into_iter()
                .enumerate()
                .filter_map(|(index, range)| {
                    let count = range_counts[index];
                    (count > 0).then_some((range, count))
                })
                .collect()
        } else {
            Vec::new()
        };
        // 卡片消失边界：绳的两端只留 EDGE_PAD，卡片一直滑到离屏幕边 10px 才消失
        // （用户 2026-11-29：以前按整页宽居中裁，两侧黑边太宽，像卡片在屏中间就没了）。
        const EDGE_PAD: f32 = 10.0;
        // 舞台＝左边 10 到「绳结」（有札时），没札就到窗口右 - 10。
        // 用户 2026-11-29：「左边卡片向右滚动消失边界不是在绳结位置消失」—— 旧实现舞台右缘
        // 算在「窗口右 − 10 − n×200」，比结多出 36px，卡片会先越过结再消失。现在直接取结的左缘。
        let stage_right = fold::card_stage_right(width.as_f32(), fold_ranges.len(), EDGE_PAD);
        let stage_w = (stage_right - EDGE_PAD).max(cs(180.).as_f32());
        let max_cards = scale::capacity(stage_w, pitch);
        let filter = self.filter;
        let favorites_only = self.favorites_only;
        // Windows 的 WM_MOUSELEAVE 只刷新窗口，不一定派发元素离开事件。
        if !window.is_window_hovered() {
            self.hovered = None;
        }
        self.card_bounds.clear();

        // （切段时钟在卡片循环之前就算好，新那一排的落绳动效要用同一个值。）
        let switching = self.date_switch_at.and_then(|at| {
            let elapsed = at.elapsed().as_secs_f32();
            (elapsed < 0.6).then_some(elapsed)
        });
        if self.date_switch_at.is_some() && switching.is_none() {
            self.date_switch_at = None;
        }

        let mut layer = div().size_full()
            // 点击绳子以外的空白处收起绳子；点在卡片/按钮上时由它们先吞掉按下事件。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // 底栏胶囊由根层接管；分类管理面板的行用列表自身的命中区域。
                    let px_now = event.position.x.as_f32();

                    // 胶囊的按下靠「悬停到哪颗」判定（悬停在胶囊上时会记 hovered_pill），不靠算坐标。
                    if !this.cat_manager && this.pill_drag.is_none() {
                        if let Some(id) = this.hovered_pill {
                            this.pill_drag_start(id, px_now, cx);
                            return;
                        }
                    }
                    // 点搜索框以外的地方：清掉搜索框焦点，空格才能回到「预览」。
                    let inside_search = {
                        let b = SEARCH_BOUNDS.lock().unwrap();
                        b.map(|(x, y, w, h)| {
                            let px = event.position.x.as_f32();
                            let py = event.position.y.as_f32();
                            px >= x && px <= x + w && py >= y && py <= y + h
                        })
                        .unwrap_or(false)
                    };
                    if !inside_search && this.search_focused {
                        this.search_focused = false;
                        crate::platform::esc_hook::set_search_focused(false);
                        window.blur(cx);
                    }
                    // 分类管理面板自行处理内外点击，不让根层关闭下一层。
                    if this.cat_manager {
                        return;
                    }
                    // 「添加到分类」弹窗：同上（Esc 也关它，见 take_escape 那条链）。
                    if this.cat_pick.is_some() {
                        let inside = this
                            .cat_pick_bounds
                            .map(|bounds| bounds.contains(&event.position))
                            .unwrap_or(true);
                        this.swallow_blank = false;
                        if !inside {
                            this.close_cat_pick(cx);
                        }
                        return;
                    }
                    // 右键菜单打开时：点菜单里交给行自己，点外面收起菜单，
                    // 这一下不再传给卡片（否则会顺手复制/开预览）。
                    if this.menu.is_some() {
                        let inside = this
                            .menu_bounds
                            .map(|bounds| bounds.contains(&event.position))
                            .unwrap_or(false);
                        this.swallow_blank = false;
                        if !inside {
                            this.close_menu(cx);
                        }
                        return;
                    }
                    // 编辑浮层打开时：点外面关闭（不保存），点里面保持。
                    if this.editing.is_some() {
                        // 范围还没算出来（刚在同一帧打开）时视为在内部，避免这次点击顺手把编辑关掉。
                        let inside = this
                            .editor_bounds
                            .map(|bounds| bounds.contains(&event.position))
                            .unwrap_or(true);
                        this.swallow_blank = false;
                        if !inside {
                            this.close_editor(cx);
                        }
                        return;
                    }
                    // 预览打开时：只按「点击位置是否在预览卡片范围内」判断。
                    // 这样卡片、按钮等会先设置 swallow_blank 的目标也不会挡住关闭；
                    // 点在预览卡片内部则保持预览与原有交互。
                    if this.preview.is_some() {
                        let inside = this
                            .preview_bounds
                            .map(|bounds| bounds.contains(&event.position))
                            .unwrap_or(false);
                        // 清掉子元素在按下阶段留下的标记，避免影响下一次点击。
                        this.swallow_blank = false;
                        if !inside {
                            this.close_preview(cx);
                        }
                        return;
                    }
                    // 备注条开着：点外面只收条（不关绳子），点里面照旧。
                    if this.note_target.is_some() {
                        let inside = this
                            .note_bounds
                            .map(|bounds| bounds.contains(&event.position))
                            .unwrap_or(false);
                        let blank = this.swallow_blank;
                        this.swallow_blank = false;
                        if !inside && !blank {
                            this.close_note(cx);
                        }
                        return;
                    }
                    if this.swallow_blank {
                        this.swallow_blank = false;
                        return;
                    }
                    // 走 hide_rope（与快捷键/托盘/Esc/点外部同一个入口）：它有收起动画，
                    // 并且会把「意图位」置成关。直接 hide_window 会跳过动画、还把意图位留成“开着”，
                    // 下一次按快捷键就变成「再关一次」，快捷键看着像失灵。
                    if let Ok(hwnd) = crate::platform::win_frame::hwnd_of(window) {
                        crate::platform::win_frame::hide_rope(hwnd);
                    }
                }),
            )
            // 右键：卡片自己先开菜单（会置 swallow_blank）；其余位置右键只收起菜单，
            // 预览/编辑开着时不动它们。
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                    if this.swallow_blank {
                        this.swallow_blank = false;
                        return;
                    }
                    if this.preview.is_some() || this.editing.is_some() {
                        return;
                    }
                    if this.menu.is_some() {
                        this.close_menu(cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    // 右键松手：拖拽中就收尾归类（不弹菜单）；点按（没进入拖拽）才弹菜单。
                    // 用户 2026-11-26：以前长按不动弹菜单、拖拽被顶掉，现在长按就是拖拽。
                    let Some((id, _, at, _, moved)) = this.cat_drag_card else {
                        return;
                    };
                    if crate::line::category::right_up_action(moved)
                        == crate::line::category::RightUp::FinishDrag
                    {
                        this.finish_cat_drag(cx);
                    } else {
                        // 按下不到 250ms 且没动就松手：这算右键点击。
                        this.cat_drag_card = None;
                        this.drag_anim = None;
                        this.open_menu(id, at, cx);
                    }
                    this.swallow_blank = true;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    // 底栏胶囊 / 管理面板的行拖完松手：真拖过就重排落库，没拖就交给各自的 on_click。
                    if this.pill_drag.is_some() {
                        this.finish_pill_drag(cx);
                        return;
                    }
                    if this.cat_row_drag.is_some() {
                        this.finish_cat_row_drag(cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                // 底栏胶囊拖拽排序：按住了就整段 mouse_move 都归它。
                if this.pill_drag.is_some() {
                    this.update_pill_drag(event.position.x.as_f32(), cx);
                    return;
                }
                // 分类管理面板里的行拖拽：同理。
                if this.cat_row_drag.is_some() {
                    this.update_cat_row_drag(event.position.y.as_f32(), cx);
                    return;
                }
                // 右键按在卡上（还没到长按阈值也算）：整段 mouse_move 都归它，
                // 免得落到下面的左键拖出逻辑里去。
                if this.cat_drag_card.is_some() {
                    this.update_cat_drag(event.position, cx);
                    return;
                }
                // 浮层开着时这一层根本不做拖出：打开浮层的那一下就武装过 drag_origin，
                // 在稿纸里框选文字时鼠标一动就会被当成拖文件，启动 OLE 模态循环 → 卡死。
                if this.editing.is_some()
                    || this.preview.is_some()
                    || this.menu.is_some()
                {
                    this.drag_origin = None;
                    return;
                }
                let Some((id, start)) = this.drag_origin else {
                    return;
                };
                // 左键已松开：这次按下不算拖出。
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag_origin = None;
                    return;
                }
                let dx = (event.position.x - start.x).as_f32().abs();
                let dy = (event.position.y - start.y).as_f32().abs();
                if dx.max(dy) < 6.0 {
                    return;
                }
                this.drag_origin = None;
                let paths: Vec<std::path::PathBuf> = this
                    .items
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| match item.kind {
                        clipboard::Kind::File => item.files.clone(),
                        clipboard::Kind::Image => item.image_path.iter().cloned().collect(),
                        // 文字 / 链接 / 颜色卡拖出时先写一个临时文件，再走系统拖拽。
                        _ => temp_text_file(item).into_iter().collect(),
                    })
                    .unwrap_or_default();
                if paths.is_empty() {
                    return;
                }
                // OLE 拖拽是模态循环，不能在事件派发中途直接进入，交给 defer 在本次派发结束后启动。
                this.dragged = true;
                // 开始拖出：这次点击不算单击复制。
                this.pending_copy.remove(&id);
                cx.defer_in(window, move |_this, window, cx| {
                    match crate::platform::drag_out::begin_file_drag(window, &paths) {
                        Ok(dropped) => eprintln!("DRAG out id={id} dropped={dropped}"),
                        Err(err) => eprintln!("拖出失败：{err}"),
                    }
                    cx.notify();
                });
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                // 预览打开时滚轮只作用于预览正文（正文区自己吃掉滚动），不翻页；
                // 编辑浮层同理。淡出阶段也不翻页，避免收尾时页码乱跳。
                if this.preview.is_some()
                    || this.preview_closing.is_some()
                    || this.editing.is_some()
                    || this.menu.is_some()
                {
                    return;
                }
                let delta = match event.delta {
                    ScrollDelta::Lines(point) => point.y,
                    ScrollDelta::Pixels(point) => point.y.as_f32() / 40.0,
                };
                this.scroll_accum += delta;
                if this.scroll_accum.abs() < 1.0 {
                    return;
                }
                // 滚轮向下（负值）翻到下一页，向上回上一页。
                let step = if this.scroll_accum > 0.0 { -1 } else { 1 };
                this.scroll_accum = 0.0;
                let smooth = app_state::read(cx).settings.scroll_mode == "smooth";
                this.turn_page(step, smooth, cx);
            }))
            .child(rope_element(rgb(0xAC9E9D)))
            // 从资源管理器拖文件进来：直接上绳成文件卡（P1 拖入）。
            .can_drop(|value, _window, _cx| value.downcast_ref::<ExternalPaths>().is_some())
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                let files = paths.paths().to_vec();
                if clipboard::add_files(&files) {
                    this.items = clipboard::store().lock().unwrap().clone();
                    this.front_id = this.items.iter().find(|item| item.topped_at.is_none()).map(|item| item.id);
                    this.drop_in = this
                        .front_id
                        .map(|id| (id, std::time::Instant::now()));
                    cx.notify();
                }
            }));
        // 分页 + 平滑滚动：按当前位移算首张可见卡，只渲染窗口附近的卡。
        let pages = ((visible_items.len() + max_cards - 1) / max_cards).max(1);
        let page = self.page.min(pages - 1);
        if page != self.page {
            self.page = page;
        }
        self.page_size = max_cards;
        if !needle.is_empty() && self.hit_step != 0 {
            let hits: Vec<_> = visible_items.iter().enumerate().filter_map(|(index, item)| {
                item.map(|item| {
                    let text = self.search_deep.get(&item.id).and_then(Option::as_deref).unwrap_or(&item.text);
                    let count = search::ranges(text, &needle).len()
                        + item.note.as_deref().map_or(0, |note| search::ranges(note, &needle).len())
                        + item.files.iter().map(|file| search::ranges(&file.to_string_lossy(), &needle).len()).sum::<usize>();
                    (index, item.id, count.max(1))
                })
            }).collect();
            let step = std::mem::take(&mut self.hit_step);
            if let Some((index, id, hit)) = search::navigate(&hits, self.hit_focus, step) {
                self.hit_focus = Some((id, hit));
                if index / max_cards != self.page { self.jump_pending = Some(id); }
            }
        }
        if let Some(id) = self.jump_pending.take() {
            if let Some(index) = visible_items.iter().position(|slot| slot.is_some_and(|item| item.id == id)) {
                let target = index / max_cards;
                if target != self.page && !prefs.reduced_motion {
                    self.page = target;
                    self.scroll_target = (target * max_cards) as f32 * pitch;
                    self.scroll_from = self.scroll_offset;
                    self.scroll_to = self.scroll_target;
                    self.scroll_anim_start = Some(Instant::now());
                    self.scroll_animating = true;
                    self.scroll_duration = 0.24;
                    self.wind.stop();
                    cx.notify();
                    self.top_flash = Some((id, Instant::now() + std::time::Duration::from_millis(240), true));
                } else {
                    self.page = target;
                    self.scroll_animating = false;
                    self.wind.stop();
                    self.top_flash = Some((id, Instant::now(), false));
                }
            }
        }
        let page = self.page;
        let flash = self.top_flash.and_then(|(id, at, cross)| Instant::now().checked_duration_since(at).map(|d| (id, d.as_secs_f32(), cross)));
        let transition_limit = if prefs.reduced_motion { 0.2 } else if self.top_collapsed { exit_time + 0.10 } else { 0.18 + 0.026 * max_cards as f32 };
        if transition.is_some_and(|t| t >= transition_limit) { self.top_transition = None; }
        if flash.is_some_and(|(_, t, _)| t >= if prefs.reduced_motion { 0.42 } else { 0.52 }) { self.top_flash = None; }
        if self.top_flash.is_some() || self.top_transition.is_some() {
            self.frames.request(window, cx);
        }
        // 动画结束后把位移对齐到当前页，避免筛选变化后残留越界。
        if !self.scroll_animating {
            self.scroll_target = (page * max_cards) as f32 * pitch;
            self.scroll_offset = self.scroll_target;
        }
        let offset = self.scroll_offset;
        let first = ((offset / pitch).floor().max(0.0) as usize).saturating_sub(1);
        // 新卡片落绳动画进度：0.22 秒内从上方滑入。
        let drop_in = self.drop_in.and_then(|(id, start)| {
            let progress = (start.elapsed().as_secs_f32() / 0.22).clamp(0.0, 1.0);
            if progress >= 1.0 {
                None
            } else {
                Some((id, 1.0 - (1.0 - progress).powi(3)))
            }
        });
        if self.drop_in.is_some() && drop_in.is_none() {
            self.drop_in = None;
        }
        let mut card_centers: HashMap<u64, Point<Pixels>> = HashMap::new();
        // 一页卡片实际占宽（n 张卡 + n−1 个间隙）。
        let used_w = max_cards.saturating_sub(1) as f32 * pitch + cs(180.).as_f32();
        // 卡片块在舞台里居中：舞台比整页宽时多出来的空隙平均分到左右，
        // 但裁切边界始终是舞台边（离屏幕 10px），所以滚动时卡片能一直滑到屏幕边。
        let block_inset = ((stage_w - used_w) / 2.0).max(0.0);
        let row_start = EDGE_PAD;
        // 正在被拖拽归类的卡片 id：本体不跟手（重绘整棵树太贵），只抬起 + 强调色环。
        let drag_id = self
            .cat_drag_card
            .filter(|(_, _, _, _, moved)| *moved)
            .map(|(id, _, _, _, _)| id);
        let mut cards_surface = div()
            .absolute()
            .left(px(row_start))
            .top(px(0.))
            .w(px(stage_w))
            .h_full()
            .overflow_hidden();
        let slide_now = Instant::now();
        let mut sliding_controls = false;
        let mut page_hit_count = 0;
        if !needle.is_empty() && self.search_hits.is_some() {
            let near = || visible_items.iter().skip(first).take(max_cards + 2).flatten();
            self.search_deep.retain(|id, _| near().any(|item| item.id == *id));
            let deep_ids: Vec<_> = near()
                .filter(|item| matches!(item.kind, clipboard::Kind::Text | clipboard::Kind::Link)
                    && !self.search_deep.contains_key(&item.id))
                .map(|item| item.id).collect();
            if !deep_ids.is_empty() {
                for &id in &deep_ids { self.search_deep.insert(id, None); }
                let epoch = self.search_epoch;
                let needle = needle.clone();
                cx.spawn(async move |this, cx| {
                    let results = cx.background_executor().spawn(async move {
                        deep_ids.into_iter().map(|id| {
                            let text = clipboard::full_text(id).filter(|text| !search::ranges(text, &needle).is_empty());
                            (id, text)
                        }).collect::<Vec<_>>()
                    }).await;
                    let _ = this.update(cx, |view, cx| {
                        if view.search_epoch == epoch {
                            for (id, text) in results {
                                if let Some(slot) = view.search_deep.get_mut(&id) { *slot = text; }
                            }
                            cx.notify();
                        }
                    });
                }).detach();
            }
        }
        for (index, item) in visible_items.iter().enumerate().skip(first).take(max_cards + 2) {
            let Some(item) = *item else {
                let x = px(block_inset + pitch * index as f32 - offset);
                let y = hanging_card_y((px(row_start) + x + cs(90.)).as_f32(), width);
                let opacity = transition.map_or(1., |t| if prefs.reduced_motion { t / 0.2 } else { (t - exit_time) / 0.10 }).clamp(0., 1.);
                cards_surface = cards_surface.child(super::top::envelope(&topped, point(x, y), opacity, lang, palette, clip_style, cx));
                continue;
            };
            // x 相对裁剪容器；绳子下垂按窗口绝对位置算。
            // 风动位移叠在格位上：静止时恒为 0，平滑滚动期间才有值。
            // 槽位按「本页锚点」算：绝对序号从第二页起会超出槽位容量，取到的就是 0（只有第一页有风）。
            let wind_slot = slot_of(index, self.wind_anchor);
            let wind_dx = self.wind.dx(wind_slot);
            // 反馈动效的槽位：从本屏最左边那张算起（错开效果从左向右扫）。
            let jolt_slot = index.saturating_sub(first);
            let (mut jolt_dx, mut jolt_dy) = self.jolt.delta(jolt_slot, item.id);
            // 互斥：正在落绳（写 top）或正被拖拽（手指拿着）的卡不参与反馈动效。
            let dropping = drop_in.map(|(id, _)| id) == Some(item.id);
            if dropping || drag_id == Some(item.id) {
                jolt_dx = 0.0;
                jolt_dy = 0.0;
            }
            let retiring = exiting && item.topped_at.is_some();
            let reveal = if retiring {
                let delay = exit_count.saturating_sub(index + 1) as f32 * 0.022;
                1. - ((transition.unwrap_or_default() - delay) / 0.14).clamp(0., 1.)
            } else if item.topped_at.is_some() {
                transition.map_or(1., |t| ((t - if prefs.reduced_motion { 0. } else { index.min(max_cards) as f32 * 0.026 }) / if prefs.reduced_motion { 0.2 } else { 0.18 }).clamp(0., 1.))
            } else { 1. };
            let flash = flash.filter(|(id, _, _)| *id == item.id);
            let x = px(block_inset) + px(pitch * index as f32) - px(offset) + px(wind_dx + jolt_dx)
                - px(if prefs.reduced_motion || retiring { 0. } else { 18. * (1. - reveal).powi(3) });
            let center = px(row_start) + x + cs(90.);
            let row_y = hanging_card_y(center.as_f32(), width);
            // 新卡片落绳位移 + 风动上下飘 + 反馈动效微抬（dy 为负 = 被抬起来）。
            let mut y = row_y + px(self.wind.dy(wind_slot) + jolt_dy);
            if retiring { y -= px(18. * (1. - reveal)); }
            if !prefs.reduced_motion {
                if let Some((_, t, cross)) = flash {
                    y -= px(if cross { 8. * (1. - t / 0.16).max(0.).powi(3) } else { 6. * (1. - t / 0.14).max(0.) });
                }
            }
            // 右键菜单的目标：抬起 2px，配合同一帧传给 card 的强调色阴影环。
            let menu_target = self.menu.map(|menu| menu.id) == Some(item.id);
            if menu_target {
                y = y - px(2.);
            }
            // 拖拽中的卡：比悬停再抬一点 + 强调色环 + 光环扩散（行外那圈在拖拽层画）。
            let drag_target = drag_id == Some(item.id);
            if drag_target {
                y = y - px(crate::line::category::DRAG_LIFT);
            }
            if let Some((drop_id, progress)) = drop_in {
                if drop_id == item.id {
                    y = y - px(36.) * (1.0 - progress);
                }
            }
            // 切日期段：新那一排整排从上方 36px 落下来，每张错开 30ms（从左往右）。
            if let Some(elapsed) = switching {
                let delay = 0.03 * jolt_slot as f32;
                let progress = ((elapsed - delay) / 0.22).clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - progress).powi(3);
                y = y - px(36.0 * (1.0 - eased));
            }
            // 命中层覆盖上浮前后的范围，纸卡上移不会把贴着下沿的鼠标甩出去。
            let hover_lift = px(6.);
            let hover_top = y - hover_lift;
            if self.hovered == Some(item.id) {
                y = hover_top;
            }
            // 记下这张卡在窗口里的位置：备注弹窗要贴着它下方弹。
            self.card_bounds.insert(
                item.id,
                Bounds {
                    origin: point(px(row_start) + x, y),
                    size: size(cs(180.), cs(204.)),
                },
            );
            let press_item = (*item).clone();
            let on_press = cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.swallow_blank = true;
                // 浮层（稿纸/预览/菜单）盖在卡片上时，卡片自己不接鼠标：occlude 理论上
                // 已经拦住了，这里再兜一层，绝不在浮层后面武装拖出或开编辑。
                if this.editing.is_some() || this.preview.is_some() || this.menu.is_some() {
                    return;
                }
                // Ctrl / Shift + 点击 = 多选，不复制也不拖出。
                if this.multi || event.modifiers.control || event.modifiers.shift {
                    this.skip_card_click = true;
                    this.pending_copy.remove(&press_item.id);
                    this.drag_origin = None;
                    if event.click_count == 1 {
                        this.multi = true;
                        this.select_card(press_item.id, event.modifiers.shift);
                    }
                    cx.notify();
                    return;
                }
                // 所有类型都支持拖出：文件/图片用真实路径，文字卡生成临时文件。
                // 失效文件卡不拖（源文件已经不在了）。
                this.drag_origin = if item_missing(&press_item) {
                    None
                } else {
                    Some((press_item.id, event.position))
                };
                // 双击文字类卡片进入编辑。
                if event.click_count == 2
                    && matches!(
                        press_item.kind,
                        clipboard::Kind::Text | clipboard::Kind::Link | clipboard::Kind::Color
                    )
                {
                    this.begin_edit_full(press_item.id, window, cx);
                    cx.notify();
                }
            });
            let hover_id = item.id;
            // 右键：开这张卡的菜单；同一张卡再右键一次收起（右键是开关）。
            let menu_id = item.id;
            let on_right = cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                if this.menu.map(|menu| menu.id) == Some(menu_id) {
                    this.close_menu(cx);
                    this.swallow_blank = true;
                    return;
                }
                // 右键按下先什么都不做，只记一笔：松手时按「按了多久 / 动了多远」分流——
                // 点按（<250ms 且没动）弹菜单，长按（满 250ms）或移动 >6px 进拖拽归类。
                // 用户 2026-11-26：以前按住不动满 250ms 就弹菜单，长按拖拽根本用不上。
                this.cat_drag_card = Some((
                    menu_id,
                    std::time::Instant::now(),
                    event.position,
                    event.position,
                    false,
                ));
                // 满 250ms 还按着且没动：直接算拖拽，并播「拎起来」动效（卡片抬起 + 强调色环）。
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(
                            crate::line::category::RIGHT_HOLD_MS as u64,
                        ))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        let armed = view
                            .cat_drag_card
                            .map(|(id, _, _, _, moved)| id == menu_id && !moved)
                            .unwrap_or(false);
                        if armed {
                            view.arm_cat_drag(cx);
                        }
                    });
                })
                .detach();
                // 真的开了菜单才报“这一下归我”，否则让根层去处理（比如预览开着时右键无效）。
                this.swallow_blank = this.menu.is_some();
            });
            let on_hover = cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && window.is_window_hovered() && this.hovered != Some(hover_id) {
                    this.hovered = Some(hover_id);
                    cx.notify();
                } else if !*hovered && this.hovered == Some(hover_id) {
                    this.hovered = None;
                    cx.notify();
                }
            });
            let show_actions = !self.multi && self.hovered == Some(item.id) && !drag_target;
            let number = index + 1 - usize::from(stack);
            let binding = quick.as_ref().and_then(|(keys, registered)| {
                (number <= 9 && registered[number - 1]).then(|| format!("{} · {}", keys[number - 1], crate::shell::i18n::t(lang, "quick_paste")))
            });
            let (corner_push, pin_right, moving) = self.card_slides.entry(item.id).or_default().update(
                show_actions,
                item.topped_at.is_some(),
                item.pinned,
                slide_now,
                prefs.reduced_motion || self.multi || (binding.is_none() && item.topped_at.is_none()),
            );
            sliding_controls |= moving;
            // 键帽及图钉滑出按钮的命中区后，才让对应按钮接收点击。
            let actions = if show_actions {
                let preview_id = item.id;
                let remove_id = item.id;
                let pin_id = item.id;
                let pinned = item.pinned;
                // 左下角 ✎ 只给文字/链接/颜色卡（图片、文件没有正文可改）。
                // 正文不在这里取：卡上只有 preview 摘要，全文要到点下去的那一刻再问数据层
                // （begin_edit_full），否则每次悬停重绘都会白读一遍库。
                let edit_id = item.id;
                let editable = matches!(
                    item.kind,
                    clipboard::Kind::Text | clipboard::Kind::Link | clipboard::Kind::Color
                );
                // 悬停图标：白色小圆包住图标，带一点投影。
                let icon = |glyph: &'static str| {
                    div()
                        .w(px(24.))
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(0xFFFFFF))
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.))
                        .shadow_sm()
                        .text_xs()
                        .text_color(palette.ink_soft)
                        .hover(|s| s.bg(rgb(0xFBE9E6)).text_color(palette.accent))
                        .cursor_pointer()
                        .child(glyph)
                };
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        icon("⌕")
                            .absolute()
                            .left(px(4.))
                            .top(px(4.))
                            .id(ElementId::Name(format!("act-preview-{preview_id}").into()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _event, _window, _cx| {
                                    this.skip_card_click = true;
                                    this.swallow_blank = true;
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.skip_card_click = true;
                                this.preview_card(preview_id, cx);
                            })),
                    )
                    // 左下角 ✎ 编辑：与双击、右键菜单「编辑内容」同一个入口；
                    // 图片/文件卡没有正文可改，这一角也就不画。
                    .child(if editable {
                        icon("✎")
                            .absolute()
                            .left(px(4.))
                            .bottom(px(4.))
                            .id(ElementId::Name(format!("act-edit-{edit_id}").into()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _event, _window, _cx| {
                                    this.skip_card_click = true;
                                    this.swallow_blank = true;
                                }),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.skip_card_click = true;
                                this.begin_edit_full(edit_id, window, cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    })
                    .children((binding.is_none() || 8. + 28. * corner_push >= 28.).then(|| {
                        icon("✕")
                            .opacity(if binding.is_some() { (28. * corner_push - 20.) / 8. } else { 1. })
                            .absolute()
                            .right(px(4.))
                            .top(px(4.))
                            .id(ElementId::Name(format!("act-remove-{remove_id}").into()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _event, _window, _cx| {
                                    this.skip_card_click = true;
                                    this.swallow_blank = true;
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.skip_card_click = true;
                                clipboard::remove_item(remove_id);
                                this.items.retain(|item| item.id != remove_id);
                                if this.hovered == Some(remove_id) {
                                    this.hovered = None;
                                }
                                cx.notify();
                            }))
                    }))
                    .children((pin_right >= 28.).then(|| {
                        icon(if pinned { "★" } else { "☆" })
                            .opacity((pin_right - 28.) / 4.)
                            .absolute()
                            .right(px(4.))
                            .bottom(px(4.))
                            .bg(if pinned { palette.accent } else { rgb(0xFFFFFF) })
                            .text_color(if pinned { rgb(0xFFFFFF) } else { palette.ink_soft })
                            .id(ElementId::Name(format!("act-pin-{pin_id}").into()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _event, _window, _cx| {
                                    this.skip_card_click = true;
                                    this.swallow_blank = true;
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.skip_card_click = true;
                                let new_state = clipboard::toggle_pin(pin_id);
                                if let Some(item) = this.items.iter_mut().find(|item| item.id == pin_id) {
                                    item.pinned = new_state;
                                }
                                cx.notify();
                            }))
                    }))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            // 牛皮标签占 y 8–26：正文原来从 14 起，第一行直接压在标签上（字叠字）。
            // 标签款把正文下移到 30（标签底 26 + 4 缝）；色带/淡染不占行，保持 14。
            let body_top = if app_state::read(cx).settings.category_card_style == "label" {
                30.
            } else {
                14.
            };
            let active_hit = self.hit_focus.filter(|(id, _)| *id == item.id).map(|(_, hit)| hit);
            let body_text = self.search_deep.get(&item.id).and_then(Option::as_deref).unwrap_or(&item.text);
            let spans = search::ranges(body_text, &needle);
            let cols = (cs(156.).as_f32() / card_font(13.).as_f32()) as usize;
            let hit = match active_hit { Some(i) => spans.get(i), None => spans.first() };
            let summary_spans = search::ranges(&item.text, &needle);
            let inline = summary_spans.get(active_hit.unwrap_or(0)).is_some_and(|hit| {
                let prefix = &item.text[..hit.end];
                prefix.chars().count() <= cols * 7 && prefix.lines().count() <= 7
            });
            let snippet = hit.filter(|_| !inline);
            let shown = snippet.map_or_else(|| item.text.clone(), |hit| search::snippet(body_text, hit, cols * 3));
            let body = match item.kind {
                // 文字卡：按设计稿留 14/12 的内边距，超出卡片直接裁掉。
                clipboard::Kind::Text => {
                    let text_body = div()
                        .pt(cs(body_top))
                        .px(cs(12.))
                        .size_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .max_h(if snippet.is_some() { card_font(13.) * 4.35 } else { cs(204. - body_top) })
                                .text_size(card_font(13.))
                                .line_height(card_font(13.) * 1.45)
                                .text_color(palette.ink)
                                .overflow_hidden()
                                .child(search::marked(shown, &needle, active_hit.map(|hit| if snippet.is_some() { 0 } else { hit }), amber)),
                        );
                    text_body.into_any_element()
                }
                // 链接卡：favicon 块 + 站点名 + 原始 URL。
                clipboard::Kind::Link => {
                    let host = truncate_chars(&link_host(&item.text), 24);
                    div()
                        .pt(px(body_top))
                        .px(px(12.))
                        .size_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .w(px(22.))
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgb(0xFBE9E6))
                                .rounded_tl(rs(7.))
                                .rounded_tr(rs(7.))
                                .rounded_bl(rs(7.))
                                .rounded_br(rs(7.))
                                .text_xs()
                                .text_color(palette.accent)
                                .child("↗"),
                        )
                        .child(div().h(px(8.)))
                        .child(
                            div()
                                .text_sm()
                                .text_color(palette.ink)
                                .overflow_hidden()
                                .child(host),
                        )
                        .child(div().h(px(6.)))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x2B6CB0))
                                .overflow_hidden()
                                .child(search::marked(if let Some(hit) = hit { search::snippet(body_text, hit, 19) } else { truncate_chars(&item.text, 19) }, &needle, active_hit.map(|_| 0), amber)),
                        )
                        .into_any_element()
                }
                // 颜色卡：色块铺满卡面，底部留 34px 给来源；色值用深底白字压在色块上。
                clipboard::Kind::Color => {
                    let mut color_body = div().absolute().inset_0().overflow_hidden();
                    if let Some(color) = parse_hex_color(&item.text) {
                        color_body = color_body.child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .right(px(0.))
                                .top(px(0.))
                                .bottom(px(34.))
                                .bg(color)
                                .rounded_tl(rs(10.))
                                .rounded_tr(rs(10.)),
                        );
                    }
                    color_body
                        .child(
                            div()
                                .absolute()
                                .left(px(12.))
                                .bottom(px(42.))
                                .px(px(7.))
                                .py(px(2.))
                                .bg(rgba(0x141210D6))
                                .rounded_tl(rs(5.))
                                .rounded_tr(rs(5.))
                                .rounded_bl(rs(5.))
                                .rounded_br(rs(5.))
                                .text_xs()
                                .text_color(rgb(0xFFFFFF))
                                .child(search::marked(item.text.to_string(), &needle, active_hit, amber)),
                        )
                        .into_any_element()
                }
                clipboard::Kind::Image => {
                    // 图片卡实测文件不在了：置灰提示，不再画图。
                    if item_invalid(item) {
                        div()
                            .p_3()
                            .size_full()
                            .flex()
                            .items_center()
                            .text_sm()
                            .text_color(palette.ink_soft)
                            .child(crate::shell::i18n::t(lang, "image_missing"))
                            .into_any_element()
                    } else {
                        // 图片卡：缩略图铺满整张卡片，来源/收藏/编号浮在图片之上。
                        // 圆角必须画在 img 自己身上：gpui 的 overflow_hidden 只按矩形裁，
                        // 子元素不会跟着父级圆角走，只给容器圆角的话整张图还是方角。
                        match item.thumb_path.clone().or_else(|| item.image_path.clone()) {
                            Some(path) => div()
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .rounded_tl(rs(10.))
                                .rounded_tr(rs(10.))
                                .rounded_bl(rs(10.))
                                .rounded_br(rs(10.))
                                .child(
                                    img(path)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Cover)
                                        .rounded(rs(10.)),
                                )
                                .into_any_element(),
                            None => div().into_any_element(),
                        }
                    }
                }
                clipboard::Kind::File => {
                    // 文件卡：44×54 纸型图标（十族）+ 文件名 + 元信息；
                    // 首项是图片且解码出了缩略图时直接铺满（多选图片就是「首张铺满 + 堆叠」）。
                    let missing = item_missing(item);
                    let ink = if missing { palette.ink_soft } else { palette.ink };
                    // 缩略图：只有「文件卡但已经解码过首张图」才会有（来源文件还在时才算）。
                    let thumb = if missing {
                        None
                    } else {
                        item.thumb_path.clone().or_else(|| item.image_path.clone())
                    };
                    match thumb {
                        Some(path) => div()
                            .absolute()
                            .inset_0()
                            .overflow_hidden()
                            .rounded_tl(rs(10.))
                            .rounded_tr(rs(10.))
                            .rounded_bl(rs(10.))
                            .rounded_br(rs(10.))
                            .child(
                                img(path)
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Cover)
                                    .rounded(rs(10.)),
                            )
                            .into_any_element(),
                        None => {
                            // 图标：拿第一项的路径判族（目录优先于扩展名）。
                            let first = item.files.first();
                            let first_is_dir = item.first_is_dir();
                            let icon = match first {
                                Some(path) => fileicon::card_icon(path, first_is_dir),
                                None => fileicon::card_icon(std::path::Path::new("unknown"), false),
                            };
                            // 标题：第一项的文件名（文件夹就是文件夹名）。
                            let name = first
                                .and_then(|path| path.file_name())
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_else(|| {
                                    crate::shell::i18n::t(lang, "file").to_string()
                                });
                            // 元信息：替代原来那个「+N 个文件」，不再与吊牌重复报数。
                            let total = item.files.len();
                            let dirs = item.dir_count();
                            let meta = if total == 0 {
                                String::new()
                            } else if dirs == total {
                                crate::shell::i18n::count_label(lang, total, "folder")
                            } else if dirs == 0 {
                                crate::shell::i18n::count_label(lang, total, "file")
                            } else {
                                crate::shell::i18n::count_label(lang, total, "items")
                            };
                            // 稿：图标 44×54 水平居中 · top 46；文件名 11.5px 单行 148 宽；
                            // 图标↔文件名 8px；文件名↔元信息 4px；元信息 10px。
                            div()
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .absolute()
                                        .left(cs(90.) - px(fileicon::CARD_ICON_W / 2.))
                                        .top(cs(46.))
                                        .w(px(fileicon::CARD_ICON_W))
                                        .h(px(fileicon::CARD_ICON_H))
                                        .child(icon),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(cs(16.))
                                        .top(cs(108.))
                                        .w(cs(148.))
                                        .text_size(card_font(11.5))
                                        .text_color(ink)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(search::marked(name, &needle, active_hit, amber)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(cs(16.))
                                        .top(cs(126.))
                                        .w(cs(148.))
                                        .text_size(card_font(10.))
                                        .text_color(if missing {
                                            palette.accent
                                        } else {
                                            rgb(0x6B6763)
                                        })
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(if missing {
                                            crate::shell::i18n::t(lang, "missing").to_string()
                                        } else {
                                            meta
                                        }),
                                )
                                .into_any_element()
                        }
                    }
                }
            };
            // 点击卡片把内容写回剪贴板，并短暂显示「已复制」。
            let id = item.id;
            let on_click = cx.listener(move |this, event: &ClickEvent, _window, cx| {
                // 刚完成一次拖出：这次松手不算点击复制。
                if this.dragged {
                    this.dragged = false;
                    return;
                }
                // 双击交给编辑处理，不触发复制。
                if event.click_count() > 1 {
                    return;
                }
                // 点的是四角按钮时，不执行复制。
                if this.skip_card_click {
                    this.skip_card_click = false;
                    return;
                }
                // 复制要等一个双击间隔再落（queue_copy）：双击的第一下也算单击，
                // 当场复制就成了「想进编辑却把内容复制走」。
                this.queue_copy(id, event.position(), cx);
            });
            card_centers.insert(item.id, point(center, y + cs(75.)));
            // 分类标记与备注常驻展示。
            let note_style = crate::line::category::NoteStyle::from_key(
                &app_state::read(cx).settings.note_card_style,
            );
            let card_style = crate::line::category::CardStyle::from_key(
                &app_state::read(cx).settings.category_card_style,
            );
            let category_mark = item
                .category_id
                .and_then(|cid| self.categories.iter().find(|cat| cat.id == cid))
                .map(|cat| crate::line::category::card_mark(card_style, cat, palette, false));
            let note_id = item.id;
            let note_hovered = self.note_hovered == Some(note_id) && window.is_window_hovered();
            let note_count = item.note.as_deref().map_or(0, |note| search::ranges(note, &needle).len());
            let note_index = active_hit.and_then(|i| i.checked_sub(spans.len())).filter(|&i| i < note_count);
            let note_mark = item
                .note
                .as_deref()
                .filter(|body| !body.trim().is_empty())
                .map(|body| crate::line::note::card_note(note_style, body, palette, &needle, note_hovered, note_index))
                .map(|mark| {
                    // 点便签或票根直接打开备注弹窗。
                    mark.id(ElementId::Name(format!("note-mark-{note_id}").into()))
                        .cursor_pointer()
                        .when(note_count > 0, |mark| mark.on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                            let next = if *hovered && window.is_window_hovered() {
                                Some(note_id)
                            } else {
                                this.note_hovered.filter(|id| *id != note_id)
                            };
                            if next != this.note_hovered {
                                this.note_hovered = next;
                                cx.notify();
                            }
                        })))
                        // 按下阶段就得报「这一下归我」：票/票根画在卡片外面，
                        // 根层会把没主儿的按下当成空白点击，直接把绳子收起来。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _event, _window, _cx| {
                                this.skip_card_click = true;
                                this.swallow_blank = true;
                            }),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.skip_card_click = true;
                            this.swallow_blank = true;
                            this.open_note(note_id, window, cx);
                        }))
                        .into_any_element()
                });
            // 便签盖在正文上，票根先画以便卡片压住它的上缘。
            let (note_mark_for_card, note_mark_behind) = if note_style == crate::line::category::NoteStyle::Strip {
                (note_mark, None)
            } else {
                (None, note_mark)
            };
            // 多选堆叠：只画第一项，后面几项用两张「幽灵纸」露纸边，剩余数量写在绳上的红吊牌里。
            // 幽灵纸必须画在卡片之前（GPUI 没有 z-index，后画的压住先画的），
            // 而且必须是卡片的**兄弟**节点：写进卡片子层会盖住正文。
            let stack_rest = if item.kind == clipboard::Kind::File {
                item.files.len().saturating_sub(1)
            } else {
                0
            };
            if stack_rest >= 1 {
                for (dx, dy) in [(9.0, 8.0), (5.0, 4.0)] {
                    cards_surface = cards_surface.child(
                        div()
                            .absolute()
                            .left(x + cs(dx))
                            .top(y + cs(dy))
                            .w(cs(180.))
                            .h(cs(204.))
                            // 两层叠出 1px 描边：直接画 border 会改尺寸。
                            .bg(rgb(0xE3D9CF))
                            .rounded_tl(rs(10.))
                            .rounded_tr(rs(10.))
                            .rounded_bl(rs(10.))
                            .rounded_br(rs(10.))
                            // 幽灵纸不画阴影：两层 shadow 叠在卡片右侧会拉出一条灰带（稿的「实现红线」）。
                            .child(
                                div()
                                    .absolute()
                                    .left(px(1.))
                                    .top(px(1.))
                                    .w(cs(178.))
                                    .h(cs(202.))
                                    .bg(rgb(0xFBF7F2))
                                    .rounded_tl(rs(9.))
                                    .rounded_tr(rs(9.))
                                    .rounded_bl(rs(9.))
                                    .rounded_br(rs(9.)),
                            ),
                    );
                }
            }
            if let Some(mark) = note_mark_behind {
                cards_surface = cards_surface.child(
                    // 这层必须跟卡片同尺寸：票根和便签用的是 left/right 对边定位，
                    // 零尺寸的容器会把它们算成 0 宽（票根直接看不见）。
                    div()
                        .absolute()
                        .left(x)
                        .top(y)
                        .w(cs(180.))
                        .h(cs(204.))
                        .child(mark),
                );
            }
            let top_button = (!self.multi && (item.topped_at.is_some() || show_actions)).then(|| {
                let id = item.id;
                let active = item.topped_at.is_some();
                div().id(("top-card", id)).absolute().right(px(pin_right))
                    .bottom(px(4.)).size(px(22. + 2. * corner_push)).rounded_full()
                    .bg(if active { rgb(super::top::AMBER) } else { rgb(0xFFFFFF) }).shadow_sm()
                    .flex().items_center().justify_center().cursor_pointer()
                    .child(super::top::pin_glyph(12., if active { rgb(0xFFFFFF) } else { rgb(super::top::AMBER) }))
                    .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, _| { view.skip_card_click = true; view.swallow_blank = true; }))
                    .on_click(cx.listener(move |view, _, _, cx| { cx.stop_propagation(); view.skip_card_click = false; view.change_top(&[id], !active, false, cx); }))
                    .into_any_element()
            });
            let extra_path = item.files.iter().flat_map(|path| {
                let text = path.to_string_lossy().into_owned();
                search::ranges(&text, &needle).into_iter().map(move |range| search::snippet(&text, &range, 24))
            }).collect::<Vec<_>>();
            let count = spans.len() + note_count + extra_path.len();
            if index / max_cards == page { page_hit_count += count; }
            let file_index = active_hit.and_then(|i| i.checked_sub(spans.len() + note_count));
            let strip = if item.kind == clipboard::Kind::Image { hit.map(|hit| search::snippet(body_text, hit, 24)) }
                else if item.kind == clipboard::Kind::File { extra_path.get(file_index.unwrap_or(0)).cloned() }
                else { None };
            let body = if let Some(text) = strip {
                div().absolute().inset_0().child(body).child(
                div().absolute().left(cs(8.)).right(cs(8.)).bottom(cs(26.)).h(cs(24.))
                    .overflow_hidden().px(cs(5.)).rounded(rs(4.)).bg(palette.card).text_color(palette.ink)
                    .text_size(card_font(11.)).child(search::marked(text, &needle, active_hit.map(|_| 0), amber))
                ).into_any_element()
            } else { body };
            let paper = card(
                palette,
                clip_style,
                item.id,
                number,
                self.multi,
                binding,
                (count > 0).then_some((count, spans.len() > summary_spans.len(), active_hit.is_some())),
                corner_push,
                px(0.),
                y - hover_top,
                body,
                actions,
                // 关掉「显示来源信息」时卡片不画来源（采集侧也不再记录）。
                if prefs.show_source {
                    item.source.clone()
                } else {
                    None
                },
                if prefs.show_source {
                    item.source_icon.clone()
                } else {
                    None
                },
                self.copied.get(&item.id).map(|at| at.elapsed().as_secs_f32()),
                crate::shell::i18n::t(lang, "copied"),
                palette.accent,
                self.selected.contains(&item.id),
                self.hovered == Some(item.id),
                item.pinned,
                item.topped_at.is_some(),
                top_button,
                flash.map(|(_, t, _)| (t, prefs.reduced_motion)),
                item_invalid(item),
                on_press,
                on_right,
                on_click,
                // 抬起量（风动 + 反馈动效）：阴影跟着散开，卡片才像被抬离绳面。
                (-(self.wind.dy(index) + jolt_dy)).max(0.0),
                menu_target || drag_target,
                category_mark,
                note_mark_for_card,
            );
            // 让悬停监听与纸卡点击分属两个元素，按四角按钮时不会丢掉悬停。
            cards_surface = cards_surface.child(
                div()
                    .id(ElementId::Name(format!("card-hover-{hover_id}").into()))
                    .absolute()
                    .left(x)
                    .top(hover_top)
                    .w(cs(180.))
                    .h(cs(204.) + hover_lift)
                    .on_hover(on_hover)
                    // 从窗口外回到原卡片时，GPUI 可能保留上次的元素命中状态。
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        if window.is_window_hovered() && this.hovered != Some(hover_id) {
                            this.hovered = Some(hover_id);
                            cx.notify();
                        }
                    }))
                    .opacity(reveal)
                    .child(paper),
            );
            // 计数吊牌：卡外右上方（left 136 / top −30），骑在卡片上沿外侧 ——
            // 卡里四个角全被占了（色带 / 编号 / 悬停 ✕ / 来源徽标），塞进去只能压正文。
            // 画在卡片之后：吊牌是「挂上去的」，必须压在卡边之上。
            if let Some(badge) = stack_badge(stack_rest + 1) {
                const ROPE: u32 = 0xAC9E9D;
                cards_surface = cards_surface.child(
                    div()
                        .absolute()
                        .left(x + cs(TAG_LEFT + TAG_W) - px(TAG_W))
                        .top(y + px(TAG_TOP))
                        .w(px(TAG_W))
                        .h(px(TAG_H))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(palette.accent)
                        .rounded_tl(rs(6.))
                        .rounded_tr(rs(6.))
                        .rounded_bl(rs(6.))
                        .rounded_br(rs(6.))
                        .shadow_md()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .child(badge),
                        )
                        // 穿孔：吊牌顶部正中一颗 4×4 的绳色圆（绳子从这里穿进去）。
                        .child(
                            div()
                                .absolute()
                                .left(px(18.))
                                .top(px(3.))
                                .w(px(4.))
                                .h(px(4.))
                                .bg(rgb(ROPE))
                                .rounded_tl(rs(9.))
                                .rounded_tr(rs(9.))
                                .rounded_bl(rs(9.))
                                .rounded_br(rs(9.)),
                        )
                        // 细绳：吊牌下沿往下 6px，正好接到卡片上沿（缺了这 6px 吊牌就是浮着的）。
                        .child(
                            div()
                                .absolute()
                                .left(px(19.5))
                                .top(px(TAG_H))
                                .w(px(1.))
                                .h(px(TAG_THREAD))
                                .bg(rgb(ROPE)),
                        ),
                );
            }
        }
        self.card_slides.retain(|id, _| self.card_bounds.contains_key(id));
        if self.hovered.is_some_and(|id| !self.card_bounds.contains_key(&id)) {
            self.hovered = None;
        }
        layer = layer.child(cards_surface);
        let compact = fold::board_left(width.as_f32()) < 132.;
        let target_push = if topped.is_empty() { 0. } else { slide::TOOLBAR_PUSH };
        let (push, moving) = self.toolbar_slide.get_or_insert_with(|| slide::Slide::new(target_push, slide_now))
            .update(target_push, slide_now, prefs.reduced_motion);
        if !topped.is_empty() {
            self.toolbar_top_count = topped.len();
        }
        if push > 4. {
            layer = layer.child(super::top::capsule(
                self.toolbar_top_count, compact, self.top_collapsed, px(push), !topped.is_empty(), lang, palette, cx,
            ));
        }
        layer = layer.child(self.multi_toolbar(width, px(push), lang, palette, cx));
        if moving || sliding_controls {
            self.frames.request(window, cx);
        }
        // 消失边界的阴影：卡片滑到舞台边不是被硬切，而是「滑进影子里」。
        //
        // 两段黑色线性渐变（外侧 17% → 内侧透明），画在卡片之后、其他元素之前：
        // 窗口本身是透明的，只能叠一层半透明黑；它对任何壁纸都能读作「屏幕边缘的暗」。
        // 宽度取 38：原来 28 是从 EDGE_PAD=10 起算的（终点落在 38），贴到 0 之后仍用 28
        // 会让坡度陡 1/3、看着像硬边；取 38 则内外落点与原来完全一致（稿子同口径）。
        const EDGE_SHADE_W: f32 = 38.0;
        /// 阴影带的纵向范围：绳子（y≈84）上下各留一点，到票根底部为止。
        const EDGE_SHADE_TOP: f32 = 60.0;
        const EDGE_SHADE_H: f32 = 290.0;
        // 「边界阴影随滚动变浓」（稿子的可选项）：静止时一条都不画，翻页开始 90ms 拉到满、
        // 滚动结束后 260ms 退回 0。整层乘 opacity，颜色值不用改。
        let shade = self
            .scroll_shade_at
            .map(|start| edge_shade(start.elapsed().as_secs_f32()))
            .unwrap_or(0.0);
        if shade > 0.0 {
            self.frames.request(window, cx);
        }
        let shade_left = linear_gradient(
            90.,
            linear_color_stop(rgba(0x0000002B), 0.),
            linear_color_stop(rgba(0x00000000), 1.),
        );
        let shade_right = linear_gradient(
            90.,
            linear_color_stop(rgba(0x00000000), 0.),
            linear_color_stop(rgba(0x0000002B), 1.),
        );
        layer = layer
            .child(
                div()
                    .absolute()
                    // 阴影贴屏幕最左（0px）：它读作「屏幕边缘的暗」，不是「卡片消失处的暗」，
                    // 所以不跟着 EDGE_PAD 走（用户 2026-11-29：边界不动，阴影挪到 0）。
                    .left(px(0.))
                    // 只压卡片带（绳子 y≈84 到卡片底部 + 票根），不铺满整窗：
                    // 窗口是透明的，铺满会在没卡片的地方把桌面也压出一条灰带。
                    .top(px(EDGE_SHADE_TOP))
                    .w(px(EDGE_SHADE_W))
                    .h(px(EDGE_SHADE_H))
                    .opacity(shade)
                    .bg(shade_left),
            )
            .child(
                div()
                    .absolute()
                    // 右侧用 right:0，而不是 left = 窗口宽 − 38：右边还有折叠卡的预留宽，
                    // 用 left 算会被 right_reserve 带歪（稿子专门点了这一条）。
                    .right(px(0.))
                    .top(px(EDGE_SHADE_TOP))
                    .w(px(EDGE_SHADE_W))
                    .h(px(EDGE_SHADE_H))
                    .opacity(shade)
                    .bg(shade_right),
            );
        self.card_centers = card_centers;
        // ── 按日期：绳结 / 今日牌 / 右侧时间札 / 今日空态 ──
        //
        // 稿：design/clipline-rope/date-fold.html v4。四段互斥单选，绳上永远只挂一段；
        // 右侧三张时间札是「抽屉把手」，只要那一段有卡片就一直在（与选中无关）。
        let fold_total = fold_ranges.len();
        // 今日牌：h36 / top44 / min_w220，水平居中于「这一排卡片」（不是窗口中心）。
        let board_dy = switching
            .map(|elapsed| -2.0 * (elapsed / 0.18 * std::f32::consts::PI).sin().abs())
            .unwrap_or(0.0);
        if self.date_fold {
            let board = {
                let tint = selected_date
                    .tint()
                    .map(rgb)
                    .unwrap_or(palette.accent);
                let text = if selected_date == Range::Today {
                    crate::shell::i18n::t(lang, "board_today").to_string()
                } else {
                    format!(
                        "{} {} · {}",
                        crate::shell::i18n::t(lang, "board_range"),
                        selected_date.label(lang),
                        selected_date.date_span(midnight)
                    )
                };
                let mut board = div()
                    .relative()
                    // 点牌子本身（含「回今日」）不算点空白：根层是按 mouse_down 判的，
                    // 只在 on_click 里置位已经太晚，必须在按下阶段就吞掉。
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event, _window, _cx| {
                            this.swallow_blank = true;
                        }),
                    )
                    // 宽高定死：牌子宽要参与「屏幕居中」公式，跟着文案变就会偏。
                    .h(px(fold::BOARD_H))
                    .w(px(fold::BOARD_W))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .bg(rgb(0xFFFDFB))
                    .border_1()
                    .border_color(rgb(0xE4DAD1))
                    .rounded_tl(rs(7.))
                    .rounded_tr(rs(7.))
                    .rounded_bl(rs(7.))
                    .rounded_br(rs(7.))
                    .shadow_sm()
                    .child(div().w(px(3.)).h(px(18.)).bg(tint))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.))
                            .bg(tint),
                    )
                    .child(
                        div()
                            .text_size(fs(13.))
                            .text_color(palette.ink)
                            .child(text),
                    )
                    ;
                if selected_date != Range::Today {
                    board = board.child(
                        div()
                            .id(ElementId::Name("back-today".into()))
                            .h(px(24.))
                            .px(px(11.))
                            .ml_auto()
                            .flex()
                            .items_center()
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.))
                            .bg(palette.accent)
                            .text_size(fs(11.5))
                            .text_color(rgb(0xFFFFFF))
                            .cursor_pointer()
                            .child(crate::shell::i18n::t(lang, "back_today"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.swallow_blank = true;
                                this.select_date(Range::Today);
                                cx.notify();
                            })),
                    );
                }
                board
            };
            // 牌子：按**屏幕**居中（用户 2026-11-29），并且上移到 top 12 —— 牌底 48，
            // 让开多选吊牌（吊牌顶 ≈ 54），不再压住图片/文件/文件夹卡片的「＋N」铭牌。
            let board_left = fold::board_left(width.as_f32());
            let board_top = fold::BOARD_TOP + board_dy;
            // 用户 2026-11-29：牌子下方那条细线去掉（挂绳不再画）。
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(board_left))
                    .top(px(board_top))
                    .child(board),
            );
        }
        // 绳结：18×19，结体骑在绳线上（top = 绳线 − 6，上下各盖 6px），n=0 不画。
        let mut knot_animating = false;
        if self.date_fold {
            if let Some(target) = fold::knot_left(width.as_f32(), fold_total) {
                if (self.knot_x - target).abs() > 0.5 && self.knot_move_at.is_none() {
                    self.knot_from_x = self.knot_x;
                    self.knot_move_at = Some(std::time::Instant::now());
                }
                let drawn = match self.knot_move_at {
                    Some(at) => {
                        let progress = (at.elapsed().as_secs_f32() / 0.14).clamp(0.0, 1.0);
                        if progress >= 1.0 {
                            self.knot_move_at = None;
                            self.knot_x = target;
                            target
                        } else {
                            knot_animating = true;
                            let eased = 1.0 - (1.0 - progress).powi(3);
                            self.knot_from_x + (target - self.knot_from_x) * eased
                        }
                    }
                    None => {
                        self.knot_x = target;
                        target
                    }
                };
                let knot_center = drawn + 9.0;
                let knot_y = px(rope_y(knot_center, width.as_f32())) - px(6.0);
                let leather = rgb(0x918583);
                let cord = rgb(0x6E6463);
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(drawn))
                        .top(knot_y)
                        .w(px(18.))
                        .h(px(19.))
                        // 结体 18×12 r4
                        .child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(0.))
                                .w(px(18.))
                                .h(px(12.))
                                .rounded_tl(rs(4.))
                                .rounded_tr(rs(4.))
                                .rounded_bl(rs(4.))
                                .rounded_br(rs(4.))
                                .bg(leather),
                        )
                        // 上下两道收口线：绳从两道线中间穿过，读作绕了两圈收紧
                        .child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(2.))
                                .w(px(18.))
                                .h(px(2.))
                                .bg(cord),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(8.))
                                .w(px(18.))
                                .h(px(2.))
                                .bg(cord),
                        )
                        // 3×7 垂尾
                        .child(
                            div()
                                .absolute()
                                .left(px(7.))
                                .top(px(12.))
                                .w(px(3.))
                                .h(px(7.))
                                .rounded_tl(rs(1.))
                                .rounded_tr(rs(1.))
                                .rounded_bl(rs(1.))
                                .rounded_br(rs(1.))
                                .bg(leather),
                        ),
                );
            }
        }
        // 今日空态：选中今日但今天一条都没有——给一块虚线纸片，不空绳、不用灰卡。
        if self.date_fold && selected_date == Range::Today && self.rows_total == 0 {
            let recent_count = range_counts[0];
            let mut paper = div()
                // 同上：点空态纸片与「看三天内 →」不算点空白。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .flex()
                .flex_col()
                .gap(px(4.))
                .w(px(320.))
                .px(px(16.))
                .py(px(14.))
                .bg(rgb(0xFFFDFB))
                .border_1()
                .border_color(rgb(0xDCD2C8))
                .rounded_tl(rs(8.))
                .rounded_tr(rs(8.))
                .rounded_bl(rs(8.))
                .rounded_br(rs(8.))
                .child(
                    div()
                        .text_size(fs(12.5))
                        .text_color(palette.ink)
                        .child(crate::shell::i18n::t(lang, "empty_today_title")),
                )
                .child(
                    div()
                        .text_size(fs(11.))
                        .text_color(rgb(0x6B6763))
                        .child(crate::shell::i18n::t(lang, "empty_today_hint")),
                );
            if recent_count > 0 {
                paper = paper.child(
                    div()
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id(ElementId::Name("look-recent".into()))
                                .h(px(20.))
                                .px(px(9.))
                                .flex()
                                .items_center()
                                .rounded_tl(rs(999.))
                                .rounded_tr(rs(999.))
                                .rounded_bl(rs(999.))
                                .rounded_br(rs(999.))
                                .bg(palette.accent)
                                .text_size(fs(10.5))
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .child(format!(
                                    "{} →",
                                    crate::shell::i18n::t(lang, "look_recent")
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.swallow_blank = true;
                                    this.select_date(Range::Recent);
                                    cx.notify();
                                })),
                        ),
                );
            }
            // 空态纸片定宽 320，所以这里能直接用稿子的居中公式（牌子那边宽不固定，走 flex）。
            let paper_left = (width.as_f32() - 320.0) / 2.0;
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(paper_left))
                    .top(hanging_card_y(EDGE_PAD + 160.0, width) + px(14.))
                    .child(paper),
            );
        }
        // 右侧时间札：180×204，顶部色带 / 段名 / 日期范围 / 28px 条数 / 捆绳 / 状态行 / 票签。
        for (index, (range, count)) in fold_ranges.iter().enumerate() {
            let range = *range;
            let count = *count;
            // 右对齐：最右那张右缘距窗口右边 FOLD_RIGHT_MARGIN，其余按节距往左排。
            let x = px(fold::fold_left(width.as_f32(), fold_total, index));
            let center = (x + cs(90.)).as_f32();
            let base_y = hanging_card_y(center, width);
            let selected = selected_date == range;
            // 选中那张抬 4px；切换时按 140ms 从 0 抬到 4（不做透明度）。
            let lift = if selected {
                let progress = switching
                    .map(|elapsed| (elapsed / 0.14).clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                4.0 * progress
            } else {
                0.0
            };
            let y = base_y - px(lift);
            let tint = range.tint().map(rgb).unwrap_or(palette.accent);
            // 幽灵纸：+5/−4、+9/−8，朝右上（三张札贴右边，往右下会出屏）。
            for (dx, dy) in [(9.0, 8.0), (5.0, 4.0)] {
                layer = layer.child(
                    div()
                        .absolute()
                        .left(x + cs(dx))
                        .top(y - cs(dy))
                        .w(cs(180.))
                        .h(cs(204.))
                        .bg(rgb(0xFBF7F2))
                        .border_1()
                        .border_color(rgb(0xE3D9CF))
                        .rounded_tl(rs(10.))
                        .rounded_tr(rs(10.))
                        .rounded_bl(rs(10.))
                        .rounded_br(rs(10.)),
                );
            }
            // 捆绳：未展开是实线，展开时变虚线（捆松了）——GPUI 画不出虚线，
            // 用「四段短线段 + 缝隙」拼出来。
            let mut bundle = div().absolute().left(cs(12.)).top(cs(122.)).w(cs(156.)).h(px(2.));
            if selected {
                for i in 0..4 {
                    bundle = bundle.child(
                        div()
                            .absolute()
                            .left(cs(i as f32 * 40.0))
                            .w(cs(26.))
                            .h(px(2.))
                            .bg(palette.rope),
                    );
                }
            } else {
                bundle = bundle.bg(palette.rope);
            }
            bundle = bundle
                .child(
                    div()
                        .absolute()
                        .left(px(-4.))
                        .top(px(-4.))
                        .w(px(6.))
                        .h(px(10.))
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .rounded_bl(rs(3.))
                        .rounded_br(rs(3.))
                        .bg(palette.rope),
                )
                .child(
                    div()
                        .absolute()
                        .left(cs(154.))
                        .top(px(-4.))
                        .w(px(6.))
                        .h(px(10.))
                        .rounded_tl(rs(3.))
                        .rounded_tr(rs(3.))
                        .rounded_bl(rs(3.))
                        .rounded_br(rs(3.))
                        .bg(palette.rope),
                );
            let mut card = div()
                .absolute()
                .id(ElementId::Name(format!("fold-{}", range.key()).into()))
                .left(x)
                .top(y)
                .w(cs(180.))
                .h(cs(204.))
                .bg(palette.card)
                .rounded_tl(rs(10.))
                .rounded_tr(rs(10.))
                .rounded_bl(rs(10.))
                .rounded_br(rs(10.))
                .shadow_md()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        // 点时间札不算点空白，别把绳子收起来。
                        this.swallow_blank = true;
                    }),
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    // 四段互斥：点未选中的 = 选它；点已选中的 = 回今日。
                    this.select_date(range);
                    cx.notify();
                }))
                // 顶部色带 3px：这一捆的身份色（跟绳子、主题无关）。
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .w(cs(180.))
                        .h(px(3.))
                        // 卡片不再 overflow_hidden（否则会裁掉夹子上半），色带自己圆角。
                        .rounded_tl(rs(10.))
                        .rounded_tr(rs(10.))
                        .bg(tint),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .top(px(14.))
                        .text_size(fs(16.))
                        .text_color(palette.ink)
                        .child(range.label(lang)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .top(px(38.))
                        .text_size(fs(10.))
                        .text_color(palette.ink_soft)
                        .child(range.date_span(midnight)),
                )
                // 条数：28px 大数 + 「条」小字（原来那行 10px 小字升两档）。
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .top(px(58.))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(fs(28.))
                                .text_color(palette.ink)
                                .child(format!("{count}")),
                        )
                        .child(
                            div()
                                .text_size(fs(11.))
                                .text_color(palette.ink_soft)
                                .child(crate::shell::i18n::t(lang, "items_unit")),
                        ),
                )
                .child(bundle)
                // 状态行：未展开「点开看这 N 条」/ 已展开「已展开 · 再点收起」（accent）。
                .child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .bottom(px(12.))
                        .text_size(fs(10.5))
                        .text_color(if selected { palette.accent } else { palette.ink_soft })
                        .child(if selected {
                            crate::shell::i18n::t(lang, "opened_tap_close").to_string()
                        } else {
                            format!(
                                "{} {} {}",
                                crate::shell::i18n::t(lang, "tap_to_open"),
                                count,
                                crate::shell::i18n::t(lang, "items_unit")
                            )
                        }),
                )
                .child(peg(palette, clip_style));
            // 「已展开」票签：只在选中那张出现。
            if selected {
                card = card.child(
                    div()
                        .absolute()
                        .right(px(10.))
                        .top(px(10.))
                        .h(px(16.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .rounded_tl(rs(4.))
                        .rounded_tr(rs(4.))
                        .rounded_bl(rs(4.))
                        .rounded_br(rs(4.))
                        .bg(with_alpha(palette.accent, 41))
                        .text_size(fs(9.5))
                        .text_color(palette.accent)
                        .child(crate::shell::i18n::t(lang, "opened_tag")),
                );
            }
            layer = layer.child(card);
        }
        // 切换/绳结这些动效还在跑：逐帧预约（跑完自己停，静止零重绘）。
        if switching.is_some() || knot_animating || !self.copied.is_empty() {
            self.frames.request(window, cx);
        }
        // 复制飞回：一个小色块从卡片飞向鼠标位置，再淡出。
        if let Some(fly) = self.fly {
            let progress = (fly.start.elapsed().as_secs_f32() / 0.32).clamp(0.0, 1.0);
            if progress >= 1.0 {
                self.fly = None;
            } else {
                let eased = 1.0 - (1.0 - progress).powi(3);
                let fx = fly.from.x + (fly.to.x - fly.from.x) * eased;
                let fy = fly.from.y + (fly.to.y - fly.from.y) * eased;
                layer = layer.child(
                    div()
                        .absolute()
                        .left(fx - px(10.))
                        .top(fy - px(10.))
                        .w(px(20.))
                        .h(px(20.))
                        .bg(palette.accent)
                        .rounded_tl(rs(6.))
                        .rounded_tr(rs(6.))
                        .rounded_bl(rs(6.))
                        .rounded_br(rs(6.))
                        .opacity(1.0 - progress),
                );
                self.frames.request(window, cx);
            }
        }
        // 没有内容时给一句提示，避免空窗口看起来像坏了。
        if !has_filtered_items {
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(80.))
                    .top(px(90.))
                    .text_size(fs(11.))
                    .text_color(palette.ink_soft)
                    .child(crate::shell::i18n::t(lang, "empty_hint")),
            );
        }
        // 底部胶囊栏：类型筛选 + 只看收藏。
        let mut bar_buttons = div().flex().items_center().gap_1().min_w(px(0.));
        for (value, label) in [
            (None, crate::shell::i18n::t(lang, "all")),
            (Some(clipboard::Kind::Text), crate::shell::i18n::t(lang, "text")),
            (Some(clipboard::Kind::Link), crate::shell::i18n::t(lang, "link")),
            (Some(clipboard::Kind::Color), crate::shell::i18n::t(lang, "color")),
            (Some(clipboard::Kind::Image), crate::shell::i18n::t(lang, "image")),
            (Some(clipboard::Kind::File), crate::shell::i18n::t(lang, "file")),
        ] {
            let selected = filter == value;
            bar_buttons = bar_buttons.child(
                div()
                    .id(ElementId::Name(format!("filter-{label}").into()))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .bg(if selected { palette.accent } else { rgba(0xFFFFFF00) })
                    .text_size(fs(11.))
                    .text_color(if selected { rgb(0xFFFFFF) } else { palette.ink_soft })
                    .cursor_pointer()
                    .hover(move |s| {
                        if selected {
                            s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                        } else {
                            s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                        }
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = value;
                        this.page = 0;
                        this.scroll_offset = 0.0;
                        this.scroll_target = 0.0;
                        // 换一批了：整排「拨一下绳」（点同一个胶囊也照给，那也是一次状态变化）。
                        this.start_row_jolt(cx);
                        cx.notify();
                    })),
            );
        }
        // 分类栏：挂在「文件」右边，顺序 = sort_order，最后是「＋ 分类」。
        // 胶囊条不再按「上限」折叠：宽度上限 = 窗口宽（≈ 屏宽）的 80%，装不下就横向滚动。
        let pill_strip_max = width * 0.8;
        if !self.categories.is_empty() {
            bar_buttons = bar_buttons
                .child(
                    div()
                        .w(px(1.))
                        .h(px(16.))
                        .ml(px(2.))
                        .bg(with_alpha(palette.ink_soft, 60)),
                );
            // 胶囊拖拽排序：被拖的那颗变淡，落点位置插一条 3px 竖线。
            let dragged_pill = self.pill_drag.as_ref().filter(|drag| drag.moved).map(|drag| drag.id);
            let pill_drop = if dragged_pill.is_some() {
                self.pill_drop_index()
            } else {
                None
            };
            // flex_shrink_0：不然这一行会被外层压成可视宽，滚动容器就没东西可滚了。
            // 胶囊间距 8（稿子口径），整行不参与压缩：一压就变成「挤在一起」。
            let mut pills = div().flex().items_center().gap_2().flex_shrink_0();
            for (index, category) in self.categories.iter().cloned().enumerate() {
                let count = *self.category_counts.get(&category.id).unwrap_or(&0);
                let selected = self.category_filter == Some(category.id);
                let drop_target = self.cat_drop_target == Some(category.id);
                let id = category.id;
                // 落点标记：插在目标胶囊之前（宽 3 的 accent 竖条，占位但不挤到别处）。
                if pill_drop == Some(index) {
                    pills = pills.child(
                        div()
                            .w(px(3.))
                            .h(px(18.))
                            .bg(with_alpha(palette.accent, 220))
                            .rounded_tl(rs(2.))
                            .rounded_tr(rs(2.))
                            .rounded_bl(rs(2.))
                            .rounded_br(rs(2.)),
                    );
                }
                // 拖拽时鼠标扫到哪颗就记哪颗：比按坐标算 bounds 稳（胶囊宽度随名字变）。
                // 离开要清：不然在空白处松手也会被归到上一颗扫过的胶囊。
                let on_hover_pill = cx.listener(move |this, hovered: &bool, _window, cx| {
                    // 悬停了哪颗：胶囊拖拽的按下判定靠它（不靠算坐标）。
                    if *hovered {
                        this.hovered_pill = Some(id);
                    } else if this.hovered_pill == Some(id) {
                        this.hovered_pill = None;
                    }
                    // 拖拽中（撸卡归类 / 撸胶囊排序）才记投放目标。
                    let dragging = this
                        .cat_drag_card
                        .map(|(_, _, _, _, moved)| moved)
                        .unwrap_or(false)
                        || this.pill_drag.as_ref().map(|drag| drag.moved).unwrap_or(false);
                    if !dragging {
                        return;
                    }
                    if *hovered {
                        if this.cat_drop_target != Some(id) {
                            this.cat_drop_target = Some(id);
                            cx.notify();
                        }
                    } else if this.cat_drop_target == Some(id) {
                        this.cat_drop_target = None;
                        cx.notify();
                    }
                });
                let mut pill_box = div()
                    .id(ElementId::Name(format!("cat-wrap-{id}").into()))
                    .relative()
                    .on_hover(on_hover_pill)
                    // 左键按住就能拖排序（两条入口都开着：这里一份，根层再按 hovered_pill 判一份）。
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.pill_drag_start(id, event.position.x.as_f32(), cx);
                        }),
                    );
                if dragged_pill == Some(id) {
                    pill_box = pill_box.opacity(0.45);
                }
                pills = pills.child(
                    pill_box
                        .child(crate::line::category::pill(
                            format!("cat-pill-{id}"),
                            &category,
                            count,
                            selected,
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                // 拖完松手那一下不能又被当成「点胶囊切换筛选」。
                                if this.skip_pill_click {
                                    this.skip_pill_click = false;
                                    return;
                                }
                                this.toggle_category_filter(id, cx);
                            }),
                        ))
                        .when(drop_target, |pill| {
                            // 直接画圆边，不用扩散阴影模拟描边，也不改变命中范围。
                            pill.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(DROP_PILL_RADIUS)
                                    .border_2()
                                    .border_color(palette.accent),
                            )
                        }),
                );
            }
            // 胶囊一颗都不藏：整条塞进「窗口宽 80%」的框，超了用两端箭头翻页。
            // 不用滚轮：绳子窗口是 WS_EX_NOACTIVATE，WM_MOUSEWHEEL 发给焦点窗口而不是鼠标下的
            // 窗口，实机验过 gpui 自带滚动与本层 on_scroll 都收不到。
            // 也不用运行时量测：被 overflow 裁掉的胶囊拿不到 prepaint bounds，量出来永远是
            // 「装得下」。所以宽度按胶囊的构成直接估（padding/色点/名字/计数），宁可多留
            // 一点空白，也不出现「明明有胶囊却翻不到」。
            // 稿子口径：Σ(胶囊+间距) ≤ W → 全部显示、不占满不拉伸；放不下 → 该区固定宽 W 横向滚。
            let content = pill_row_width(&self.categories);
            let cap = pill_strip_max.as_f32();
            let overflow = content > cap + 1.;
            let strip_w = if overflow { cap } else { content };
            self.pill_max_dx = (content - strip_w).max(0.);
            let pill_dx = pill_dx_clamped(self.pill_dx, self.pill_max_dx);
            self.pill_dx = pill_dx;
            // 一次翻一屏少留 120px 做重叠参考，不至于看丢位置。
            let page = (strip_w - 120.).max(160.);
            let nav = |glyph: &str, dir: f32| -> AnyElement {
                div()
                    .id(ElementId::Name(format!("pill-nav-{glyph}").into()))
                    .w(px(18.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .text_size(fs(13.))
                    .text_color(palette.ink_soft)
                    .cursor_pointer()
                    .hover(move |style| style.bg(with_alpha(palette.ink_soft, 24)))
                    .child(glyph.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = pill_dx_clamped(this.pill_dx + dir * page, this.pill_max_dx);
                        if (next - this.pill_dx).abs() > 0.01 {
                            this.pill_dx = next;
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            };
            let mut strip_row = div()
                .flex()
                .items_center()
                .gap_1()
                .min_w(px(0.))
                .flex_shrink_1();
            if overflow {
                strip_row = strip_row.child(nav("‹", -1.));
            }
            let mut strip_box = div()
                .max_w(pill_strip_max)
                .min_w(px(0.))
                .flex_shrink_1()
                .overflow_hidden();
            // 只有放不下时才固定成 W：装得下就按内容宽排，右边不留空、不拉伸。
            if overflow {
                strip_box = strip_box.w(px(cap));
            }
            strip_row = strip_row.child(strip_box.child(pills.ml(px(-pill_dx))));
            if overflow {
                strip_row = strip_row.child(nav("›", 1.));
            }
            bar_buttons = bar_buttons.child(strip_row);
        }
        // 稿子：胶囊与「＋分类」之间一条 1×16 分隔线；＋分类 钉在胶囊右边、不参与滚动。
        if !self.categories.is_empty() {
            bar_buttons = bar_buttons.child(div().w(px(1.)).h(px(16.)).bg(with_alpha(palette.ink_soft, 60)));
        }
        bar_buttons = bar_buttons.child(crate::line::category::add_pill(
            palette,
            cx.listener(|this, _, window, cx| this.open_cat_manager(window, cx)),
        ));
        bar_buttons = bar_buttons
            .child(div().w(px(1.)).h(px(18.)).bg(palette.panel))
            .child({
                let mut search_box = div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(if self.search_focused {
                        rgb(0xFFFFFF)
                    } else {
                        rgb(0xF3F0EE)
                    })
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .cursor_text()
                    .on_children_prepainted(|bounds, _window, _cx| {
                        if let Some(b) = bounds.last() {
                            *SEARCH_BOUNDS.lock().unwrap() = Some((
                                b.origin.x.as_f32(),
                                b.origin.y.as_f32(),
                                b.size.width.as_f32(),
                                b.size.height.as_f32(),
                            ));
                        }
                    });
                search_box = if self.search_focused {
                    search_box.shadow_lg()
                } else {
                    search_box.shadow_sm()
                };
                search_box
                    .child(
                        div()
                            .text_size(fs(11.))
                            .text_color(palette.ink_soft)
                            .child("⌕"),
                    )
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .bordered(false)
                            .xsmall()
                            .w(px(96.)),
                    )
            });
        let date_fold_active = self.date_fold;
        bar_buttons = bar_buttons.child(
            div()
                .id(ElementId::Name("by-date".into()))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .bg(if self.date_fold { palette.accent } else { rgba(0xFFFFFF00) })
                .text_size(fs(11.))
                .text_color(if self.date_fold { rgb(0xFFFFFF) } else { palette.ink_soft })
                .cursor_pointer()
                .hover(move |s| {
                    if date_fold_active {
                        s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                    } else {
                        s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                    }
                })
                .child(crate::shell::i18n::t(lang, "by_date"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.date_fold = !this.date_fold;
                    if this.date_fold {
                        // 开启按日期：从今日开始（稿子的默认值，四段互斥只存一个值）。
                        this.selected_date = Range::Today;
                        this.date_switch_at = Some(std::time::Instant::now());
                    } else {
                        // 关掉就回到全量；选中项留着不影响（关着时不看它）。
                        this.selected_date = Range::Today;
                    }
                    this.page = 0;
                    this.scroll_offset = 0.0;
                    this.scroll_target = 0.0;
                    cx.notify();
                })),
        );
        // 按日期：放在收藏 ★ 后面，控制右侧三张折叠卡的显示/隐藏。
        bar_buttons = bar_buttons.child(
            div()
                .id(ElementId::Name("filter-fav".into()))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_tl(rs(999.))
                .rounded_tr(rs(999.))
                .rounded_bl(rs(999.))
                .rounded_br(rs(999.))
                .bg(if favorites_only { palette.accent } else { rgba(0xFFFFFF00) })
                .text_size(fs(11.))
                .text_color(if favorites_only { rgb(0xFFFFFF) } else { palette.ink_soft })
                .cursor_pointer()
                .hover(move |s| {
                    if favorites_only {
                        s.bg(palette.accent).text_color(rgb(0xFFFFFF))
                    } else {
                        s.bg(rgb(0xFBE9E6)).text_color(palette.accent)
                    }
                })
                .child("★")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.favorites_only = !this.favorites_only;
                    this.page = 0;
                    this.scroll_offset = 0.0;
                    this.scroll_target = 0.0;
                    cx.notify();
                })),
        );
        // 整理：只在有失效卡片时出现；点一下把它们删掉，按钮随即消失，弹出几秒的撤销提示。
        let has_invalid = self.items.iter().any(item_invalid);
        if has_invalid {
            bar_buttons = bar_buttons.child(
                div()
                    .id(ElementId::Name("tidy".into()))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_tl(rs(999.))
                    .rounded_tr(rs(999.))
                    .rounded_bl(rs(999.))
                    .rounded_br(rs(999.))
                    .bg(palette.panel)
                    .text_size(fs(11.))
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0xF3F0EE)))
                    .child(crate::shell::i18n::t(lang, "tidy"))
                    .on_click(cx.listener(|this, _, _, cx| {
                    let invalid_ids: Vec<u64> = this
                        .items
                        .iter()
                        .filter(|item| item_invalid(item))
                        .map(|item| item.id)
                        .collect();
                    if !invalid_ids.is_empty() {
                        let before = this.items.clone();
                        let removed = invalid_ids.len();
                        crate::notify::count(crate::notify::Class::Warning, "nt_invalid", removed);
                        clipboard::remove_items(&invalid_ids);
                        crate::notify::count(crate::notify::Class::Result, "nt_organized", removed);
                        this.items.retain(|item| !invalid_ids.contains(&item.id));
                        // 选中的失效卡片一并从选择集里清掉。
                        this.selected.retain(|id| !invalid_ids.contains(id));
                        let started = Instant::now();
                        this.undo_toast = Some((before, started, removed));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                            let _ = this.update(cx, |view, cx| {
                                if view.undo_toast.as_ref().is_some_and(|(_, at, _)| *at == started) {
                                    view.undo_toast = None;
                                    cx.notify();
                                }
                            });
                        }).detach();
                        this.page = 0;
                        this.scroll_offset = 0.0;
                        this.scroll_target = 0.0;
                    }
                    cx.notify();
                })),
            );
        }
        // 显示当前筛选与日期段的总数，不受分页影响。
        let count = self.rows_total;
        let count_text = match lang {
            crate::shell::i18n::Lang::Zh => format!("共 {count} 条"),
            crate::shell::i18n::Lang::En => format!("{count} items"),
        };
        bar_buttons = bar_buttons
            .child(div().flex_1())
            .children((!needle.is_empty()).then(|| div().px(px(6.)).rounded(px(5.)).bg(palette.card)
                .text_xs().text_color(palette.ink).child(match lang {
                    crate::shell::i18n::Lang::Zh => format!("⌕ 本页 {page_hit_count} 处"),
                    crate::shell::i18n::Lang::En => format!("⌕ {page_hit_count} on page"),
                })))
            .child(div().text_xs().text_color(palette.ink_soft).child(count_text));
        layer = layer.child(
            div()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(px(10.))
                .flex()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .child(
                    div()
                        .h(px(35.))
                        .max_w(width - px(2. * 55.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .bg(dock_bg)
                        .rounded_tl(rs(999.))
                        .rounded_tr(rs(999.))
                        .rounded_bl(rs(999.))
                        .rounded_br(rs(999.))
                        .shadow_md()
                        .child(bar_buttons),
                ),
        );
        // 独立设置按钮：右下角圆形，与胶囊隔离。
        layer = layer.child(
            div()
                .absolute()
                .right(px(19.))
                .bottom(px(10.))
                .id(ElementId::Name("open-settings-fab".into()))
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .bg(dock_bg)
                .rounded_tl(rs(14.))
                .rounded_tr(rs(14.))
                .rounded_bl(rs(14.))
                .rounded_br(rs(14.))
                .shadow_lg()
                .text_color(palette.ink_soft)
                .hover(|s| {
                    s.bg(crate::shell::theme::with_alpha(palette.accent, 30))
                        .text_color(palette.accent)
                        .shadow_lg()
                })
                .cursor_pointer()
                .text_size(fs(12.))
                // 按钮保持绝对定位，红点以按钮自身为坐标原点。
                .child("⚙")
                .children(cx.global::<crate::shell::update::Badge>().0.then(|| {
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(rgb(0xd7643e))
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .on_click(|_, _, cx| {
                    settings::open(cx);
                }),
        );
        // 整理后的撤销提示：5 秒内可撤回，超时自动消失。
        if let Some((snapshot, started, removed)) = self.undo_toast.clone() {
            if started.elapsed().as_secs_f32() >= 5.0 {
                self.undo_toast = None;
            } else {
                let text = match lang {
                    crate::shell::i18n::Lang::Zh => format!("已清理 {removed} 张失效卡片"),
                    crate::shell::i18n::Lang::En => format!("Removed {removed} invalid cards"),
                };
                let restore = snapshot.clone();
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(53.))
                        .flex()
                        .justify_center()
                        // 提示条自己也吞掉按下事件，别把绳子收起来。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _event, _window, _cx| {
                                this.swallow_blank = true;
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .bg(palette.panel)
                                .rounded_tl(rs(999.))
                                .rounded_tr(rs(999.))
                                .rounded_bl(rs(999.))
                                .rounded_br(rs(999.))
                                .shadow_md()
                                .child(div().text_sm().text_color(palette.ink).child(text))
                                .child(Button::new("toast-undo").label(crate::shell::i18n::t(lang, "undo")).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        clipboard::replace_items(restore.clone());
                                        crate::notify::notice(crate::notify::Class::Result, "nt_undo", "");
                                        this.items = restore.clone();
                                        this.undo_toast = None;
                                        this.selected.clear();
                                        this.page = 0;
                                        this.scroll_offset = 0.0;
                                        this.scroll_target = 0.0;
                                        cx.notify();
                                    }),
                                )),
                        ),
                );
                // 提示到期由创建它的定时器唤醒，不持续重绘。
            }
        }
        // 字体族：设置项只做几档预设，跟随系统时不动。
        if let Some(family) = theme::ui_font_family(&prefs) {
            layer = layer.font_family(family);
        }
        for overlay in self.render_overlays(lang, palette, width, window.viewport_size().height, window, cx) {
            layer = layer.child(overlay);
        }
        // 右键菜单最后画：压在卡片与底栏之上（预览开着时不会出现，不会互相遮挡）。
        for element in self.render_menu(lang, palette, width, window.viewport_size().height, cx) {
            layer = layer.child(element);
        }
        // 「添加到分类」弹窗：压在右键菜单之上（菜单那一下会先收起来，只剩这一层）。
        if let Some(pick) = self.render_cat_pick(lang, palette, width, window.viewport_size().height, window, cx) {
            layer = layer.child(pick);
        }
        // 备注弹窗：压在菜单之上（打开备注时会先收掉菜单）。
        if let Some(note) = self.render_note(lang, palette, width, window.viewport_size().height, cx) {
            layer = layer.child(note);
        }
        // 分类管理面板：浮在左侧，盖住卡片。
        if let Some(panel) =
            self.render_cat_manager(lang, palette, width, window.viewport_size().height, window, cx)
        {
            layer = layer.child(panel);
        }
        // 归类提示（1.2s）：挂在底栏正上方，淡入淡出由时间决定。
        if let Some((text, start)) = self.cat_toast.clone() {
            let t = start.elapsed().as_secs_f32();
            if t < 0.12 || (0.9..1.2).contains(&t) {
                self.frames.request(window, cx);
            }
            let alpha = (t / 0.12).clamp(0.0, 1.0) * (1.0 - ((t - 0.9) / 0.3).clamp(0.0, 1.0));
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(56.))
                    .flex()
                    .justify_center()
                    .opacity(alpha)
                    .child(
                        div()
                            .h(px(26.))
                            .px_3()
                            .flex()
                            .items_center()
                            .bg(with_alpha(palette.ink, 220))
                            .rounded_tl(rs(999.))
                            .rounded_tr(rs(999.))
                            .rounded_bl(rs(999.))
                            .rounded_br(rs(999.))
                            .text_size(fs(11.))
                            .text_color(rgb(0xFFFFFF))
                            .child(text),
                    ),
            );
        }
        // 拖拽归类：拎起来的光环 + 跟着光标走的一张小标签（卡片本体不动，避免每帧搬整棵树）。
        if let Some((drag_card, _, _, pos, moved)) = self.cat_drag_card {
            if moved {
                // ① 光环：从卡片外沿向外扩 12px 同时散掉，240ms 走完。
                //    「已经进入拖拽」这件事主要靠这一下 + 卡片抬起 5px 说出来。
                if let (Some(start), Some(bounds)) =
                    (self.drag_anim, self.card_bounds.get(&drag_card))
                {
                    let t = (start.elapsed().as_secs_f32() / crate::line::category::DRAG_ANIM_S)
                        .clamp(0.0, 1.0);
                    let grow = 2.0 + 12.0 * t;
                    let alpha = ((1.0 - t) * 150.0) as u8;
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(bounds.origin.x - px(grow))
                            .top(bounds.origin.y - px(grow))
                            .w(bounds.size.width + px(grow * 2.0))
                            .h(bounds.size.height + px(grow * 2.0))
                            .border_2()
                            .border_color(with_alpha(palette.accent, alpha))
                            .rounded_tl(rs(12.))
                            .rounded_tr(rs(12.))
                            .rounded_bl(rs(12.))
                            .rounded_br(rs(12.)),
                    );
                }
                // ② 跟随提示：90ms 淡入；扫到胶囊就变成实底强调色 + 分类名。
                let fade = self
                    .drag_anim
                    .map(|start| (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0))
                    .unwrap_or(1.0);
                let target_name = self.cat_drop_target.and_then(|id| {
                    self.categories
                        .iter()
                        .find(|category| category.id == id)
                        .map(|category| category.name.clone())
                });
                if self.drag_anim.is_some_and(|t| t.elapsed().as_secs_f32() < super::category::DRAG_ANIM_S) {
                    self.frames.request(window, cx);
                } else {
                    self.drag_anim = None;
                }
                let (hint, fg, bg) = match (&target_name, lang) {
                    (Some(name), crate::shell::i18n::Lang::Zh) => (
                        format!("松手归入「{name}」"),
                        rgb(0xFFFFFF),
                        with_alpha(palette.accent, 240),
                    ),
                    (Some(name), crate::shell::i18n::Lang::En) => (
                        format!("Drop to \"{name}\""),
                        rgb(0xFFFFFF),
                        with_alpha(palette.accent, 240),
                    ),
                    (None, crate::shell::i18n::Lang::Zh) => (
                        "拖到分类胶囊上".to_string(),
                        palette.ink,
                        with_alpha(palette.card, 240),
                    ),
                    (None, crate::shell::i18n::Lang::En) => (
                        "Drag onto a category".to_string(),
                        palette.ink,
                        with_alpha(palette.card, 240),
                    ),
                };
                // 提示里的色点：没扫到胶囊时是强调色（“拖吧”），扫到了变白点（“就它了”）。
                let dot = if target_name.is_some() {
                    rgb(0xFFFFFF)
                } else {
                    palette.accent
                };
                layer = layer.child(
                    gpui::anchored()
                        .attach(Bounds { origin: pos, size: size(px(0.), px(0.)) }, gpui::Anchor::TopRight)
                        // 与光标纵向居中；右边放不下时由 GPUI 翻到左边。
                        .offset(point(px(14.), px(-12.)))
                        .child(
                            div()
                                .opacity(fade)
                                .h(DROP_PILL_H)
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_1()
                                .bg(bg)
                                .rounded(DROP_PILL_RADIUS)
                                .shadow_md()
                                .text_size(fs(11.))
                                .text_color(fg)
                                .child(
                                    div()
                                        .w(px(6.))
                                        .h(px(6.))
                                        .rounded_tl(rs(999.))
                                        .rounded_tr(rs(999.))
                                        .rounded_bl(rs(999.))
                                        .rounded_br(rs(999.))
                                        .bg(dot),
                                )
                                .child(hint),
                        ),
                );
            }
        }
        layer
    }
}

/// 从链接文本里取站点名（去掉 scheme 与路径），取不到就保留原文。
pub(super) fn link_host(text: &str) -> String {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if host.is_empty() {
        trimmed.to_string()
    } else {
        host.to_string()
    }
}

/// 超长文本按字符截断并补省略号（卡片里不做换行）。
fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        text.to_string()
    } else {
        let head: String = text.chars().take(max).collect();
        format!("{head}…")
    }
}


/// 边界阴影的浓度包络：0 → 满 90ms，滚动结束后 260ms 退回 0。
///
/// 稿子的可选项「边界阴影随滚动变浓」：静止时完全不画，只有滚动那一小会儿才有阴影，
/// 所以它是一个「随时长衰减到 0」的函数，渲染层乘到两道渐变的 opacity 上；
/// 回到 0 之后渲染层不再预约帧（静态零重绘）。
fn edge_shade(elapsed: f32) -> f32 {
    /// 拉起时长（秒）。
    const ATTACK: f32 = 0.09;
    /// 满浓度保持到这一刻（覆盖一次 0.22s 的翻页）。
    const HOLD_UNTIL: f32 = 0.30;
    /// 退回时长（秒）。
    const RELEASE: f32 = 0.26;
    if elapsed <= 0.0 {
        0.0
    } else if elapsed < ATTACK {
        elapsed / ATTACK
    } else if elapsed < HOLD_UNTIL {
        1.0
    } else {
        (1.0 - (elapsed - HOLD_UNTIL) / RELEASE).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod pill_width_tests {
    // 只测纯函数：胶囊宽度模型（决定箭头出不出现、翻页边界）。
    use super::{pill_row_width, pill_width_est};
    use crate::storage::model::Category;

    /// 名字越长越宽；ASCII 比中文窄；空表为 0。
    #[test]
    fn pill_width_model_is_sane() {
        assert_eq!(pill_row_width(&[]), 0.);
        assert!(pill_width_est("ENV") < pill_width_est("提示词"));
        assert!(pill_width_est("两个字") < pill_width_est("四个字的分类"));
        // 稿子口径：26 + 11×字数（「提示词」3 字 = 59）。实机量到的平均宽 ≈ 77（含计数数字），
        // 模型故意不加计数位的宽度 —— 宁可估窄一点，让「装不下」晚一点触发，也不会白留空白。
        let typical = pill_width_est("提示词");
        assert!((40. ..= 130.).contains(&typical), "估算跑偏：{typical}");
        assert_eq!(typical, 59.);
    }

    /// 整行宽度单调递增：加一个分类一定更宽，不会出现「加了胶囊反而变窄」。
    #[test]
    fn row_width_grows_with_categories() {
        let make = |name: &str| Category {
            id: 1,
            uid: String::new(),
            name: name.to_string(),
            color: 0,
            sort_order: 0,
        };
        let one = pill_row_width(&[make("提示词")]);
        let two = pill_row_width(&[make("提示词"), make("代码快")]);
        assert!(two > one);
    }
}

#[cfg(test)]
mod tests {
    use super::{edge_shade, hanging_card_y, px, rope_y, stack_badge, ROPE_STROKE, TAG_H, TAG_LEFT, TAG_THREAD, TAG_TOP, TAG_W};

    #[test]
    fn rope_clears_the_paper_without_moving_the_cards() {
        for width in [640., 1040., 1920.] {
            for center in [90., width / 2., width - 90.] {
                let f = center / width;
                let old_rope = 86. + 4. * (width * 0.018_f32).min(30.) * f * (1. - f);
                let rope = rope_y(center, width);
                let paper = hanging_card_y(center, px(width)).as_f32();
                assert!((old_rope - rope - 8.).abs() < 0.001);
                assert!((paper - old_rope - 1.).abs() < 0.001);
                assert!((paper - rope - ROPE_STROKE.as_f32() / 2. - 7.).abs() < 0.001);
            }
        }
    }

    /// 堆叠吊牌：只有一项时不画；两项起「＋1」；超过 99 封顶「＋99+」。
    #[test]
    fn stack_badge_counts_the_rest() {
        assert_eq!(stack_badge(0), None);
        assert_eq!(stack_badge(1), None);
        assert_eq!(stack_badge(2).as_deref(), Some("＋1"));
        assert_eq!(stack_badge(9).as_deref(), Some("＋8"));
        // 稿子口径：剩余 > 99 才封顶「99+」，恰好 99 仍写「＋99」。
        assert_eq!(stack_badge(100).as_deref(), Some("＋99"));
        assert_eq!(stack_badge(101).as_deref(), Some("＋99+"));
        assert_eq!(stack_badge(128).as_deref(), Some("＋99+"));
    }

    /// 吊牌几何：细绳必须**正好**把吊牌下沿连到卡片上沿（用户点名的那根绳）。
    #[test]
    fn tag_thread_reaches_the_card() {
        assert_eq!(TAG_TOP + TAG_H + TAG_THREAD, 0.0, "细绳末端要落在卡片上沿 y=0");
        assert!(TAG_TOP + TAG_H < 0.0, "吊牌整体在卡外，不压卡内角标");
        assert_eq!(TAG_LEFT + TAG_W, 176.0, "吊牌右缘 176，仍在 180 宽的卡之内");
        // 夹子居中占 81..99，吊牌从 136 起 —— 两者不相交。
        assert!(TAG_LEFT >= 99.0);
    }

    /// 边界阴影只在滚动时出现：静止 / 退完是 0，滚动中拉满，之后自己回 0（否则会一直画帧）。
    #[test]
    fn edge_shade_only_shows_while_scrolling() {
        assert_eq!(edge_shade(0.0), 0.0, "静止时一条都不画");
        assert!(
            (edge_shade(0.045) - 0.5).abs() < 0.01,
            "90ms 内线性拉起：{}",
            edge_shade(0.045)
        );
        assert_eq!(edge_shade(0.15), 1.0, "滚动中满浓度");
        assert_eq!(edge_shade(0.30), 1.0, "滚动结束那一瞬仍是满的");
        assert!(edge_shade(0.56) < 0.02, "滚动结束后 260ms 内退回 0");
        assert_eq!(edge_shade(1.5), 0.0, "退完就是 0，不再预约帧");
    }
}
