//! 晾衣绳的分页、筛选、菜单、编辑与搜索动作。

use super::*;

impl LineView {
    /// 翻页：平滑模式走动画，翻页模式直接跳。
    pub(super) fn turn_page(&mut self, step: i32, smooth: bool, cx: &mut Context<Self>) {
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
    fn start_single_jolt(&mut self, id: u64, cx: &mut Context<Self>) {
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

    /// 打开预览：图片卡直接开无边框预览窗（独立窗，可缩放），其它类型回纸卡浮层。
    pub(super) fn open_preview(&mut self, id: u64, cx: &mut Context<Self>) {
        // 图片卡：新窗口，纸卡预览不参与（多图网格点格子也走同一条路）。
        if let Some(item) = self.items.iter().find(|item| item.id == id) {
            if item.kind == clip_core::model::Kind::Image {
                if let Some(target) = crate::hooks::preview::Target::of_item(item) {
                    crate::hooks::preview::open(target, cx);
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
    pub(super) fn close_preview(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.preview.take() else {
            return;
        };
        self.preview_at = None;
        self.preview_closing = Some((id, Instant::now()));
        cx.notify();
    }

    /// 收尾：动画走完了就清状态（由 render 每帧调一次）。
    pub(super) fn settle_preview_anim(&mut self) -> bool {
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
    pub(super) fn open_menu(&mut self, id: u64, at: Point<Pixels>, cx: &mut Context<Self>) {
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
    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        if menu.closing.is_none() {
            menu.closing = Some(Instant::now());
        }
        cx.notify();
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
                self.cat_toast = Some((ui_kit::i18n::t(lang, "note_deleted").to_string(), Instant::now()));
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
                clip_win::remove_item(id);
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

    /// 打开预览浮层，并把这条的备注载入编辑器（链接卡用）。
    /// 打开预览浮层（链接卡不再有备注编辑，只展示内容）。
    pub(super) fn preview_card(&mut self, id: u64, cx: &mut Context<Self>) {
        self.editing = None;
        self.open_preview(id, cx);
        cx.notify();
    }

    /// 打开编辑浮层（稿纸卡），正文由数据层取全文。
    ///
    /// 卡片列表里只剩 preview 摘要（≤160 字），所以三个入口（双击 / 右键「编辑内容」/
    /// 悬停左下 ✎）都得先回数据层拿全文；拿不到（已被淘汰/替换）才回退到摘要，
    /// 不能直接把空串塞进编辑器——那就是「点 ✎ 打开是空的」那个 bug。
    pub(super) fn begin_edit_full(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let full = clip_store::history::full_text(id).unwrap_or_else(|| {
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
    pub(super) fn editor_dirty(&self, cx: &Context<Self>) -> bool {
        // 没在编辑就没有「未保存」这回事。
        if self.editing.is_none() {
            return false;
        }
        self.editor.read(cx).value().as_ref() != self.editing_original
    }

    /// 保存编辑结果：先写 SQLite，再刷新绳上的摘要；稿纸短暂显示「已保存」。
    ///
    /// 没改动、或字数超限时不做事（此时按钮本来就是灰的，防止快捷键也能穿过去）。
    pub(super) fn save_edit(&mut self, cx: &mut Context<Self>) {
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
        let Some(updated) = clip_win::update_text(id, &text) else {
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "save_failed", "");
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
    pub(super) fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_none() || self.editor_closing.is_some() {
            return;
        }
        self.editor_closing = Some(Instant::now());
        cx.notify();
    }

    /// 编辑浮层动画收尾：关闭满 90ms 就清掉状态；返回是否还要继续画帧。
    pub(super) fn settle_editor_anim(&mut self) -> bool {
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
pub(super) const EDIT_LIMIT: usize = 20_000;

/// 开合动画的缓动（三次 ease-out）：120ms 这种时长用它跟贝塞尔视觉上分不出来。
pub(super) fn ease_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

impl LineView {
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
