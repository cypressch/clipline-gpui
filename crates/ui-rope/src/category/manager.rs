//! 分类筛选、管理面板状态与拖拽交互。

use super::marks::{DRAG_SLOP, MANAGER_ROW_GAP, MANAGER_ROW_H, right_press_is_drag};
use super::DEFAULT_CATEGORY_COLOR;
use crate::*;
use clip_core::model::Category;
use std::time::Duration;

/// 屏幕位移与滚动距离之和决定插入行；钳制到列表首尾。
fn row_destination(from: usize, distance: f32, last: usize) -> usize {
    let steps = (distance / (MANAGER_ROW_H + MANAGER_ROW_GAP)).round();
    ((from as f32 + steps).max(0.0) as usize).min(last)
}

/// 指针停在边缘时连续滚动；离两端越近速度越快。
fn edge_velocity(y: f32, top: f32, bottom: f32) -> f32 {
    const EDGE: f32 = 24.;
    let up = ((top + EDGE - y) / EDGE).clamp(0., 1.);
    let down = ((y - bottom + EDGE) / EDGE).clamp(0., 1.);
    (up - down) * 420.
}

/// 管理面板里正在被拖的一行。
pub(crate) struct CatRowDrag {
    /// 被拖的分类 id。
    pub(crate) id: i64,
    /// 按下时它在列表里的行号。
    pub(crate) from: usize,
    /// 按下时的 y（窗口坐标）。
    pub(crate) start_y: f32,
    start_offset: f32,
    started: Instant,
    /// 当前 y（窗口坐标）：跟手浮影按它画。
    pub(crate) cur_y: f32,
    /// 目标行号（松手就插到这里）。
    pub(crate) target: usize,
    /// 是否已经真的拖起来（位移 >6px）；没拖起来的那一按算「选中」。
    pub(crate) moved: bool,
}

/// 底栏里正在被拖的一颗分类胶囊。
pub(crate) struct PillDrag {
    pub(crate) id: i64,
    pub(crate) start_x: f32,
    pub(crate) cur_x: f32,
    pub(crate) moved: bool,
}

/// 分类相关的视图动作：筛选、管理面板、拖拽归类。
impl LineView {
    /// 重新读分类与计数（增删改之后调用；量小，直接重读）。
    pub(crate) fn reload_categories(&mut self) {
        self.categories = clip_store::history::categories();
        self.category_counts = clip_store::history::category_counts();
        if let Some(id) = self.category_filter {
            if !self.categories.iter().any(|cat| cat.id == id) {
                self.category_filter = None;
            }
        }
    }

    /// 点分类胶囊：按分类筛选（再点一次取消）。
    pub(crate) fn toggle_category_filter(&mut self, id: i64, cx: &mut Context<Self>) {
        self.category_filter = if self.category_filter == Some(id) {
            None
        } else {
            Some(id)
        };
        self.page = 0;
        self.scroll_offset = 0.0;
        self.scroll_target = 0.0;
        // 换一批了：整排「拨一下绳」（取消筛选也是状态变到另一批，同样要反馈）。
        self.start_row_jolt(cx);
        cx.notify();
    }

    /// 打开分类管理面板（新建态）。
    pub(crate) fn open_cat_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cat_manager = true;
        self.cat_scroll = ScrollHandle::new();
        self.cat_editing = None;
        self.cat_status = None;
        self.cat_color = DEFAULT_CATEGORY_COLOR;
        self.cat_row_drag = None;
        self.cat_picker = false;
        // 管理面板是浮层：别的浮层先收（和预览/菜单互斥）。
        self.preview = None;
        self.preview_at = None;
        self.preview_closing = None;
        self.menu = None;
        self.cat_pick = None;
        self.cat_pick_bounds = None;
        self.note_target = None;
        self.cat_name
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        cx.notify();
    }

    /// 关掉分类管理面板。
    pub(crate) fn close_cat_manager(&mut self, cx: &mut Context<Self>) {
        self.cat_manager = false;
        self.cat_manager_bounds = None;
        self.cat_row_drag = None;
        self.close_dye(cx);
        self.cat_status = None;
        cx.notify();
    }

    /// 管理面板里选中一行（进入改名/改色）。
    pub(crate) fn cat_begin_edit(
        &mut self,
        category: Option<&Category>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cat_editing = category.map(|cat| cat.id);
        self.cat_color = category.map(|cat| cat.color).unwrap_or(DEFAULT_CATEGORY_COLOR);
        let name = category.map(|cat| cat.name.clone()).unwrap_or_default();
        self.cat_status = None;
        self.cat_name
            .update(cx, |state, cx| state.set_value(name, window, cx));
        cx.notify();
    }

    /// 保存当前编辑（空名字 / 重名会留一行错误提示）。
    pub(crate) fn cat_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.cat_name.read(cx).value().to_string();
        let result = match self.cat_editing {
            Some(id) => clip_store::history::update_category(id, Some(&name), Some(self.cat_color)),
            None => clip_store::history::create_category(&name, self.cat_color).map(|_| ()),
        };
        match result {
            Ok(()) => {
                self.cat_status = None;
                self.cat_editing = None;
                self.cat_name
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.reload_categories();
            }
            Err(err) => self.cat_status = Some(err),
        }
        cx.notify();
    }

    /// 删分类（卡片保留、引用清空，库里同一次操作处理）。
    pub(crate) fn cat_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        clip_store::history::delete_category(id);
        if self.cat_editing == Some(id) {
            self.cat_editing = None;
        }
        self.reload_categories();
        cx.notify();
    }

    /// 拖拽排序：把 `id` 移到第 `target` 行，然后整表写回。
    fn cat_reorder(&mut self, id: i64, target: usize, cx: &mut Context<Self>) {
        let mut ids: Vec<i64> = self.categories.iter().map(|cat| cat.id).collect();
        let Some(from) = ids.iter().position(|value| *value == id) else {
            return;
        };
        let moved = ids.remove(from);
        let to = target.min(ids.len());
        ids.insert(to, moved);
        clip_store::history::reorder_categories(&ids);
        self.reload_categories();
        cx.notify();
    }

    /// 管理面板：按住一行开始拖。按下这一刻还不算拖（位移 >6px 才算），
    /// 所以「点一下选中」和「拖动排序」共用同一块区域。
    pub(crate) fn cat_row_drag_start(&mut self, id: i64, y: f32, window: &Window, cx: &mut Context<Self>) {
        let period = crate::hooks::window_interval(window);
        let Some(from) = self.categories.iter().position(|cat| cat.id == id) else {
            return;
        };
        self.skip_row_click = false;
        let started = Instant::now();
        self.cat_row_drag = Some(CatRowDrag {
            id,
            from,
            start_y: y,
            start_offset: self.cat_scroll.offset().y.as_f32(),
            started,
            cur_y: y,
            target: from,
            moved: false,
        });
        // 指针停住时也继续滚；释放在面板外时由左键状态兜底。
        cx.spawn(async move |this, cx| {
            let mut previous = started;
            loop {
                cx.background_executor().timer(period).await;
                let now = Instant::now();
                let dt = (now - previous).as_secs_f32().min(0.05);
                previous = now;
                let active = this.update(cx, |view, cx| {
                    let Some(drag) = &view.cat_row_drag else { return false; };
                    if drag.started != started { return false; }
                    if !clip_win::win_frame::left_button_down() {
                        view.finish_cat_row_drag(cx);
                        return false;
                    }
                    if drag.moved {
                        let y = drag.cur_y;
                        let bounds = view.cat_scroll.bounds();
                        let mut offset = view.cat_scroll.offset();
                        let next = (offset.y.as_f32() + edge_velocity(y, bounds.top().as_f32(), bounds.bottom().as_f32()) * dt)
                            .clamp(-view.cat_scroll.max_offset().y.as_f32(), 0.);
                        if next != offset.y.as_f32() {
                            offset.y = px(next);
                            view.cat_scroll.set_offset(offset);
                            view.update_cat_row_drag(y, cx);
                        }
                    }
                    true
                }).unwrap_or(false);
                if !active { break; }
            }
        }).detach();
        cx.notify();
    }

    /// 管理面板：拖动中更新目标行；返回是否真的在拖（真拖了就不该再触发「选中」）。
    pub(crate) fn update_cat_row_drag(&mut self, y: f32, cx: &mut Context<Self>) -> bool {
        let last = self.categories.len().saturating_sub(1);
        let Some(drag) = self.cat_row_drag.as_mut() else {
            return false;
        };
        drag.cur_y = y;
        let dy = y - drag.start_y;
        if dy.abs() > DRAG_SLOP {
            drag.moved = true;
        }
        // 按「行高 + 行间距」折算要插到第几行，再夹进合法范围。
        let distance = dy + drag.start_offset - self.cat_scroll.offset().y.as_f32();
        drag.target = row_destination(drag.from, distance, last);
        if drag.moved {
            cx.notify();
        }
        drag.moved
    }

    /// 管理面板：松手。真拖过就重排并落库；只是点一下就不动（留给 on_click 去选中）。
    pub(crate) fn finish_cat_row_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.cat_row_drag.take() else {
            return;
        };
        if !drag.moved {
            return;
        }
        // 拖过之后这一下松手不能再被当成「选中这一行」。
        self.skip_row_click = true;
        if drag.from != drag.target {
            self.cat_reorder(drag.id, drag.target, cx);
        }
        cx.notify();
    }

    /// 底栏胶囊：按住开始拖（同样位移 >6px 才算拖，没动就是点一下筛选）。
    ///
    /// 落点用**按下那一刻的胶囊矩形快照**算：拖动中会插落点标记、布局会变，实时算会自己追自己。
    pub(crate) fn pill_drag_start(&mut self, id: i64, x: f32, cx: &mut Context<Self>) {
        // 快照可能是上一帧的：分类已经不在了就别拖。
        if !self.categories.iter().any(|cat| cat.id == id) {
            return;
        }
        self.pill_drag = Some(PillDrag {
            id,
            start_x: x,
            cur_x: x,
            moved: false,
        });
        cx.notify();
    }

    /// 底栏胶囊：拖动中更新位置；返回是否真的在拖。
    pub(crate) fn update_pill_drag(&mut self, x: f32, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.pill_drag.as_mut() else {
            return false;
        };
        drag.cur_x = x;
        if (x - drag.start_x).abs() > DRAG_SLOP {
            drag.moved = true;
        }
        if drag.moved {
            cx.notify();
        }
        drag.moved
    }

    /// 底栏胶囊的落点：拖动中悬停到的那颗在列表里的位置（悬停判定比坐标稳）。
    pub(crate) fn pill_drop_index(&self) -> Option<usize> {
        let drag = self.pill_drag.as_ref()?;
        if !drag.moved {
            return None;
        }
        let target = self.cat_drop_target?;
        if target == drag.id {
            return None;
        }
        self.categories.iter().position(|cat| cat.id == target)
    }

    /// 底栏胶囊：松手。真拖过就重排并落库，没拖就留给 on_click 去切换筛选。
    pub(crate) fn finish_pill_drag(&mut self, cx: &mut Context<Self>) {
        let target = self.pill_drop_index();
        let Some(drag) = self.pill_drag.take() else {
            return;
        };
        self.cat_drop_target = None;
        if !drag.moved {
            return;
        }
        self.skip_pill_click = true;
        if let Some(target) = target {
            self.cat_reorder(drag.id, target, cx);
        }
        cx.notify();
    }

    /// 归类：把一张卡挂到分类上，并弹一条 1.2s 的提示。
    pub(crate) fn assign_category(
        &mut self,
        item_id: u64,
        category_id: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .categories
            .iter()
            .find(|cat| cat.id == category_id)
            .map(|cat| cat.name.clone())
        else {
            return;
        };
        // 已经是这个分类就不重复写库。
        let already = self
            .items
            .iter()
            .find(|item| item.id == item_id)
            .map(|item| item.category_id == Some(category_id))
            .unwrap_or(false);
        if !already {
            clip_store::history::assign_category(&[item_id], Some(category_id));
            if let Some(item) = self.items.iter_mut().find(|item| item.id == item_id) {
                item.category_id = Some(category_id);
            }
            self.category_counts = clip_store::history::category_counts();
        }
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
        let text = if lang == ui_kit::i18n::Lang::Zh {
            format!("已归到「{name}」")
        } else {
            format!("Filed to \"{name}\"")
        };
        let started = Instant::now();
        self.cat_toast = Some((text, started));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            let _ = this.update(cx, |view, cx| {
                if view.cat_toast.as_ref().is_some_and(|(_, at)| *at == started) {
                    cx.notify();
                }
            });
        }).detach();
        // 1.2s 后自己散掉。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.cat_toast.as_ref().is_some_and(|(_, at)| *at == started) {
                    view.cat_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 右键长按拖拽：更新位置与命中的分类胶囊，返回「是否已进入拖拽」。
    pub(crate) fn update_cat_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some((item_id, start, origin, _, moved)) = self.cat_drag_card else {
            return false;
        };
        let dx = (pos.x - origin.x).as_f32().abs();
        let dy = (pos.y - origin.y).as_f32().abs();
        if !right_press_is_drag(start.elapsed(), dx.max(dy)) {
            // 还没到阈值：按住不算拖拽，位置照记（下一帧的位移要从这儿算）。
            self.cat_drag_card = Some((item_id, start, origin, pos, false));
            return false;
        }
        self.cat_drag_card = Some((item_id, start, origin, pos, true));
        // 投放目标由胶囊自己的 hover 维护（进入记、离开清）；这里不要再按坐标覆盖，
        // 否则每一次 mouse_move 都会把已选中的胶囊清空，松手时永远没有目标。
        self.menu = None;
        if moved {
            // 已经在拖拽：只跟手，不重播动效。
            cx.notify();
        } else {
            // 鼠标甩出去这条路径第一次进入拖拽：也播一遍「拎起来」。
            self.start_drag_anim(cx);
        }
        true
    }

    /// 右键长按到点：进入拖拽并播「拎起来」动效。
    ///
    /// 长按（计时器到 250ms）和甩出去（位移 >6px）两条路径都汇到 `start_drag_anim`，
    /// 动效口径只此一处。
    pub(crate) fn arm_cat_drag(&mut self, cx: &mut Context<Self>) {
        let Some((item_id, start, origin, pos, moved)) = self.cat_drag_card else {
            return;
        };
        if moved {
            return;
        }
        self.cat_drag_card = Some((item_id, start, origin, pos, true));
        self.menu = None;
        self.start_drag_anim(cx);
    }

    /// 播一次拖拽起始动效：光环从卡片外沿扩 12px 散掉，跟随提示 90ms 淡入。
    ///
    /// 由绳内帧时钟推进，松手或播放完毕即停。
    fn start_drag_anim(&mut self, cx: &mut Context<Self>) {
        self.drag_anim = Some(Instant::now());
        cx.notify();
    }

    /// 松手：落在分类上就归类，落在空白就是取消。
    pub(crate) fn finish_cat_drag(&mut self, cx: &mut Context<Self>) {
        let Some((item_id, _, _, _, moved)) = self.cat_drag_card else {
            return;
        };
        let target = self.cat_drop_target;
        self.cat_drag_card = None;
        self.cat_drop_target = None;
        self.drag_anim = None;
        if moved {
            if let Some(category_id) = target {
                self.assign_category(item_id, category_id, cx);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{edge_velocity, row_destination};

    #[test]
    fn drag_target_accounts_for_scroll_and_clamps_at_both_ends() {
        assert_eq!(row_destination(9, 0., 9), 9);
        assert_eq!(row_destination(9, -34., 9), 8);
        assert_eq!(row_destination(2, 2. * 34., 9), 4);
        assert_eq!(row_destination(2, -1000., 9), 0);
        assert_eq!(row_destination(2, 1000., 9), 9);
        assert!(edge_velocity(15., 10., 150.) > 0.);
        assert_eq!(edge_velocity(80., 10., 150.), 0.);
        assert!(edge_velocity(145., 10., 150.) < 0.);
    }
}
