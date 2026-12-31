//! 卡片纸面参数组与手动媒体快照索引。
//!
//! 这里只做两件事：把渲染一张纸卡要传的一大组参数收进 [`PaperArgs`]，
//! 以及把同步快照整理成「卡片 → 传输进度」的索引。索引只读传进来的快照，
//! 渲染期不查库、不扫盘。

use super::*;
use ::sync::sync_activity::{self, ManualMedia};
use ::sync::sync_lan_service::{MediaControl, control_media, request_media_accept};
use ui_card::cards::card;
use ui_card::clip::ClipStyle;
use ui_card::scale::font as card_font;
use ui_card::transfer::{CardTransferUi, TransferDirection, TransferState};

/// 等待接收时的出帧节拍：卡片要能刷新，但没必要跟着屏幕刷新率走。
pub(super) fn wait_hz(_: &gpui_kit::Window) -> Option<u32> {
    Some(4)
}

/// 完成态进度条在卡上停留的时间，与菜单里那句「已发送 ✓」一致。
const COMPLETE_HOLD: std::time::Duration = std::time::Duration::from_millis(1200);

/// 计数吊牌几何（稿：40×24，left 136 / top −30 —— 卡外右上角）。
const TAG_W: f32 = 40.0;
const TAG_H: f32 = 24.0;
const TAG_LEFT: f32 = 136.0;
const TAG_TOP: f32 = -30.0;
/// 细绳长度：吊牌下沿（−30 + 24 = −6）往下 6px 正好接到卡片上沿 y = 0。
const TAG_THREAD: f32 = 6.0;

// ── 手动媒体快照索引 ──

/// 一次渲染共用的一份索引；从同步快照整理，渲染期不读库。
#[derive(Default)]
pub(crate) struct MediaIndex {
    revision: u64,
    expires: Option<Instant>,
    /// 发送方向：按发起时的卡片 uid 找进度条。
    send: HashMap<String, CardTransferUi>,
    /// 接收完成：按建好的本地卡 id 找完成态（只留 1,200 ms）。
    complete: HashMap<u64, CardTransferUi>,
    /// 还没建卡的接收任务：在卡片区画临时卡。
    pub(super) temps: Vec<TempCard>,
    /// 本帧之后是否还要继续出帧（流式进度要跟着走）。
    animating: bool,
    /// 真的有字节在动：只有这两种情况按屏幕节拍出帧。
    moving: bool,
}

pub(super) struct TempCard {
    pub(super) offer_id: String,
    pub(super) peer_uid: String,
    pub(super) title: String,
    pub(super) transfer: CardTransferUi,
    device_row: i64,
    started_at: Instant,
}

impl MediaIndex {
    pub(crate) fn refresh(&mut self) -> bool {
        if let Some((revision, rows)) = sync_activity::media_since(self.revision) {
            *self = Self::from_rows(&rows);
            self.revision = revision;
            return true;
        }
        if self.expires.is_some_and(|at| Instant::now() >= at) {
            let snapshot = sync_activity::snapshot();
            *self = Self::from_rows(&snapshot.manual_media);
            self.revision = snapshot.media_revision;
            return true;
        }
        false
    }

    fn from_rows(rows: &std::collections::VecDeque<ManualMedia>) -> Self {
        let mut index = Self::default();
        for row in rows {
            let transfer = transfer_of(row);
            index.moving |= transfer.state == TransferState::Running;
            if row.direction == "send" {
                index.animating |= !transfer.finished();
                index.send.insert(row.card_uid.clone(), transfer);
                continue;
            }
            match row.local_card_id.filter(|_| transfer.finished()) {
                Some(id) => {
                    // 完成态只保留 1,200 ms，之后靠一次补帧把它抹掉。
                    if recently_completed(row) {
                        let deadline = row.completed_at.unwrap() + COMPLETE_HOLD + std::time::Duration::from_millis(100);
                        index.expires = Some(index.expires.map_or(deadline, |at| at.min(deadline)));
                        index.complete.insert(id as u64, transfer);
                        index.animating = true;
                    }
                }
                None if !transfer.finished() => {
                    index.animating = true;
                    index.temps.push(TempCard {
                        device_row: row.device_row,
                        started_at: row.started_at,
                        offer_id: row.offer_id.clone(),
                        peer_uid: row.peer_uid.clone(),
                        title: row.title.clone(),
                        transfer,
                    });
                }
                None => {}
            }
        }
        index.temps.sort_by_key(|temp| temp.started_at);
        index
    }

    #[cfg(test)]
    fn from_snapshot(snapshot: &sync_activity::Snapshot) -> Self {
        Self::from_rows(&snapshot.manual_media)
    }

    pub(super) fn for_card(&self, id: u64, uid: &str) -> Option<CardTransferUi> {
        self.complete
            .get(&id)
            .or_else(|| self.send.get(uid))
            .copied()
    }

    /// 有任务在动、或完成条还没收走时继续出帧；停在完成态就不再烧帧。
    pub(super) fn animating(&self) -> bool {
        self.animating
    }

    /// 只停在等待态时取慢节拍，等用户点「接收」期间不按屏幕刷新率空烧。
    pub(super) fn moving(&self) -> bool {
        self.moving
    }
}

fn recently_completed(row: &ManualMedia) -> bool {
    row.completed_at
        .is_some_and(|at| at.elapsed() < COMPLETE_HOLD + std::time::Duration::from_millis(100))
}

/// 快照阶段 → 卡片进度条阶段；认不出的按「正在传」画，不空着。
fn transfer_of(row: &ManualMedia) -> CardTransferUi {
    let state = match row.phase {
        "waiting" => TransferState::Waiting,
        "paused" => TransferState::Paused,
        "interrupted" => TransferState::Reconnecting,
        "failed" => TransferState::Failed,
        "complete" => TransferState::Complete,
        _ => TransferState::Running,
    };
    CardTransferUi {
        direction: if row.direction == "send" {
            TransferDirection::Send
        } else {
            TransferDirection::Receive
        },
        state,
        done_bytes: row.done_bytes,
        total_bytes: row.total_bytes,
    }
}

/// 临时接收卡的状态行：等待选目录、接收中、失败重试都在这一张卡上。
fn status_label(lang: Lang, transfer: &CardTransferUi) -> &'static str {
    let key = match transfer.state {
        TransferState::Waiting => "rope.media.waiting_folder",
        TransferState::Running => "rope.media.receiving",
        TransferState::Paused => "rope.media.paused",
        TransferState::Reconnecting => "rope.media.reconnecting",
        TransferState::Failed => "rope.media.failed",
        TransferState::Complete => "rope.media.complete",
    };
    ui_kit::i18n::t(lang, key)
}

fn byte_line(transfer: &CardTransferUi) -> String {
    let (done, total) = (transfer.done_bytes as f32 / 1048576., transfer.total_bytes as f32 / 1048576.);
    if transfer.state == TransferState::Waiting {
        format!("0.0 / {total:.0} MiB")
    } else {
        format!("{done:.1} / {total:.0} MiB")
    }
}

fn temp_id(device_row: i64, offer: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    device_row.hash(&mut hasher);
    offer.hash(&mut hasher);
    hasher.finish()
}

/// 一张临时接收卡：纸面沿用普通卡，底部是进度条，正文放状态与按钮。
///
pub(super) fn temp_card(frame: &Frame, temp: &TempCard, x: Pixels, y: Pixels, cx: &mut Context<LineView>) -> impl IntoElement {
        let Frame { lang, palette, clip_style, .. } = *frame;
        let color = temp.transfer.color();
        let title = truncate_chars(&temp.title, 40);
        let body = div()
            .absolute()
            .inset_0()
            .pt(cs(26.))
            .px(cs(12.))
            .pb(cs(12.))
            .flex()
            .flex_col()
            .gap(cs(4.))
            .child(
                div()
                    .text_size(fs(9.))
                    .text_color(palette.ink_soft)
                    .child(ui_kit::i18n::t(lang, "rope.media.receive")),
            )
            .child(
                div()
                    .text_size(card_font(13.))
                    .text_color(palette.ink)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_size(card_font(10.5))
                    .text_color(color)
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(status_label(lang, &temp.transfer)),
            )
            .child(
                div()
                    .text_size(card_font(9.5))
                    .text_color(palette.ink_soft)
                    .child(byte_line(&temp.transfer)),
            )
            .child(div().flex_1())
            .child(control_row(temp, color, lang, cx));
        card(
            palette,
            clip_style,
            temp_id(temp.device_row, &temp.offer_id),
            0,
            false,
            None,
            None,
            0.,
            x,
            y,
            body.into_any_element(),
            div().into_any_element(),
            None,
            None,
            None,
            "",
            palette.accent,
            false,
            false,
            false,
            false,
            None,
            None,
            false,
            |_, _, _| {},
            |_, _, _| {},
            |_, _, _| {},
            0.,
            false,
            None,
            None,
            None,
            None,
            None,
            Some(temp.transfer),
        )
}

pub(super) fn vertical_temp_card(frame: &Frame, temp: &TempCard, cx: &mut Context<LineView>) -> impl IntoElement {
    let p = frame.palette;
    let color = temp.transfer.color();
    div().id(("vertical-transfer", temp_id(temp.device_row, &temp.offer_id)))
        .size_full().rounded(rs(10.)).bg(p.card).shadow_sm().px_3().py_2()
        .flex().flex_col().gap_1().text_color(p.ink)
        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, _| view.swallow_blank = true))
        .child(div().text_size(px(12.)).truncate().child(temp.title.clone()))
        .child(div().flex().gap_2().text_size(px(10.)).text_color(color)
            .child(status_label(frame.lang, &temp.transfer)).child(byte_line(&temp.transfer)))
        .child(div().h(px(3.)).w_full().rounded(rs(1.5)).bg(p.panel)
            .child(div().h_full().w(relative(temp.transfer.ratio())).bg(color)))
        .child(control_row(temp, color, frame.lang, cx))
}

/// 暂停 / 重试 / 取消，全部走同一个控制入口。
fn control_row(
    temp: &TempCard,
    color: Rgba,
    lang: Lang,
    cx: &mut Context<LineView>,
) -> AnyElement {
    let mut row = div().flex().gap(cs(6.)).items_center();
    let style = |el: Stateful<Div>| {
        el.px(cs(6.))
            .py(cs(2.))
            .rounded(rs(4.))
            .border_1()
            .border_color(color)
            .text_size(card_font(9.5))
            .text_color(color)
            .bg(rgb(0xFFFFFF))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(0xF7EDE6)))
            .active(|style| style.bg(rgb(0xECD9CE)))
    };
    let device = temp.device_row;
    let chip = |key: &'static str, control: MediaControl| {
        let peer = temp.peer_uid.clone();
        let offer = temp.offer_id.clone();
        style(div().id(ElementId::Name(format!("media-{key}-{offer}").into())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.swallow_blank = true;
                }),
            )
            .on_click(cx.listener(move |_, _, _, _| {
                control_media(device, "receive", peer.clone(), offer.clone(), control);
            }))
            .child(ui_kit::i18n::t(lang, key))
    };
    // 等待态多一颗「接收」：点它才去弹目录选择器。
    let accept = {
        let peer = temp.peer_uid.clone();
        let offer = temp.offer_id.clone();
        style(div().id(ElementId::Name(format!("media-accept-{offer}").into())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.swallow_blank = true;
                }),
            )
            .on_click(cx.listener(move |_, _, _, _| {
                request_media_accept(&peer, &offer);
            }))
            .child(ui_kit::i18n::t(lang, "rope.media.accept"))
    };
    match temp.transfer.state {
        TransferState::Waiting => {
            row = row.child(accept);
        }
        TransferState::Running => {
            row = row.child(chip("rope.media.pause", MediaControl::Pause));
        }
        TransferState::Paused => {
            row = row.child(chip("rope.media.resume", MediaControl::Continue));
        }
        TransferState::Reconnecting | TransferState::Failed => {
            row = row.child(chip("rope.media.retry", MediaControl::Continue));
        }
        _ => {}
    }
    row = row.child(chip("rope.media.cancel", MediaControl::Cancel));
    row.into_any_element()
}

// ── 纸面参数组 ──

/// 渲染一张纸卡要传的全部参数（原来的 30 多个位置参数收在这里）。
pub(super) struct PaperArgs<P, R, C> {
    pub palette: Palette,
    pub clip_style: ClipStyle,
    pub id: u64,
    pub badge: usize,
    pub multi: bool,
    pub binding: Option<String>,
    pub search_ticket: Option<(usize, bool, bool)>,
    pub corner_push: f32,
    pub x: Pixels,
    pub y: Pixels,
    pub body: AnyElement,
    pub actions: AnyElement,
    pub source: Option<String>,
    pub source_icon: Option<std::path::PathBuf>,
    pub copied: Option<f32>,
    pub copied_label: &'static str,
    pub accent: Rgba,
    pub selected: bool,
    pub hovered: bool,
    pub pinned: bool,
    pub topped: bool,
    pub top_button: Option<AnyElement>,
    pub top_flash: Option<(f32, bool)>,
    pub missing: bool,
    pub on_press: P,
    pub on_right: R,
    pub on_click: C,
    pub wind_lift: f32,
    pub menu_target: bool,
    pub category_mark: Option<(ui_card::CardStyle, AnyElement)>,
    pub note_mark: Option<AnyElement>,
    pub dav_badge: Option<clip_core::model::DavState>,
    pub language_badge: Option<AnyElement>,
    pub conflict_tag: Option<AnyElement>,
    pub transfer: Option<CardTransferUi>,
}

pub(super) fn paper<P, R, C>(args: PaperArgs<P, R, C>) -> AnyElement
where
    P: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    R: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    C: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    card(
        args.palette,
        args.clip_style,
        args.id,
        args.badge,
        args.multi,
        args.binding,
        args.search_ticket,
        args.corner_push,
        args.x,
        args.y,
        args.body,
        args.actions,
        args.source,
        args.source_icon,
        args.copied,
        args.copied_label,
        args.accent,
        args.selected,
        args.hovered,
        args.pinned,
        args.topped,
        args.top_button,
        args.top_flash,
        args.missing,
        args.on_press,
        args.on_right,
        args.on_click,
        args.wind_lift,
        args.menu_target,
        args.category_mark,
        args.note_mark,
        args.dav_badge,
        args.language_badge,
        args.conflict_tag,
        args.transfer,
    )
}

/// 超长文本按字符截断并补省略号（卡片里不做换行）。
pub(super) fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect::<String>() + "…"
    }
}

/// 多选堆叠的「＋N」：N = 总项数 − 1，超过 99 显示 99+；只有一项时返回 None。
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

/// 计数吊牌：卡外右上方（left 136 / top −30），骑在卡片上沿外侧。
pub(super) fn attach_stack_badge(mut cards_surface: Div, stack_rest: usize, x: Pixels, y: Pixels, palette: Palette) -> Div {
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
    cards_surface
}

#[cfg(test)]
mod tests {
    use super::{MediaIndex, TAG_H, TAG_LEFT, TAG_THREAD, TAG_TOP, TAG_W, stack_badge};
    use ::sync::sync_activity::{ManualMedia, Snapshot, Transport};
    use ui_card::transfer::{TransferDirection, TransferState};

    fn row(direction: &'static str, phase: &'static str, uid: &str, card_id: Option<i64>) -> ManualMedia {
        ManualMedia {
            device_row: 1,
            started_at: std::time::Instant::now(),
            offer_id: format!("offer-{uid}"),
            peer_uid: "peer".into(),
            card_uid: uid.into(),
            local_card_id: card_id,
            completed_at: (phase == "complete").then(std::time::Instant::now),
            title: "file.txt".into(),
            transport: Transport::Lan,
            direction,
            phase,
            done_bytes: 10,
            total_bytes: 100,
            error_code: None,
        }
    }

    fn snapshot(rows: Vec<ManualMedia>) -> Snapshot {
        Snapshot { manual_media: rows.into(), ..Snapshot::default() }
    }

    #[test]
    fn menu_poll_probe() {
        use super::*;
        let items: Vec<_> = (0..200).map(|id| clip_core::model::ClipItem::fresh(id, clip_core::model::Kind::Text, "测试历史".repeat(32), None, vec![], 0, None, None)).collect();
        let state = snapshot((0..8).map(|id| row("receive", "waiting", &id.to_string(), None)).collect());
        let mut clone_us = 0.;
        let mut index_us = 0.;
        let mut queue_us = 0.;
        let mut notify = 0;
        let mut previous = state.manual_media.clone();
        let mut cached = MediaIndex::from_snapshot(&state);
        let queue_revision = ::sync::sync_lan_service::card_queue_revision();
        let start = Instant::now();
        for _ in 0..200 {
            let at = Instant::now();
            let copy = std::hint::black_box(crate::history_differs(&items, &items)).then(|| items.clone());
            clone_us += at.elapsed().as_secs_f64() * 1e6;
            let at = Instant::now();
            std::hint::black_box(cached.refresh());
            index_us += at.elapsed().as_secs_f64() * 1e6;
            let at = Instant::now();
            if std::hint::black_box(::sync::sync_lan_service::card_queue_revision()) != queue_revision {
                for peer in ["a", "b", "c", "d"] {
                    std::hint::black_box(::sync::sync_lan_service::cards_queued(peer, &[1]));
                }
            }
            queue_us += at.elapsed().as_secs_f64() * 1e6;
            let next = state.manual_media.clone();
            notify += usize::from(previous != next || copy.is_some());
            previous = next;
        }
        eprintln!("poll probe: tick={:.3}us history-check+conditional-clone={:.3}us index={:.3}us queue={:.3}us notify={notify}/200",
            start.elapsed().as_secs_f64() * 1e6 / 200., clone_us / 200., index_us / 200., queue_us / 200.);
    }

    #[test]
    fn empty_menu_and_badges_skip_200_notifications() {
        let empty = Snapshot::default();
        let prefs = clip_store::settings::SyncSettings::default();
        let mut badges = crate::multi::SyncBadges::from_state(&prefs, &empty);
        let mut menu = Some(crate::menu::SyncMenuActivity::default());
        let mut notifications = 0;
        for _ in 0..200 {
            notifications += usize::from(crate::update_if_changed(&mut badges,
                crate::multi::SyncBadges::from_state(&prefs, &empty)));
            notifications += usize::from(crate::update_if_changed(&mut menu,
                Some(crate::menu::SyncMenuActivity::default())));
        }
        assert_eq!(notifications, 0);
    }

    #[test]
    fn temporary_cards_keep_arrival_order_after_progress_updates() {
        let first = row("receive", "running", "first", None);
        let mut second = row("receive", "waiting", "second", None);
        second.started_at = first.started_at + std::time::Duration::from_millis(1);
        let index = MediaIndex::from_snapshot(&snapshot(vec![second, first]));
        assert_eq!(index.temps.iter().map(|temp| temp.offer_id.as_str()).collect::<Vec<_>>(),
            ["offer-first", "offer-second"]);
    }

    /// 索引只认传进来的快照：没有库句柄，也就没有任何查库或扫盘的入口。
    #[test]
    fn index_reads_the_snapshot_only() {
        let index = MediaIndex::from_snapshot(&snapshot(vec![
            row("send", "running", "card-a", None),
            row("receive", "waiting", "card-b", None),
            row("receive", "complete", "card-c", Some(77)),
        ]));
        let send = index.for_card(1, "card-a").expect("发送方向按卡片 uid 命中");
        assert_eq!(send.direction, TransferDirection::Send);
        assert_eq!(send.state, TransferState::Running);
        assert_eq!(index.for_card(77, "card-c").map(|t| t.state), Some(TransferState::Complete));
        assert_eq!(index.temps.len(), 1, "未建卡的接收任务画临时卡");
        assert_eq!(index.temps[0].title, "file.txt");
        assert!(index.animating(), "流式进度期间要继续出帧");
        assert!(index.moving(), "有字节在动才按屏幕节拍出帧");
    }

    /// 干等用户点「接收」时不按屏幕节拍出帧，只留慢节拍把卡片刷出来。
    #[test]
    fn waiting_only_ticks_slowly() {
        let index = MediaIndex::from_snapshot(&snapshot(vec![
            row("receive", "waiting", "card-w", None),
        ]));
        assert!(index.animating(), "等待态也要能把临时卡刷出来");
        assert!(!index.moving(), "没有字节在动，不该跑满帧");
    }

    #[test]
    fn stack_badge_counts_the_rest() {
        assert_eq!(stack_badge(0), None);
        assert_eq!(stack_badge(1), None);
        assert_eq!(stack_badge(2).as_deref(), Some("＋1"));
        assert_eq!(stack_badge(9).as_deref(), Some("＋8"));
        assert_eq!(stack_badge(100).as_deref(), Some("＋99"));
        assert_eq!(stack_badge(101).as_deref(), Some("＋99+"));
        assert_eq!(stack_badge(128).as_deref(), Some("＋99+"));
    }

    /// 吊牌几何：细绳必须正好把吊牌下沿连到卡片上沿。
    #[test]
    fn tag_thread_reaches_the_card() {
        assert_eq!(TAG_TOP + TAG_H + TAG_THREAD, 0.0, "细绳末端要落在卡片上沿 y=0");
        assert!(TAG_TOP + TAG_H < 0.0, "吊牌整体在卡外，不压卡内角标");
        assert_eq!(TAG_LEFT + TAG_W, 176.0, "吊牌右缘 176，仍在 180 宽的卡之内");
        assert!(TAG_LEFT >= 99.0);
    }
}
