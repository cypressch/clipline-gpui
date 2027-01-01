//! 右键菜单绘制、同步子菜单和键盘交互。

use super::model::{DIVIDER_H, MENU_PAD_Y, MENU_W, MenuRow, ROW_H, menu_height, multi_rows, place, rows_for, stack_rows};
use crate::*;
use ui_card::glyph::{draw, IconSize};
use crate::actions::ease_out;
use ui_kit::i18n::{Lang, t};
use ui_kit::theme::with_alpha;
use gpui_kit::prelude::FluentBuilder;
use std::time::Duration;

mod media_list;
mod sync;

use self::sync::{SyncChoice, sync_choices};

const SUB_W: f32 = 228.0;
const SUB_ROW_H: f32 = 34.0;
const SUB_ROW_TALL: f32 = 44.0;
const SUB_VISIBLE: usize = 8;
const SENT_HOLD: Duration = Duration::from_millis(1200);

use ::sync::{
    sync_activity::{self, ManualDav, Transport},
    sync_lan_service::{Peer, Presence},
};

#[derive(Default, PartialEq, Eq)]
pub(crate) struct SyncMenuActivity {
    dav: Option<ManualDav>,
    dav_chunks: Option<(u64, u64)>,
    queued: Vec<bool>,
    lan: Option<(usize, Option<(u64, u64)>)>,
    sent: Vec<usize>,
    // 手动媒体进度：最多 8 条，活跃与待处理在前（快照已排好）。
    media: Vec<::sync::sync_activity::ManualMedia>,
}

fn sync_device_height(count: usize) -> f32 {
    count.clamp(1, SUB_VISIBLE) as f32 * SUB_ROW_H
}

fn with_progress(row: Stateful<Div>, progress: Option<(u64, u64)>, color: Rgba) -> Stateful<Div> {
    row.when_some(progress, |row, (done, total)| {
        row.h(px(SUB_ROW_TALL)).pb(px(SUB_ROW_TALL - SUB_ROW_H)).child(
            div().absolute().left(px(12.)).right(px(10.)).bottom(px(5.))
                .h(ui_kit::progress::track_height()).rounded_full().bg(rgb(0xEFE6DB))
                .child(div().h_full().w(relative(ui_kit::progress::ratio(done, total))).rounded_full().bg(color)),
        )
    })
}

fn cycle_sync_choice(choices: &[usize], current: usize, delta: isize) -> usize {
    let index = choices
        .iter()
        .position(|&choice| choice == current)
        .map_or(0, |i| {
            (i as isize + delta).rem_euclid(choices.len() as isize) as usize
        });
    choices[index]
}

fn sort_sync_targets(peers: &mut [Peer]) {
    peers.sort_by_key(|peer| {
        let rank = match peer.presence() {
            Presence::Online => 0,
            Presence::Reconnecting | Presence::Checking => 1,
            Presence::Offline => 2,
        };
        (rank, std::cmp::Reverse(peer.last_sync))
    });
}

fn unsupported_peer_reason(_peer: &Peer) -> Option<&'static str> {
    // 未来只接经认证的 supports_manual_card_receive（含旧包）。
    // 当前能力未知，不能从拒新包或断线推出不支持。
    version_reason(None)
}

fn version_reason(supports_manual_card_receive: Option<bool>) -> Option<&'static str> {
    (supports_manual_card_receive == Some(false)).then_some("rope.menu.sync.version_unsupported")
}

// 图标沿浅色纵带排列，分组结点与图标中心对齐。
fn divider(accent: Rgba) -> AnyElement {
    div().h(px(DIVIDER_H)).flex_none().flex().items_center().pl(px(17.)).pr(px(14.)).gap(px(15.))
        .child(div().size(px(4.)).rounded_full().bg(with_alpha(accent, 115)))
        .child(div().flex_1().h(px(1.)).bg(rgba(0x795B481A)))
        .into_any_element()
}

fn menu_icon(key: &'static str, color: Rgba) -> Div {
    div().size(px(20.)).flex_none().flex().items_center().justify_center()
        .child(draw(IconSize::Primary, key, color))
}

fn keycap(key: &'static str, color: Rgba) -> Div {
    let cap = div().h(px(17.)).min_w(px(20.)).flex_none().flex().items_center().justify_center()
        .rounded(rs(5.)).bg(with_alpha(color, 16)).text_color(color);
    match key {
        "›" => cap.bg(with_alpha(color, 0)).child(draw(IconSize::Inline, "right", color)),
        "↵" => cap.child(draw(IconSize::Inline, "enter", color)),
        _ => cap.px(px(5.)).text_size(fs(10.)).child(key),
    }
}

impl LineView {
    fn send_ids(&self, id: u64) -> Vec<u64> {
        if self.selected.contains(&id) {
            self.items
                .iter()
                .filter(|item| self.selected.contains(&item.id))
                .map(|item| item.id)
                .collect()
        } else {
            vec![id]
        }
    }

    fn selected_menu_rows(&self, lang: Lang) -> Vec<MenuRow> {
        multi_rows(lang, self.selected.len() <= 100)
    }

    pub(crate) fn open_sync_menu(&mut self, cx: &mut Context<Self>) {
        self.sync_targets = ::sync::sync_activity::snapshot()
            .lan_peers
            .map_or_else(
                || ::sync::sync_lan_service::peers().unwrap_or_default(),
                |peers| peers.to_vec(),
            );
        sort_sync_targets(&mut self.sync_targets);
        self.sync_scroll = ScrollHandle::new();
        self.sync_queue_revision = None;
        self.sync_receipts.clear();
        self.sync_sent_since = None;
        self.sync_menu_dav_pending = self.menu.and_then(|menu| {
            ::sync::sync_worker::pending_cards(&self.send_ids(menu.id))
        });
        self.sync_menu_dav_checked = Some(Instant::now());
        let (choices, _) = self.sync_choice_rows(cx);
        if let Some(menu) = self.menu.as_mut() {
            menu.sync_choice = choices.first().copied();
            menu.sync_opened = Instant::now();
            menu.sync_keyboard = false;
            cx.notify();
        }
        self.refresh_sync_menu(cx);
    }

    pub(crate) fn refresh_sync_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.filter(|menu| menu.sync_choice.is_some() && menu.closing.is_none()) else {
            return;
        };
        let snapshot = sync_activity::snapshot();
        let ids = self.send_ids(menu.id);
        let mut sent: Vec<_> = self.sync_receipts.iter()
            .filter_map(|(&row, receipt)| receipt.get().is_some().then_some(row))
            .collect();
        sent.sort_unstable();
        if !sent.is_empty() && self.sync_sent_since.get_or_insert_with(Instant::now).elapsed() >= SENT_HOLD {
            self.close_menu(cx);
            return;
        }
        let lan = snapshot.manual_lan.as_ref().filter(|manual| manual.ids == ids)
            .and_then(|manual| self.sync_targets.iter().position(|peer| peer.uid == manual.uid)
                .map(|index| (index, manual.bytes)));
        if self.sync_menu_dav_checked.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            self.sync_menu_dav_checked = Some(Instant::now());
            let pending = ::sync::sync_worker::pending_cards(&ids);
            if update_if_changed(&mut self.sync_menu_dav_pending, pending) {
                let (choices, _) = self.sync_choice_rows(cx);
                if let Some(menu) = self.menu.as_mut()
                    && menu.sync_choice.is_some_and(|choice| !choices.contains(&choice))
                {
                    menu.sync_choice = choices.first().copied();
                }
                crate::heartbeat_notify(cx);
            }
        }
        let dav = snapshot.manual_dav.as_ref()
            .filter(|(batch, _)| batch.iter().any(|id| ids.contains(id)))
            .map(|(_, state)| *state);
        let dav_chunks = if self.sync_menu_dav_pending.is_some() && dav == Some(ManualDav::Sending) {
            snapshot.active_for(Transport::Dav).and_then(|progress| progress.chunks)
        } else {
            None
        };
        let revision = ::sync::sync_lan_service::card_queue_revision();
        let queued = if self.sync_queue_revision == Some(revision) {
            self.sync_menu_activity.as_ref().map(|activity| activity.queued.clone()).unwrap_or_default()
        } else {
            self.sync_queue_revision = Some(revision);
            self.sync_targets.iter().map(|peer| ::sync::sync_lan_service::cards_queued(&peer.uid, &ids)).collect()
        };
        let next = SyncMenuActivity {
            lan,
            sent,
            dav,
            dav_chunks,
            media: snapshot.manual_media.iter().take(SUB_VISIBLE).cloned().collect(),
            queued,
        };
        if update_if_changed(&mut self.sync_menu_activity, Some(next)) {
            crate::heartbeat_notify(cx);
        }
    }

    pub(crate) fn close_sync_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(menu) = self.menu.as_mut()
            && menu.sync_choice.take().is_some()
        {
            menu.sync_bounds = None;
            cx.notify();
            return true;
        }
        false
    }

    fn lan_menu_available(cx: &App) -> bool {
        app_state::read(cx).settings.sync.lan_enabled && !::sync::sync_lan_service::paused()
    }

    fn run_sync_choice(&mut self, id: u64, index: usize, cx: &mut Context<Self>) {
        use crate::hooks::settings::{self, SyncTab};
        if self.sync_receipts.get(&index).is_some_and(|receipt| receipt.get().is_some()) {
            return;
        }
        if let Some(peer) = self.sync_targets.get(index) {
            if unsupported_peer_reason(peer).is_some() {
                return;
            }
            if peer.enabled && Self::lan_menu_available(cx) {
                self.send_to_peer(id, index, peer.clone(), cx);
            } else {
                // 已断开或局域网通道关着：点了去设置页接上，不留点不动的灰行。
                self.close_menu(cx);
                settings::open_sync(cx, SyncTab::Lan);
            }
            return;
        }
        match self.sync_choice_rows(cx).1.action(index) {
            Some(SyncChoice::Cloud) => self.queue_cloud(id, index, cx),
            Some(SyncChoice::Pairing) => {
                self.close_menu(cx);
                settings::open_sync_pairing(cx);
            }
            Some(SyncChoice::Settings) => {
                self.close_menu(cx);
                settings::open_sync(cx, SyncTab::Lan);
            }
            None => {}
        }
    }

    /// 云端手动发送：文件与目录卡属二期，这里再挡一层，展示藏了也进不了队列。
    fn queue_cloud(&mut self, id: u64, index: usize, cx: &mut Context<Self>) {
        if !self.cloud_row_shown(id) || !self.cloud_enabled(cx) { return; }
        if let Some(receipt) = ::sync::sync_worker::queue_cards(&self.send_ids(id)) {
            self.sync_receipts.insert(index, receipt);
            self.refresh_sync_menu(cx);
        }
    }

    fn send_to_peer(&mut self, id: u64, index: usize, peer: Peer, cx: &mut Context<Self>) {
        let ids = self.send_ids(id);
        if ids.is_empty() || (self.selected.contains(&id) && ids.len() != self.selected.len()) {
            return;
        }
        let (media, receipt) = crate::media_send::dispatch(&self.items, ids, &peer.uid);
        if let Some(receipt) = receipt {
            self.sync_receipts.insert(index, receipt);
            self.refresh_sync_menu(cx);
        } else if media { self.close_menu(cx); }
    }

    /// 菜单用键盘操作（↑↓ 换行 / ↵ 执行 / Del 删除）。
    ///
    /// 绳子窗口不抢焦点，键盘事件是 esc_hook 的全局钩子拦下来送到这里的。
    /// 返回前不改状态也会 notify：高亮行要跟着变。
    pub(crate) fn handle_menu_key(&mut self, vk: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu else { return; };
        let lang = ui_kit::i18n::resolve(&app_state::read(cx).settings.lang);
        let rows = if menu.id == crate::top::STACK_ID {
            stack_rows(lang)
        } else if self.selected.contains(&menu.id) {
            self.selected_menu_rows(lang)
        } else if let Some(item) = self.items.iter().find(|item| item.id == menu.id) {
            rows_for(item, lang)
        } else {
            self.menu = None;
            self.menu_bounds = None;
            return;
        };
        if let Some(index) = menu.sync_choice {
            let (choices, _) = self.sync_choice_rows(cx);
            match vk {
                0x0D if choices.contains(&index) => self.run_sync_choice(menu.id, index, cx),
                0x25 => {
                    self.close_sync_menu(cx);
                }
                0x26 | 0x28 => {
                    let delta = if vk == 0x26 { -1 } else { 1 };
                    let next = cycle_sync_choice(&choices, index, delta);
                    let menu = self.menu.as_mut().unwrap();
                    if next < self.sync_targets.len() {
                        self.sync_scroll.scroll_to_item(next);
                    }
                    menu.sync_choice = Some(next);
                    menu.sync_keyboard = true;
                    cx.notify();
                }
                0x27 => {
                    self.menu.as_mut().unwrap().sync_keyboard = true;
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        // 0x0D 回车 / 0x2E Del / 0x26 ↑ / 0x28 ↓（与 Win32 虚拟键码一致）。
        match vk {
            0x27 if rows
                .get(menu.hover.unwrap_or(0))
                .is_some_and(|r| r.action == MenuAction::Sync && r.enabled) =>
            {
                self.open_sync_menu(cx);
                self.menu.as_mut().unwrap().sync_keyboard = true;
            }
            0x0D => {
                let index = menu.hover.unwrap_or(0);
                if let Some(row) = rows.get(index) {
                    if row.enabled {
                        self.run_menu_action(row.action, window, cx);
                    }
                }
            }
            0x2E => self.run_menu_action(
                if self.selected.contains(&menu.id) {
                    MenuAction::Multi(crate::multi::Action::Delete)
                } else {
                    MenuAction::Delete
                },
                window,
                cx,
            ),
            0x26 | 0x28 => {
                let step: i32 = if vk == 0x26 { -1 } else { 1 };
                let len = rows.len() as i32;
                if len == 0 {
                    return;
                }
                let mut index = menu.hover.unwrap_or(0) as i32;
                // 跳过灰掉的行（失效卡的「预览」），循环一圈总能停在可用的行上。
                for _ in 0..len {
                    index = (index + step).rem_euclid(len);
                    if rows[index as usize].enabled {
                        break;
                    }
                }
                if let Some(menu) = self.menu.as_mut() {
                    menu.hover = Some(index as usize);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 渲染右键菜单；没有菜单（或卡片已不存在）时返回空列表。
    pub(crate) fn render_menu(
        &mut self,
        lang: Lang,
        palette: Palette,
        width: Pixels,
        height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(menu) = self.menu else {
            return Vec::new();
        };
        let rows = if menu.id == crate::top::STACK_ID {
            stack_rows(lang)
        } else if self.selected.contains(&menu.id) {
            self.selected_menu_rows(lang)
        } else if let Some(item) = self.items.iter().find(|item| item.id == menu.id) {
            rows_for(item, lang)
        } else {
            self.menu = None;
            self.menu_bounds = None;
            return Vec::new();
        };
        let menu_h = menu_height(&rows);
        let pos = place(menu.at, menu_h, size(width, height));
        // 命中范围含便签下面露出的那截，点到纸边也算「菜单内」。
        self.menu_bounds = Some(Bounds {
            origin: pos,
            size: size(px(MENU_W), px(menu_h)),
        });

        // 开合：出现落 10px/120ms + 90ms 淡入；关闭上抬 6px/90ms 淡出。只动 top 与 opacity。
        let closing = menu.closing;
        let (dy, alpha) = match closing {
            _ if app_state::read(cx).settings.reduced_motion => (0., if closing.is_some() { 0. } else { 1. }),
            Some(start) => {
                let p = (start.elapsed().as_secs_f32() / 0.09).clamp(0.0, 1.0);
                (-6.0 * p, 1.0 - p)
            }
            None => {
                let t = menu.opened.elapsed().as_secs_f32();
                let rise = ease_out(t / 0.12);
                (
                    -10.0 * (1.0 - rise),
                    (t / 0.09).clamp(0.0, 1.0),
                )
            }
        };

        let mut front = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .top(px(0.))
            .bottom(px(0.))
            .py(px(MENU_PAD_Y))
            .flex()
            .flex_col()
            .bg(rgb(0xFFFDFA))
            .rounded(rs(14.))
            .child(div().absolute().left(px(5.)).top(px(5.)).bottom(px(5.))
                .w(px(28.)).rounded(rs(10.)).bg(with_alpha(palette.accent, 16)))
            .shadow(vec![
                BoxShadow::new(px(0.), px(8.), Hsla::from(rgba(0x3E342E2E))).blur_radius(px(22.)),
                BoxShadow::new(px(0.), px(2.), Hsla::from(rgba(0x3E342E1A))).blur_radius(px(6.)),
            ])
            // 菜单面板要挡住背后的卡片：不然点菜单行时那张卡也会收到按下（武装拖出、
            // 按住一挪就成了 OLE 拖拽），悬停也会让卡片自己浮起来。
            .occlude();

        for (index, row) in rows.iter().enumerate() {
            if row.divider {
                front = front.child(divider(palette.accent));
            }
            let hovered = menu.hover == Some(index) && !closing.is_some();
            let danger = row.danger;
            let enabled = row.enabled;
            // 文字色：删除红、禁用次要灰、正常墨色（都按稿的对比度）。
            let text_color = if danger {
                rgb(0xC0352B)
            } else if !enabled {
                rgb(0x6F666B)
            } else {
                rgb(0x2E2A2C)
            };
            // 图标色：悬停跟强调色，删除浅红，禁用降到 45%（文字仍是 5.5:1）。
            let icon_color = if !enabled {
                with_alpha(rgb(0x9A918C), 115)
            } else if danger {
                rgb(0xD5857F)
            } else if hovered {
                palette.accent
            } else {
                rgb(0x9A918C)
            };
            let action = row.action;
            let mut entry = div()
                .id(ElementId::Name(format!("menu-row-{index}").into()))
                .h(px(ROW_H))
                .ml(px(5.)).mr(px(if index == 0 { 30. } else { 5. }))
                .pl(px(7.)).pr(px(6.)).rounded(rs(9.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(fs(13.))
                .text_color(text_color)
                // 行自己也吞掉按下，别让根层把这一下当成「点空白」收起绳子。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event, _window, _cx| {
                        this.swallow_blank = true;
                    }),
                )
                .on_hover(cx.listener(move |this, is_hovered: &bool, _window, cx| {
                    if *is_hovered {
                        let changed =
                            this.menu.as_ref().map(|menu| menu.hover) != Some(Some(index));
                        if changed {
                            if let Some(menu) = this.menu.as_mut() {
                                menu.hover = Some(index);
                                if action != MenuAction::Sync {
                                    menu.sync_choice = None;
                                }
                            }
                            if action == MenuAction::Sync && enabled {
                                let opened = this.menu.map(|menu| menu.opened);
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(120))
                                        .await;
                                    let _ = this.update(cx, |this, cx| {
                                        if this.menu.is_some_and(|menu| {
                                            Some(menu.opened) == opened
                                                && menu.hover == Some(index)
                                                && menu.sync_choice.is_none()
                                                && menu.closing.is_none()
                                        }) {
                                            this.open_sync_menu(cx);
                                        }
                                    });
                                })
                                .detach();
                            }
                            cx.notify();
                        }
                    }
                }));
            if enabled {
                let tint = if danger { text_color } else { palette.accent };
                entry = entry.active(move |s| s.bg(with_alpha(tint, 48)));
                if hovered {
                    entry = entry.bg(with_alpha(tint, 26));
                }
            }
            entry = entry.child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(ui_card::glyph::icon(row.glyph, icon_color)),
            );
            let label: SharedString =
                if action == MenuAction::Sync && self.selected.contains(&menu.id) {
                    row.label
                        .replace("{n}", &self.selected.len().to_string())
                        .into()
                } else {
                    row.label.into()
                };
            entry = entry.child(div().ml(px(8.)).flex_1().min_w_0().truncate().child(label));
            if let Some(key) = row.key {
                entry = entry.child(keycap(key, icon_color));
            }
            if enabled {
                entry = entry.cursor_pointer().on_click(cx.listener(
                    move |this, _event, window, cx| {
                        this.run_menu_action(action, window, cx);
                    },
                ));
            } else {
                entry = entry.cursor_default();
            }
            front = front.child(entry);
        }
        // 关闭键与首行分开命中，保留原菜单高度和子菜单锚点。
        front = front.child(ui_card::glyph::action(
            ui_card::glyph::IconSize::Inline,
            div().id("card-menu-close").absolute().top(px(MENU_PAD_Y + 5.)).right(px(5.))
                .size(px(22.)).flex().items_center().justify_center().rounded(rs(6.))
                .occlude().cursor_pointer().hover(move |s| s.bg(with_alpha(palette.accent, 28)))
                .active(|s| s.opacity(0.65)),
            "close", if lang == Lang::Zh { "关闭" } else { "Close" }, palette.ink_soft,
        ).on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.close_menu(cx);
        })));

        let mut layers = vec![
            div()
                .absolute()
                .left(pos.x)
                .top(pos.y + px(dy))
                .w(px(MENU_W))
                .h(px(menu_h))
                .opacity(alpha)
                .child(front)
                .into_any_element(),
        ];
        self.menu.as_mut().unwrap().sync_bounds = None;
        if let Some(choice) = menu.sync_choice.filter(|_| closing.is_none()) {
            let cloud_row = self.cloud_row_shown(menu.id);
            let peers = &self.sync_targets;
            let n = peers.len();
            let lan_available = Self::lan_menu_available(cx);
            let (_, tail) = sync_choices(peers, lan_available, cloud_row);
            let activity = self.sync_menu_activity.as_ref();
            let registered = self.sync_menu_dav_pending.is_some();
            let cloud_enabled = self.cloud_enabled(cx);
            let dav_status = activity.and_then(|state| state.dav);
            let dav_progress = activity.and_then(|state| state.dav_chunks);
            let lan = activity.and_then(|state| state.lan);
            let device_height = sync_device_height(n) + if n <= SUB_VISIBLE && lan.is_some_and(|(_, progress)| progress.is_some()) {
                SUB_ROW_TALL - SUB_ROW_H
            } else {
                0.
            };
            let sent = |index| activity.is_some_and(|state| state.sent.contains(&index));
            let media = activity.map_or(&[][..], |state| state.media.as_slice());
            // 手动媒体那块：一行小标题 + 最多 8 行进度。
            let media_height = if media.is_empty() { 0. } else { 33. + SUB_ROW_H * media.len() as f32 };
            let h = (12.
                + 31.
                + 6.
                + 44.
                + DIVIDER_H
                + 2. * SUB_ROW_H
                + device_height
                + media_height
                + if n == 0 && lan_available {
                    SUB_ROW_H
                } else {
                    0.
                }
                + if dav_progress.is_some() { SUB_ROW_TALL - SUB_ROW_H } else { 0. }
                // 云端那一块整块不画时，高度也要跟着收，否则底下留一条空白。
                - if tail.cloud.is_none() { 22. + SUB_ROW_H } else { 0. })
            .min((height.as_f32() - 16.).max(1.));
            let anchor = rows
                .iter()
                .position(|row| row.action == MenuAction::Sync)
                .unwrap_or(0);
            let dy = MENU_PAD_Y
                + ROW_H * anchor as f32
                + DIVIDER_H * rows[..anchor].iter().filter(|row| row.divider).count() as f32;
            let mut at = sync_position(pos, dy, h, size(width, height));
            let fade = if app_state::read(cx).settings.reduced_motion {
                1.
            } else {
                (menu.sync_opened.elapsed().as_secs_f32() / 0.060).min(1.)
            };
            if fade < 1. {
                at.x = (at.x - px(4. * (1. - fade))).max(px(8.));
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            self.menu.as_mut().unwrap().sync_bounds = Some(Bounds {
                origin: at,
                size: size(px(SUB_W), px(h)),
            });
            let mut panel = div()
                .id("send-card-panel")
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(SUB_W))
                .h(px(h))
                .py(px(6.))
                .rounded(rs(14.))
                .bg(rgb(0xFFFDFA))
                .shadow_md()
                .opacity(fade)
                .overflow_y_scroll()
                .occlude()
                .text_size(fs(13.))
                .text_color(rgb(0x2E2A2C));

            let title = |text, count: String| {
                div()
                    .h(px(22.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(fs(10.5))
                    .text_color(rgb(0x8A807B))
                    .child(text)
                    .child(count)
            };
            if let Some(item) = self.items.iter().find(|item| item.id == menu.id) {
                let (kind, excerpt) = match item.kind {
                    clip_core::model::Kind::Image => (ui_kit::i18n::t(lang, "rope.menu.image"), ui_kit::i18n::t(lang, "rope.menu.image")),
                    clip_core::model::Kind::File => (ui_kit::i18n::t(lang, "rope.menu.file"), item.text.as_str()),
                    clip_core::model::Kind::Link => (ui_kit::i18n::t(lang, "rope.menu.link"), item.text.as_str()),
                    _ => (ui_kit::i18n::t(lang, "rope.menu.text"), item.text.as_str()),
                };
                let multi = self.selected.contains(&menu.id) && self.selected.len() > 1;
                let count = if multi {
                    self.selected.len()
                } else {
                    item.text.lines().count().max(1)
                };
                let unit = if multi {
                    ui_kit::i18n::t(lang, "rope.menu.cards")
                } else {
                    ui_kit::i18n::t(lang, "rope.menu.lines")
                };
                panel = panel.child(
                    div()
                        .mx(px(8.))
                        .mb(px(6.))
                        .h(px(31.))
                        .px(px(8.))
                        .rounded(rs(9.))
                        .bg(with_alpha(palette.accent, 20))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(fs(11.))
                        .child(sync_pill(
                            if multi {
                                ui_kit::i18n::t(lang, "rope.menu.selection")
                            } else {
                                kind
                            },
                            rgb(0x5C5651),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(excerpt.lines().next().unwrap_or("").to_owned()),
                        )
                        .child(div().flex_shrink_0().child(format!("{count}{unit}"))),
                );
            }
            let id = menu.id;
            // 手动媒体块先建好：它要用 &mut cx，不能和下面的行闭包抢借用。
            let media_rows = media_list::build(media, lang, cx);
            // 每一行都能点：灰行不出死点，点了走设置对应的标签（见稿 §5）。
            let row = |index, icon: Div, name: String, detail: Div| {
                let enabled = tail.cloud != Some(index) || cloud_enabled;
                let focused = enabled && index == choice && menu.sync_keyboard;
                div()
                    .id(("sync-target", index))
                    .relative()
                    .h(px(SUB_ROW_H))
                    .mx(px(5.)).rounded(rs(9.))
                    .pl(px(7.)).pr(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_2()
                    .border_color(with_alpha(palette.accent, if focused { 140 } else { 0 }))
                    .when(enabled, |el| {
                        el.active(move |s| s.bg(with_alpha(palette.accent, 46))).when(!focused, |el| el.hover(|style| style.bg(with_alpha(palette.accent, 22))))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_sync_choice(id, index, cx);
                            }))
                    })
                    .when(!enabled, |el| el.opacity(0.65))
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(detail.flex_shrink_0())
                    .when(focused, |el| el.child(keycap("↵", palette.accent)))
            };
            panel = panel.child(title(
                ui_kit::i18n::t(lang, "rope.menu.local_devices"),
                format!("{n}{}", ui_kit::i18n::t(lang, "rope.menu.device_count_suffix")),
            ));
            if n == 0 {
                panel = panel.child(
                    div()
                        .px(px(12.))
                        .h(px(SUB_ROW_H))
                        .text_size(fs(11.))
                        .text_color(rgb(0x766D68))
                        .child(t(lang, "rope.menu.sync.no_send_targets")),
                );
                if let Some(pairing) = tail.pairing {
                    panel = panel.child(row(
                        pairing,
                        menu_icon("plus", palette.accent),
                        ui_kit::i18n::t(lang, "rope.menu.open_pairing_window").into(),
                        div(),
                    ));
                }
            }
            let mut device_rows = div()
                .id("sync-device-list")
                .h(px(device_height))
                .flex_shrink_0()
                .overflow_y_scroll()
                .track_scroll(&self.sync_scroll);
            for (index, peer) in peers.iter().enumerate() {
                let icon = crate::hooks::settings::device_icon(palette, &peer.name, 20.);
                if let Some(reason) = unsupported_peer_reason(peer) {
                    device_rows = device_rows.child(
                        row(index, icon, peer.name.clone(), div().text_size(fs(10.)).child(t(lang, reason)))
                            .text_color(rgb(0x766D68)).opacity(0.6),
                    );
                    continue;
                }
                let presence = if lan_available {
                    peer.presence()
                } else {
                    Presence::Offline
                };
                let color = match presence {
                    Presence::Online => rgb(0x4A7C59),
                    Presence::Reconnecting | Presence::Checking => rgb(0xC08A2E),
                    Presence::Offline => rgb(0xC9C3BE),
                };
                let transfer = lan.filter(|(target, _)| *target == index);
                let detail = if transfer.is_some() {
                    sync_pill(t(lang, "rope.menu.sending"), rgb(0xA06918))
                } else if sent(index) {
                    sync_pill(t(lang, "rope.menu.sync.sent"), rgb(0x4A7C59))
                } else if activity.and_then(|state| state.queued.get(index)) == Some(&true) {
                    sync_pill(ui_kit::i18n::t(lang, "rope.menu.queued"), rgb(0xA06918))
                } else if !peer.enabled {
                    sync_pill(t(lang, "settings.sync.disconnected"), rgb(0xC9C3BE))
                } else if matches!(presence, Presence::Reconnecting | Presence::Checking) {
                    sync_pill(t(lang, "settings.sync.reconnecting"), color)
                } else {
                    let time = if presence == Presence::Online {
                        peer.last_sync
                    } else {
                        peer.last_seen
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(fs(10.5))
                        .text_color(rgb(0x766D68))
                        .child(div().size(px(6.)).rounded_full().bg(color))
                        .child(
                            time.map(clip_win::timefmt::day_and_time)
                                .unwrap_or_else(|| {
                                    if presence == Presence::Offline {
                                        t(lang, "rope.dock.offline").into()
                                    } else {
                                        "—".into()
                                    }
                                }),
                        )
                };
                device_rows = device_rows.child(with_progress(
                    row(index, icon, peer.name.clone(), detail),
                    transfer.and_then(|(_, progress)| progress),
                    rgb(0xA06918),
                ));
            }
            if n > 0 {
                panel = panel.child(device_rows);
            }
            // 手动媒体：只读进度，终态多一颗 ✕（见 media_list）。
            for element in media_rows {
                panel = panel.child(element);
            }
            // 云端那一块只在允许的卡片上画：文件与目录卡连标题都不出现。
            if let Some(cloud) = tail.cloud {
                let (label, color) = match dav_status.filter(|_| registered) {
                    _ if !cloud_enabled && registered && app_state::read(cx).settings.sync.webdav_available => {
                        (t(lang, "rope.menu.sync.cloud_nothing_pending"), rgb(0x766D68))
                    }
                    _ if !cloud_enabled && registered => (t(lang, "rope.menu.sync.cloud_unavailable"), rgb(0x766D68)),
                    Some(ManualDav::Queued) => (ui_kit::i18n::t(lang, "rope.menu.cloud_queued"), rgb(0xA06918)),
                    Some(ManualDav::Sending) => (ui_kit::i18n::t(lang, "rope.menu.sending"), rgb(0xA06918)),
                    Some(ManualDav::Uploaded) | None if registered => (t(lang, "rope.menu.send"), rgb(0x4A7C59)),
                    Some(ManualDav::Uploaded) => (t(lang, "rope.menu.uploaded"), rgb(0x4A7C59)),

                    Some(ManualDav::Failed) => {
                        (ui_kit::i18n::t(lang, "rope.menu.unconfirmed_retry"), rgb(0xAA4747))
                    }
                    None => (t(lang, "settings.sync.not_registered"), rgb(0x766D68)),
                };
                let label = if sent(cloud) { t(lang, "rope.menu.sync.uploaded") } else { label };
                panel = panel
                    .child(title(ui_kit::i18n::t(lang, "rope.menu.cloud"), String::new()))
                    .child(with_progress(
                        row(cloud, menu_icon("cloud", palette.ink_soft), t(lang, "rope.menu.webdav").into(), sync_pill(label, color)),
                        dav_progress,
                        color,
                    ))
                    .child(div().mx(px(12.)).my(px(5.)).h(px(1.)).bg(rgb(0xE3DDD8)));
            }
            panel = panel.child(row(
                tail.settings,
                menu_icon("controls", palette.ink_soft),
                t(lang, "rope.menu.sync.manage_devices").into(),
                keycap("›", palette.ink_soft),
            ));
            layers.push(panel.into_any_element());
        }
        layers
    }
}

fn sync_pill(label: &str, color: Rgba) -> Div {
    div()
        .h(px(18.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(rs(5.))
        .text_size(fs(10.))
        .text_color(color)
        .bg(with_alpha(color, 24))
        .child(label.to_owned())
}

fn sync_position(pos: Point<Pixels>, row_y: f32, h: f32, viewport: Size<Pixels>) -> Point<Pixels> {
    let x = pos.x.as_f32();
    let right = x + MENU_W + 4.;
    let max_x = (viewport.width.as_f32() - SUB_W - 8.).max(8.);
    let left = if right <= max_x {
        right
    } else {
        (x - SUB_W - 4.).clamp(8., max_x)
    };
    let top = (pos.y.as_f32() + row_y).clamp(8., (viewport.height.as_f32() - h - 8.).max(8.));
    point(px(left), px(top))
}

#[cfg(test)]
mod tests;
