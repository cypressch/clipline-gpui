//! 卡片舞台上的纸卡、堆叠与搜索命中。

use super::*;
use super::card_transfer::{self, PaperArgs, truncate_chars};
use crate::scale::font as card_font;
use crate::wind::slot_of;
use clip_store::item_file_invalid as item_invalid;
use gpui_kit::prelude::FluentBuilder;
use ui_kit::theme::with_alpha;

/// 同步冲突标签悬停动效的节拍：30fps 足够呼吸/抬升，别跟着高刷屏空烧。
fn conflict_pulse_hz(_: &gpui_kit::Window) -> Option<u32> {
    Some(30)
}

/// 卡面缩略图的解码目标：按当前卡片缩放取显示尺寸 ×2，量化到 64px 以便复用缓存。
fn card_thumb_target() -> (u32, u32) {
    let (width, height) = clip_core::scale::dimensions(clip_core::scale::percent());
    let bucket = |value: f32| ((value * 2.0) / 64.0).ceil().max(1.0) as u32 * 64;
    (bucket(width), bucket(height))
}

impl LineView {
    pub(super) fn render_cards(
        &mut self, frame: &Frame, scroll: CardScroll, window: &mut Window, cx: &mut Context<Self>,
    ) -> CardElements {
        let CardScroll { page, flash, offset, first } = scroll;
        let Frame { width, max_cards, stage_w, pitch, switching, lang, palette, clip_style, exiting, stack, amber, transition, exit_time, exit_count, .. } = *frame;
        // 卡面缩略图不再走 GPUI 的路径资源缓存（全局只增不减）；统一进本视图的预算缓存。
        let epoch = clip_store::history::asset_epoch();
        if self.images_epoch != epoch {
            self.images_epoch = epoch;
            self.images.clear();
        }
        self.images.flush_dropped(window);
        let (thumb_w, thumb_h) = card_thumb_target();
        let prefs = &frame.prefs;
        // 手动媒体：一帧只读一份同步快照，卡片只拿整理好的进度，渲染期不查库不扫盘。
        let media = &self.media_index;
        if media.animating() {
            let hz = if media.moving() { crate::hooks::window_hz } else { card_transfer::wait_hz };
            self.frames.request(window, cx, hz);
        }
        let quick = &frame.quick;
        let needle = &frame.needle;
        let visible_items = &frame.visible_items;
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
        if !window.is_window_hovered() {
            self.conflict_hover = None;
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
        self.request_visible_search_text(frame, first, cx);
        let media = &self.media_index;
        for (index, item) in visible_items.iter().enumerate().skip(first).take(max_cards + 2) {
            if frame.temp_slots.contains(&index) {
                let slot = slot_of(index, self.wind_anchor);
                let x = px(block_inset + pitch * index as f32 - offset + self.wind.dx(slot));
                let y = hanging_card_y((px(row_start) + x + cs(90.)).as_f32(), width) + px(self.wind.dy(slot));
                cards_surface = cards_surface.child(card_transfer::temp_card(frame, &media.temps[index - frame.temp_slots.start], x, y, cx));
                continue;
            }
            let Some(item) = item.map(|index| &self.items[index]) else {
                let x = px(block_inset + pitch * index as f32 - offset);
                let y = hanging_card_y((px(row_start) + x + cs(90.)).as_f32(), width);
                let topped: Vec<_> = frame.topped.iter().map(|&index| &self.items[index]).collect();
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
                y = y - px(crate::category::DRAG_LIFT);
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
            let hovered = !item.sync_conflict && self.hovered == Some(item.id);
            if hovered {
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
            let conflict_hover = self.conflict_hover.filter(|(id, _)| *id == item.id);
            if conflict_hover.is_some() {
                self.frames.request(window, cx, conflict_pulse_hz);
            }
            let conflict_phase = conflict_hover.map(|(_, at)| {
                let elapsed = at.elapsed().as_secs_f32();
                let eased = 1. - (1. - (elapsed / 0.16).min(1.)).powi(3);
                let pulse = (elapsed * std::f32::consts::TAU / 1.05).sin() * 0.5 + 0.5;
                (eased, pulse)
            });
            let press_item = (*item).clone();
            let on_press = cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.swallow_blank = true;
                // 浮层（稿纸/预览/菜单）盖在卡片上时，卡片自己不接鼠标：occlude 理论上
                // 已经拦住了，这里再兜一层，绝不在浮层后面武装拖出或开编辑。
                if this.menu.is_some() {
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
                        clip_core::model::Kind::Text | clip_core::model::Kind::Link | clip_core::model::Kind::Color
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
                            crate::category::RIGHT_HOLD_MS as u64,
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
            let show_actions = !self.multi && hovered && !drag_target;
            let number = index + 1 - usize::from(stack);
            let binding = quick.as_ref().and_then(|(keys, registered)| {
                (number <= 9 && registered[number - 1]).then(|| format!("{} · {}", keys[number - 1], ui_kit::i18n::t(lang, "quick.title")))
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
                    clip_core::model::Kind::Text | clip_core::model::Kind::Link | clip_core::model::Kind::Color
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
                        .rounded(rs(12.))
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
                                if !clip_win::remove_item(remove_id) {
                                    return;
                                }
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
                                let new_state = clip_win::toggle_pin(pin_id);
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
            let webdav_available = prefs.sync.webdav_available;
            let dav_badge_slot = webdav_available && item.kind != clip_core::model::Kind::File;
            // 多选没有四角操作按钮，左上角的云朵不需要为悬停让位。
            let dav_badge = (dav_badge_slot && !show_actions && !menu_target && !drag_target)
                .then_some(item.dav_synced);
            let code_badge_text = item.code_language.as_deref().map(|language| {
                if language.is_empty() {
                    ui_kit::i18n::t(lang, "card.code").to_string()
                } else {
                    clip_core::code::language_label(language)
                        .unwrap_or(language)
                        .to_string()
                }
            });
            // 悬停只换角标，不让正文跟着跳动；纸内标签不随卡片缩放。
            let label_in_card = !webdav_available && prefs.category_card_style == "label";
            let body_top = if label_in_card && code_badge_text.is_some() {
                cs(50.)
            } else if label_in_card {
                cs(30.).max(px(30.))
            } else if dav_badge_slot || code_badge_text.is_some() {
                cs(30.)
            } else {
                cs(14.)
            };
            // 代码语言标签：有云朵角标时排在它右侧，否则留在左上角；悬停让位给预览按钮。
            let language_badge = code_badge_text.map(|label| {
                let left = if dav_badge_slot {
                    cs(32.)
                } else if show_actions {
                    cs(8.) + cs(24.) * corner_push
                } else {
                    cs(8.)
                };
                let top = if label_in_card { cs(29.) } else { cs(7.) };
                let max_w = if dav_badge_slot { cs(46.) } else { cs(72.) };
                div()
                    .id(ElementId::Name(format!("card-language-{}", item.id).into()))
                    .absolute()
                    .left(left)
                    .top(top)
                    .h(cs(18.))
                    .max_w(max_w)
                    .px(cs(6.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(rs(9.))
                    .bg(palette.card)
                    .border_1()
                    .border_color(with_alpha(palette.ink_soft, 55))
                    .text_size(card_font(9.))
                    .text_color(palette.ink_soft)
                    .overflow_hidden()
                    .child(div().flex_shrink_0().size(px(4.)).rounded(rs(2.)).bg(palette.accent))
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                    )
                    .into_any_element()
            });
            let active_hit = self.hit_focus.filter(|(id, _)| *id == item.id).map(|(_, hit)| hit);
            let masked = clip_store::privacy::hides(item.sensitive);
            let needle: &str = if masked { "" } else { needle.as_ref() };
            let body_text = self.search_deep.get(&item.id).and_then(Option::as_deref).unwrap_or(&item.text);
            let spans = search::ranges(body_text, &needle);
            let cols = (cs(156.).as_f32() / card_font(13.).as_f32()) as usize;
            let hit = match active_hit { Some(i) => spans.get(i), None => spans.first() };
            let summary_spans = search::ranges(&item.text, &needle);
            let note_style = ui_card::NoteStyle::from_key(&prefs.note_card_style);
            let body_bottom = if note_style == ui_card::NoteStyle::Strip
                && item.note.as_deref().is_some_and(|note| !note.trim().is_empty())
            {
                px(54.)
            } else if prefs.show_source && item.source.is_some() {
                px(28.)
            } else {
                cs(14.)
            };
            let inline = summary_spans.get(active_hit.unwrap_or(0)).is_some_and(|hit| {
                let prefix = &item.text[..hit.end];
                let rows = if item.kind == clip_core::model::Kind::Text {
                    ((cs(204.) - body_top - body_bottom).as_f32()
                        / (card_font(13.) * 1.45).as_f32()) as usize
                } else {
                    7
                };
                prefix.chars().count() <= cols * rows && prefix.lines().count() <= rows
            });
            let snippet = hit.filter(|_| !inline);
            let text_card = |display| super::text_card::TextCard {
                display,
                sensitive: item.sensitive,
                code: item.code_language.is_some(),
                json: item.json,
                snippet: snippet.is_some(),
                needle,
                active: active_hit.map(|hit| if snippet.is_some() { 0 } else { hit }),
                top: body_top,
                bottom: body_bottom,
                lang,
                palette,
                highlight: amber,
            }.render(window);
            let body = if masked {
                text_card(clip_store::privacy::mask(&item.text))
            } else { match item.kind {
                // 文字卡：按设计稿留 14/12 的内边距，超出卡片直接裁掉。
                clip_core::model::Kind::Text => text_card(
                    snippet.map_or_else(|| item.text.clone(), |hit| search::snippet(body_text, hit, cols * 3)),
                ),
                // 链接卡：favicon 块 + 站点名 + 原始 URL。
                clip_core::model::Kind::Link => {
                    let host = truncate_chars(&link_host(&item.text), 24);
                    div()
                        .pt(body_top)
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
                clip_core::model::Kind::Color => {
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
                clip_core::model::Kind::Image => {
                    // 图片卡实测文件不在了：置灰提示，不再画图。
                    if item_invalid(item) {
                        div()
                            .p_3()
                            .size_full()
                            .flex()
                            .items_center()
                            .text_sm()
                            .text_color(palette.ink_soft)
                            .child(ui_kit::i18n::t(lang, "card.image_missing"))
                            .into_any_element()
                    } else {
                        // 图片卡：缩略图铺满整张卡片，来源/收藏/编号浮在图片之上。
                        // 圆角必须画在 img 自己身上：gpui 的 overflow_hidden 只按矩形裁，
                        // 子元素不会跟着父级圆角走，只给容器圆角的话整张图还是方角。
                        match item.thumb_path.clone().or_else(|| item.image_path.clone()) {
                            Some(path) => {
                                let data = self.images.render_get((path, thumb_w, thumb_h), |view: &mut LineView| &mut view.images, cx);
                                let cover = div()
                                    .absolute()
                                    .inset_0()
                                    .overflow_hidden()
                                    .rounded_tl(rs(10.))
                                    .rounded_tr(rs(10.))
                                    .rounded_bl(rs(10.))
                                    .rounded_br(rs(10.));
                                match data {
                                    Some(data) => cover.child(
                                        img(data)
                                            .w_full()
                                            .h_full()
                                            .object_fit(ObjectFit::Cover)
                                            .rounded(rs(10.)),
                                    ).into_any_element(),
                                    None => cover.into_any_element(),
                                }
                            }
                            None => div().into_any_element(),
                        }
                    }
                }
                clip_core::model::Kind::File => {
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
                        Some(path) => {
                            let data = self.images.render_get((path, thumb_w, thumb_h), |view: &mut LineView| &mut view.images, cx);
                            let cover = div()
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .rounded_tl(rs(10.))
                                .rounded_tr(rs(10.))
                                .rounded_bl(rs(10.))
                                .rounded_br(rs(10.));
                            match data {
                                Some(data) => cover.child(
                                    img(data)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Cover)
                                        .rounded(rs(10.)),
                                ).into_any_element(),
                                None => cover.into_any_element(),
                            }
                        }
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
                                    ui_kit::i18n::t(lang, "rope.menu.file").to_string()
                                });
                            // 元信息：替代原来那个「+N 个文件」，不再与吊牌重复报数。
                            let total = item.files.len();
                            let dirs = item.dir_count();
                            let meta = if item.pending_files > 0 {
                                format!("{} · {}", ui_kit::i18n::t(lang, "rope.dock.sync_files_pending"), item.pending_files)
                            } else if total == 0 {
                                String::new()
                            } else if dirs == total {
                                ui_kit::i18n::count_label(lang, total, "folder")
                            } else if dirs == 0 {
                                ui_kit::i18n::count_label(lang, total, "file")
                            } else {
                                ui_kit::i18n::count_label(lang, total, "items")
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
                                            ui_kit::i18n::t(lang, "card.missing").to_string()
                                        } else {
                                            meta
                                        }),
                                )
                                .into_any_element()
                        }
                    }
                }
            } };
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
            let card_style = ui_card::CardStyle::from_key(
                &app_state::read(cx).settings.category_card_style,
            );
            let category_mark = item
                .category_id
                .and_then(|cid| self.categories.iter().find(|cat| cat.id == cid))
                // 只有纸内的牛皮标签与左上预览按钮共用一处。
                .filter(|_| !label_in_card || !show_actions)
                .map(|cat| (card_style, crate::category::card_mark(card_style, cat, palette, webdav_available)));
            let note_id = item.id;
            let note_hovered = self.note_hovered == Some(note_id) && window.is_window_hovered();
            let display_note = item.note.as_deref().map(clip_store::privacy::display);
            let note_count = display_note.as_deref().map_or(0, |note| search::ranges(note, needle).len());
            let note_index = active_hit.and_then(|i| i.checked_sub(spans.len())).filter(|&i| i < note_count);
            let note_mark = display_note
                .as_deref()
                .filter(|body| !body.trim().is_empty())
                .map(|body| ui_card::note::card_note(note_style, body, palette, needle, note_hovered, note_index))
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
            let (note_mark_for_card, note_mark_behind) = if note_style == ui_card::NoteStyle::Strip {
                (note_mark, None)
            } else {
                (None, note_mark)
            };
            // 多选堆叠：只画第一项，后面几项用两张「幽灵纸」露纸边，剩余数量写在绳上的红吊牌里。
            // 幽灵纸必须画在卡片之前（GPUI 没有 z-index，后画的压住先画的），
            // 而且必须是卡片的**兄弟**节点：写进卡片子层会盖住正文。
            let stack_rest = if item.kind == clip_core::model::Kind::File {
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
                let amber = rgb(super::top::AMBER);
                let pulse = flash.map_or(0., |(_, t, _)| (1. - t / 0.32).max(0.));
                div().id(("top-card", id)).absolute().right(px(pin_right))
                    .bottom(px(4.)).size(px(22. + 2. * corner_push)).rounded(rs(11. + corner_push))
                    .bg(if active { amber } else { rgb(0xFFFFFF) }).shadow_sm()
                    .border_1().border_color(with_alpha(amber, (pulse * 200.) as u8))
                    .hover(move |s| s.bg(if active { rgb(0x96661C) } else { rgb(0xFFF2D4) }).border_color(amber))
                    .active(|s| s.bg(rgb(0xF4CB81)))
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
            let strip = if item.kind == clip_core::model::Kind::Image { hit.map(|hit| search::snippet(body_text, hit, 24)) }
                else if item.kind == clip_core::model::Kind::File { extra_path.get(file_index.unwrap_or(0)).cloned() }
                else { None };
            let body = if let Some(text) = strip {
                div().absolute().inset_0().child(body).child(
                div().absolute().left(cs(8.)).right(cs(8.)).bottom(cs(26.)).h(cs(24.))
                    .overflow_hidden().px(cs(5.)).rounded(rs(4.)).bg(palette.card).text_color(palette.ink)
                    .text_size(card_font(11.)).child(search::marked(text, &needle, active_hit.map(|_| 0), amber))
                ).into_any_element()
            } else { body };
            let paper = card_transfer::paper(PaperArgs {
                palette, clip_style, id: item.id, badge: number, multi: self.multi, binding,
                search_ticket: (count > 0).then_some((count, spans.len() > summary_spans.len(), active_hit.is_some())),
                corner_push, x: px(0.), y: y - hover_top, body, actions,
                // 关掉「显示来源信息」时卡片不画来源（采集侧也不再记录）。
                source: prefs.show_source.then(|| item.source.clone()).flatten(),
                source_icon: prefs.show_source.then(|| item.source_icon.clone()).flatten(),
                copied: self.copied.get(&item.id).map(|at| at.elapsed().as_secs_f32()),
                copied_label: ui_kit::i18n::t(lang, "app.copied"),
                accent: palette.accent,
                selected: self.selected.contains(&item.id),
                hovered,
                pinned: item.pinned,
                topped: item.topped_at.is_some(),
                top_button,
                top_flash: flash.map(|(_, t, _)| (t, prefs.reduced_motion)),
                missing: item_invalid(item),
                on_press, on_right, on_click,
                // 抬起量（风动 + 反馈动效）：阴影跟着散开，卡片才像被抬离绳面。
                wind_lift: (-(self.wind.dy(index) + jolt_dy)).max(0.0),
                menu_target: menu_target || drag_target,
                category_mark,
                note_mark: note_mark_for_card,
                dav_badge,
                language_badge,
                conflict_tag: item.sync_conflict.then(|| {
                    super::conflict_tag::render(
                        item.uid.clone(), item.id, conflict_phase, amber, palette, lang, cx,
                    )
                }),
                transfer: media.for_card(item.id, &item.uid),
            });
            // 让悬停监听与纸卡点击分属两个元素，按四角按钮时不会丢掉悬停。
            cards_surface = cards_surface.child(
                div()
                    .id(ElementId::Name(format!("card-hover-{hover_id}").into()))
                    .absolute()
                    .left(x)
                    .top(hover_top)
                    .w(cs(180.))
                    .h(cs(204.) + hover_lift)
                    .when(!item.sync_conflict, |card| {
                        card.on_hover(on_hover)
                            // 从窗口外回到原卡片时，GPUI 可能保留上次的元素命中状态。
                            .on_mouse_move(cx.listener(move |this, _, window, cx| {
                                if window.is_window_hovered() && this.hovered != Some(hover_id) {
                                    this.hovered = Some(hover_id);
                                    cx.notify();
                                }
                            }))
                    })
                    .opacity(reveal)
                    .child(paper),
            );
            cards_surface = card_transfer::attach_stack_badge(cards_surface, stack_rest, x, y, palette);
        }
        self.card_slides.retain(|id, _| self.card_bounds.contains_key(id));
        if self.hovered.is_some_and(|id| !self.card_bounds.contains_key(&id)) {
            self.hovered = None;
        }
        if let Some((id, _)) = self.conflict_hover
            && (!self.card_bounds.contains_key(&id)
                || !self.items.iter().any(|item| item.id == id && item.sync_conflict))
        {
            self.conflict_hover = None;
        }
        CardElements { surface: cards_surface, centers: card_centers, slide_now, sliding_controls, page_hit_count }
    }
}
