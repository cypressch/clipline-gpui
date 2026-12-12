//! 二级菜单里的手动媒体列表：只读进度，终态多一颗 ✕ 撤走这条记录。

use super::{SUB_ROW_H, sync_pill, with_progress};
use crate::*;
use ::sync::sync_activity::ManualMedia;
use ui_kit::i18n::{Lang, t};

/// 终态才给 ✕：传输中（含暂停、重连、发布）关不掉。
fn closable(phase: &str) -> bool {
    matches!(phase, "complete" | "failed")
}

fn phase_color(entry: &ManualMedia) -> Rgba {
    match entry.phase {
        "failed" => rgb(0xA0363F),
        "paused" | "interrupted" | "verifying" | "publishing" => rgb(0x8B641D),
        "complete" => rgb(0x326849),
        _ if entry.direction == "send" => rgb(0xA84E37),
        _ => rgb(0x286D65),
    }
}

fn phase_key(entry: &ManualMedia) -> &'static str {
    match entry.phase {
        "waiting" => "rope.media.waiting_folder",
        "paused" => "rope.media.paused",
        "interrupted" => "rope.media.reconnecting",
        "failed" => "rope.media.failed",
        "complete" => "rope.media.complete",
        _ if entry.direction == "send" => "rope.media.sending",
        _ => "rope.media.receiving",
    }
}

/// 小 ✕：只撤这条终态记录，不碰卡片、不碰已发布的文件，也点不到整行。
fn close_button(entry: &ManualMedia, cx: &mut Context<LineView>) -> impl IntoElement {
    let entry = entry.clone();
    div()
        .id(ElementId::Name(format!("media-dismiss-{}-{}-{}", entry.device_row, entry.direction, entry.offer_id).into()))
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_size(fs(9.))
        .text_color(rgb(0x8A807B))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(0xEFE6DB)).text_color(rgb(0xA0363F)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.swallow_blank = true;
                match ::sync::sync_lan_service::dismiss_media(&entry) {
                    Ok(()) => this.refresh_sync_menu(cx),
                    Err(err) => crate::hooks::notify::notice(
                        crate::hooks::notify::Class::Error, "rope.media.dismiss_failed", err.to_string()),
                }
            }),
        )
        .child("✕")
}

/// 标题 + 最多 8 行进度；活跃与待处理在前（快照已排好）。
pub(super) fn build(
    media: &[ManualMedia],
    lang: Lang,
    cx: &mut Context<LineView>,
) -> Vec<AnyElement> {
    if media.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![
        div()
            .h(px(22.))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_between()
            .text_size(fs(10.5))
            .text_color(rgb(0x8A807B))
            .child(t(lang, "rope.menu.manual_media"))
            .child(format!("{}", media.len()))
            .into_any_element(),
    ];
    for (index, entry) in media.iter().enumerate() {
        let color = phase_color(entry);
        let arrow = if entry.direction == "send" { "↑" } else { "↓" };
        let mut row = div()
            .id(("manual-media", index))
            .h(px(SUB_ROW_H))
            .pl(px(12.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(fs(12.))
            .child(div().w(px(12.)).text_color(color).child(arrow))
            .child(div().flex_1().min_w_0().truncate().child(entry.title.clone()))
            .child(sync_pill(t(lang, phase_key(entry)), color));
        if closable(entry.phase) {
            row = row.child(close_button(entry, cx));
        }
        if entry.phase == "failed"
            && let Some(code) = entry.error_code.as_deref().filter(|code| !code.is_empty())
        {
            // 小字跨过状态徽标下方，给错误原因留出一整行的宽度。
            row = row.relative().pb(px(14.)).child(
                div().absolute().left(px(12.)).right(px(10.)).bottom(px(2.))
                    .truncate().text_size(fs(10.)).line_height(px(12.)).text_color(color)
                    .child(code.chars().take(24).collect::<String>()),
            );
        }
        rows.push(with_progress(
            row,
            matches!(entry.phase, "running" | "verifying" | "publishing")
                .then_some((entry.done_bytes, entry.total_bytes)),
            color,
        ).into_any_element());
    }
    rows
}
