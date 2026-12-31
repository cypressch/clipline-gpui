//! 晾衣绳的分页、筛选、菜单、编辑与搜索动作。

use super::*;

// 横向卡片跨度更大，滚轮增量按 2.5 倍换算。
const HORIZONTAL_WHEEL_GAIN: f32 = 2.5;

impl LineView {
    pub(super) fn horizontal_scroll(&mut self, delta: f32, stepped: bool, cx: &mut Context<Self>) {
        if !self.horizontal_smooth || self.menu.is_some() || self.cat_manager || self.cat_pick.is_some()
            || self.note_target.is_some() || self.pocket.showing()
            || self.cat_drag_card.is_some_and(|(_, _, _, _, moved)| moved)
            || self.search_focused || crate::hooks::preview::is_open()
        {
            return;
        }
        let now = Instant::now();
        let animate = stepped && !app_state::read(cx).settings.reduced_motion;
        if self.smooth_motion.wheel((&mut self.scroll_offset, &mut self.scroll_target), delta * HORIZONTAL_WHEEL_GAIN, self.smooth_limit, animate, now) {
            self.scroll_shade_at = Some(now);
            cx.notify();
        }
    }

    pub(super) fn scroll_horizontal_home(&mut self, cx: &mut Context<Self>) {
        if self.status_filter.active() {
            self.scroll_status_home(cx);
            return;
        }
        if self.scroll_offset == 0. && self.scroll_target == 0. { return; }
        let now = Instant::now();
        self.scroll_target = 0.;
        self.smooth_motion.jump(&mut self.scroll_offset, 0., !app_state::read(cx).settings.reduced_motion, now);
        self.scroll_shade_at = Some(now);
        cx.notify();
    }

    pub(super) fn page_count(&self) -> usize {
        self.layout_slots.div_ceil(self.page_size.max(1)).max(1)
    }

    pub(super) fn turn_page(&mut self, step: i32, cx: &mut Context<Self>) {
        self.goto_page(self.page.saturating_add_signed(step as isize), cx);
    }

    pub(super) fn goto_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let page = page.min(self.page_count() - 1);
        if page == self.page { return; }
        let prefs = &app_state::read(cx).settings;
        let page_size = self.page_size.max(1);
        let stride = page_size as f32 * pitch();
        let target = page as f32 * stride;
        let delta = target - self.scroll_offset;
        self.page = page;
        self.page_editing = false;
        self.scroll_target = target;
        if prefs.reduced_motion {
            self.scroll_offset = target;
            self.scroll_animating = false;
            self.scroll_anim_start = None;
            self.wind.stop();
        } else {
            let now = Instant::now();
            // 跨多页只放入目标页附近的卡，避免闪过成串中间页。
            let far = delta.abs() > stride * 1.05;
            self.scroll_from = if far { target - delta.signum() * stride * 0.55 } else { self.scroll_offset };
            self.scroll_to = target;
            self.scroll_anim_start = Some(now);
            self.page_jump = far.then_some(now);
            self.scroll_duration = 0.21;
            self.scroll_animating = true;
            self.scroll_shade_at = Some(now);
            let anchor = (self.scroll_from.min(target) / pitch()).floor().max(0.) as usize;
            self.wind_anchor = anchor.saturating_sub(1);
            self.wind.begin(page, slots_for(page_size), false, false);
        }
        cx.notify();
    }

    /// 推进一帧滚动动画：按经过时间做 ease-out 插值，完成即停。
    pub(super) fn advance_scroll(&mut self) {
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
    pub(crate) fn start_single_jolt(&mut self, id: u64, cx: &mut Context<Self>) {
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
        !self.status_filter.active()
            && !self.status_filter.unavailable(item.id)
            && matches_filter(item, self.filter, self.favorites_only)
            && (self.filter != Some(clip_core::model::Kind::Text)
                || item.code_language.is_some() == self.code_only)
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
    pub(super) fn select_date(&mut self, range: Range) {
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


    /// 打开右键菜单：预览/编辑打开时不响应（菜单会盖住它们，逻辑上也対不上）。
    pub(super) fn open_menu(&mut self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some(CardMenu::new(id, at));
        // 首次打开立即切到菜单节拍。
        clip_win::input_wake::post(clip_win::hotkey::line_hwnd());
        // 同上：菜单一开就不再给这张卡记拖出。
        self.drag_origin = None;
        cx.notify();
    }

    /// 收起菜单：留 90ms 上抬淡出，帧同样由 render 预约。
    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if menu.closing.is_none() {
            menu.closing = Some(Instant::now());
        }
        crate::heartbeat_notify(cx);
    }

    /// 菜单动画收尾：关闭满 90ms 就彻底清掉；返回是否还需要继续画帧。
    pub(super) fn settle_menu_anim(&mut self) -> bool {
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
    pub(super) fn queue_copy(&mut self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
        let start = Instant::now();
        self.pending_copy.insert(id, start);
        let wait = clip_win::global_click::double_click_ms();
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
    pub(super) fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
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
                let pinned = clip_win::toggle_pin(id);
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
                clip_store::history::set_note(id, "");
                if let Some(entry) = self.items.iter_mut().find(|entry| entry.id == id) {
                    entry.note = None;
                }
                self.refresh_search(cx);
                self.cat_toast = Some((ui_kit::i18n::t(lang, "note.note_deleted").to_string(), Instant::now()));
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
                    if let Err(err) = clip_win::shell_open::open_path(&path) {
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
                if !clip_win::remove_item(id) {
                    self.close_menu(cx);
                    return;
                }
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
    pub(super) fn copy_item(&mut self, item: &clip_core::model::ClipItem, cx: &mut Context<Self>) -> bool {
        if self.status_filter.active() || clip_store::item_file_invalid(item) {
            return false;
        }
        let result = match item.kind {
            clip_core::model::Kind::Text | clip_core::model::Kind::Link | clip_core::model::Kind::Color => {
                // 内存里只有 160 字摘要，复制必须取全文，否则长文本会被截断。
                let full = clip_store::history::full_text(item.id).unwrap_or_else(|| item.text.clone());
                clip_win::copy_text(&full)
            }
            clip_core::model::Kind::File if item.pending_files > 0 => Err("本机缺少文件，无法复制整张卡片".into()),
            clip_core::model::Kind::File if item.files.is_empty() => Err("文件列表为空".into()),
            clip_core::model::Kind::File => clip_win::copy_files(&item.files),
            clip_core::model::Kind::Image => item
                .image_path
                .as_ref()
                .map(|path| clip_win::copy_image(path))
                .unwrap_or_else(|| Err("图片路径不存在".into())),
        };
        match result {
            Ok(()) => {
                // 自写剪贴板会被监听器去重，在成功回写后主动发一次通知。
                crate::hooks::notify::copied(item, None);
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
}

/// 开合动画的缓动（三次 ease-out）：120ms 这种时长用它跟贝塞尔视觉上分不出来。
pub(crate) fn ease_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

impl LineView {
    /// 快捷键聚焦搜索框，再按一次清词并退出输入。
    pub fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cat_manager || self.cat_pick.is_some() || self.note_target.is_some()
            || self.menu.is_some() || crate::hooks::preview::is_open()
        {
            return;
        }
        if self.vertical.search_open || (self.search_focused && window.is_window_active()) {
            self.cancel_search(window, cx);
        } else {
            let vertical = app_state::read(cx).settings.line_layout == clip_core::vertical::Layout::Vertical;
            if vertical {
                // GPUI 首次激活会写回创建时的窗口矩形，覆盖竖窗的原生贴边定位。
                if let Err(err) = clip_win::win_frame::activate_visible_rope(window) {
                    eprintln!("{err}");
                }
            } else {
                window.activate_window();
            }
            self.search.read(cx).focus_handle(cx).focus(window, cx);
            self.search_focused = true;
            self.vertical.search_open = vertical;
            clip_win::esc_hook::set_search_focused(true);
        }
        cx.notify();
    }

    /// 同时清掉输入、异步搜索结果与焦点。
    pub(super) fn cancel_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_search_pending = false;
        self.vertical.search_open = false;
        self.query.clear();
        self.reset_search_results();
        self.search.update(cx, |state, cx| state.set_value("", window, cx));
        self.search_focused = false;
        clip_win::esc_hook::set_search_focused(false);
        window.blur(cx);
    }

    pub(super) fn reset_search_results(&mut self) {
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

    pub(super) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let needle = self.query.trim().to_owned();
        if needle.is_empty() { return; }
        self.search_epoch = self.search_epoch.wrapping_add(1);
        self.search_deep.clear();
        self.search_hits = None;
        self.hit_focus = None;
        let epoch = self.search_epoch;
        cx.spawn(async move |this, cx| {
            let hits = cx.background_executor().spawn(async move { clip_store::history::search_ids(&needle) }).await;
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
    fn query_matches(&self, item: &clip_core::model::ClipItem) -> bool {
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
