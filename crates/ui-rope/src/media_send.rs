//! 右键「发送到设备」的分流：文字继续走旧 CLT1，图片与文件/目录走手动媒体 CLM1。
//!
//! 发送在本模块自己的线程里跑，界面只负责点一下；失败只出一张提示票，
//! 不建空卡，也不留任务行（清理在传输层完成）。

use ::sync::sync_lan_service::{self as lan, MediaControl, SendFailure};
use clip_core::model::{ClipItem, Kind};
use std::io;
use std::path::PathBuf;

/// 发送通道：分流断言与提示文案都按它走。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    /// 文字、链接、颜色：旧 `CLT1` 通道。
    Text,
    /// 图片：`CLM1` 单文件条目，接收端不弹目录。
    Image,
    /// 文件与目录：`CLM1` 完整条目集，接收端弹目录。
    Files,
}

pub(crate) fn channel_of(kind: Kind) -> Channel {
    match kind {
        Kind::Image => Channel::Image,
        Kind::File => Channel::Files,
        Kind::Text | Kind::Link | Kind::Color => Channel::Text,
    }
}

pub(crate) fn is_media(kind: Kind) -> bool {
    channel_of(kind) != Channel::Text
}

/// 把选中的卡片按通道分开：返回留给旧通道的卡片 id；`None` 表示整批只发了媒体。
fn route(cards: Vec<ClipItem>, peer: &str) -> Option<Vec<u64>> {
    let mut text = Vec::new();
    let mut media = Vec::new();
    for card in cards {
        if is_media(card.kind) {
            media.push(card);
        } else {
            text.push(card.id);
        }
    }
    if !media.is_empty() {
        spawn(media, peer.to_owned());
    }
    (!text.is_empty()).then_some(text)
}

/// 右键入口用的分流：`(是否发过媒体, 旧通道回执)`。
pub(crate) fn dispatch(
    items: &[ClipItem],
    ids: Vec<u64>,
    peer: &str,
) -> (bool, Option<::sync::sync_activity::SendReceipt>) {
    let cards: Vec<_> = items.iter().filter(|item| ids.contains(&item.id)).cloned().collect();
    match route(cards, peer) {
        None => (true, None),
        Some(text) => (false, lan::queue_cards(peer, text)),
    }
}

/// 后台线程一次发一张卡的完整条目集（目录卡递归全部）。
pub(crate) fn spawn(cards: Vec<ClipItem>, peer: String) {
    let _ = std::thread::Builder::new()
        .name("clipline-media-send".into())
        .spawn(move || {
            for card in cards {
                send_one(&peer, &card);
            }
        });
}

fn send_one(peer: &str, card: &ClipItem) {
    let offer = offer_id(card);
    let result = match channel_of(card.kind) {
        Channel::Text => return,
        Channel::Image => {
            // 图片源取已经落盘的 webp；没有落盘文件就不发，绝不用原图路径冒充。
            let Some(path) = card.image_path.as_ref().filter(|path| path.exists()) else {
                report("rope.media.send_failed");
                return;
            };
            let name = image_name(card);
            lan::send_image(peer, &offer, &card.uid, path, &name, || MediaControl::Continue)
        }
        Channel::Files => {
            let files: Vec<PathBuf> = card.files.clone();
            if files.is_empty() || files.iter().any(|path| !path.exists()) {
                report("rope.media.send_failed");
                return;
            }
            lan::send_media(peer, &offer, &card.uid, &files, || MediaControl::Continue)
        }
    };
    if let Err(err) = result {
        report_failure(&err);
    }
}

/// 投递标识：卡片标识 + 时间，重发是新的一轮；只留令牌允许的字符。
fn offer_id(card: &ClipItem) -> String {
    let uid: String = card
        .uid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(96)
        .collect();
    let uid = if uid.is_empty() { format!("id{}", card.id) } else { uid };
    format!("{uid}-{}", clip_store::db::now_ms())
}

/// 图片卡正文就是原文件名；空着时给个固定名，接收端仍会按 webp 入库。
fn image_name(card: &ClipItem) -> String {
    let text = card.text.trim();
    if text.is_empty() { "image.webp".to_string() } else { text.to_string() }
}

fn report_failure(err: &io::Error) {
    report(match lan::classify_send_failure(err) {
        SendFailure::Unsupported => "rope.media.unsupported",
        SendFailure::Unreachable => "rope.media.connect_failed",
        SendFailure::NameConflict => "rope.media.name_conflict",
        SendFailure::Declined => "rope.media.declined",
        SendFailure::Busy => "rope.media.busy",
        SendFailure::Other => "rope.media.send_failed",
    });
}

fn report(key: &'static str) {
    crate::hooks::notify::notice(crate::hooks::notify::Class::Error, key, "");
}

#[cfg(test)]
mod tests {
    use super::{Channel, channel_of, is_media};
    use clip_core::model::Kind;

    /// 三类分流：0–2 文字仍走旧通道，3 图片单文件，4 文件/目录完整条目集。
    #[test]
    fn kinds_take_their_own_channel() {
        for kind in [Kind::Text, Kind::Link, Kind::Color] {
            assert_eq!(channel_of(kind), Channel::Text);
            assert!(!is_media(kind));
        }
        assert_eq!(channel_of(Kind::Image), Channel::Image);
        assert_eq!(channel_of(Kind::File), Channel::Files);
        assert!(is_media(Kind::Image) && is_media(Kind::File));
    }
}
