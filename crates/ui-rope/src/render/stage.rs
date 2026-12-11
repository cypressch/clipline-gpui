//! 根层输入、舞台阴影与日期牌。

use super::*;
use ui_kit::theme::with_alpha;

/// 保持卡片与夹子的位置；纸顶距绳线中心 6px、距 4px 绳线下缘约 4px。
pub(super) fn hanging_card_y(center: f32, width: Pixels) -> Pixels {
    // 只移绳和绳结；纸面、夹子及时间札保留原挂点。
    px(rope_y(center, width.as_f32()) + 9.)
}

impl LineView {
    pub(super) fn render_stage_root(&mut self, cx: &mut Context<Self>) -> Div {
        div().size_full()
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
                        clip_win::esc_hook::set_search_focused(false);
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
                            .is_some_and(|bounds| bounds.contains(&event.position))
                            || this.menu.and_then(|menu| menu.sync_bounds)
                                .is_some_and(|bounds| bounds.contains(&event.position));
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
                    if let Ok(hwnd) = clip_win::win_frame::hwnd_of(window) {
                        clip_win::win_frame::hide_rope(hwnd);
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
                    if crate::category::right_up_action(moved)
                        == crate::category::RightUp::FinishDrag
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
                        clip_core::model::Kind::File if item.pending_files == 0 => item.files.clone(),
                        clip_core::model::Kind::File => Vec::new(),
                        clip_core::model::Kind::Image => item.image_path.iter().cloned().collect(),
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
                    match clip_win::drag_out::begin_file_drag(window, &paths) {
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
                if clip_win::add_files(&files) {
                    this.items = clip_store::history::store().lock().unwrap().clone();
                    this.front_id = this.items.iter().find(|item| item.topped_at.is_none()).map(|item| item.id);
                    this.drop_in = this
                        .front_id
                        .map(|id| (id, std::time::Instant::now()));
                    cx.notify();
                }
            }))
    }

    pub(super) fn render_edge_shade(&mut self, mut layer: Div, window: &mut Window, cx: &mut Context<Self>) -> Div {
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
            self.frames.request(window, cx, crate::hooks::window_hz);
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
        layer
    }

    pub(super) fn render_date_stage(&mut self, mut layer: Div, frame: &Frame, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let width = frame.width;
        let lang = frame.lang;
        let palette = frame.palette;
        let selected_date = frame.selected_date;
        let midnight = frame.midnight;
        let fold_ranges = &frame.fold_ranges;
        let switching = frame.switching;
        let clip_style = frame.clip_style;
        let range_counts = frame.range_counts;
        let has_filtered_items = frame.has_filtered_items;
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
                    ui_kit::i18n::t(lang, "dock.board_today").to_string()
                } else {
                    format!(
                        "{} {} · {}",
                        ui_kit::i18n::t(lang, "dock.board_range"),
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
                            .rounded(rs(4.))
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
                            .rounded(rs(12.))
                            .bg(palette.accent)
                            .text_size(fs(11.5))
                            .text_color(rgb(0xFFFFFF))
                            .cursor_pointer()
                            .child(ui_kit::i18n::t(lang, "dock.back_today"))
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
                        .child(ui_kit::i18n::t(lang, "dock.empty_today_title")),
                )
                .child(
                    div()
                        .text_size(fs(11.))
                        .text_color(rgb(0x6B6763))
                        .child(ui_kit::i18n::t(lang, "dock.empty_today_hint")),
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
                                .rounded(rs(10.))
                                .bg(palette.accent)
                                .text_size(fs(10.5))
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .child(format!(
                                    "{} →",
                                    ui_kit::i18n::t(lang, "dock.look_recent")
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
                                .child(ui_kit::i18n::t(lang, "rope.dock.items_unit")),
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
                            ui_kit::i18n::t(lang, "dock.opened_tap_close").to_string()
                        } else {
                            format!(
                                "{} {} {}",
                                ui_kit::i18n::t(lang, "dock.tap_to_open"),
                                count,
                                ui_kit::i18n::t(lang, "rope.dock.items_unit")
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
                        .child(ui_kit::i18n::t(lang, "dock.opened_tag")),
                );
            }
            layer = layer.child(card);
        }
        // 切换/绳结这些动效还在跑：逐帧预约（跑完自己停，静止零重绘）。
        if switching.is_some() || knot_animating || !self.copied.is_empty() {
            self.frames.request(window, cx, crate::hooks::window_hz);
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
                self.frames.request(window, cx, crate::hooks::window_hz);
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
                    .child(ui_kit::i18n::t(lang, "dock.empty_hint")),
            );
        }
        layer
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
mod tests {
    use super::{edge_shade, hanging_card_y, px, rope_y, ROPE_STROKE};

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
