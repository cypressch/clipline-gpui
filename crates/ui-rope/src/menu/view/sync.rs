//! 二级菜单的行号规划：局域网目标在前，尾巴是云端 / 设备设置 / 配对。
//!
//! 行号会随「有没有云端行」和「有没有配对行」变，渲染、键盘与点击都读这一份，
//! 不再各自推算 n、n + 1、n + 2。

use super::{LineView, Peer, unsupported_peer_reason};
use crate::menu::model::cloud_row_visible;
use gpui_kit::*;

/// 二级菜单尾巴三行的行号：云端 / 设备设置 / 配对。
///
/// 尾巴行号会随「有没有云端行」和「有没有配对行」变，渲染、键盘与点击都读这一份，
/// 不再各自推算 n、n + 1、n + 2。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SyncTail {
    pub(super) cloud: Option<usize>,
    pub(super) settings: usize,
    pub(super) pairing: Option<usize>,
}

/// 尾巴行点下去做什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncChoice {
    Cloud,
    Settings,
    Pairing,
}

impl SyncTail {
    fn new(peers: usize, lan_available: bool, cloud: bool) -> Self {
        let cloud = cloud.then_some(peers);
        let settings = peers + usize::from(cloud.is_some());
        let pairing = (peers == 0 && lan_available).then_some(settings + 1);
        Self { cloud, settings, pairing }
    }

    pub(super) fn action(self, index: usize) -> Option<SyncChoice> {
        if self.cloud == Some(index) {
            Some(SyncChoice::Cloud)
        } else if self.settings == index {
            Some(SyncChoice::Settings)
        } else if self.pairing == Some(index) {
            Some(SyncChoice::Pairing)
        } else {
            None
        }
    }

    /// 尾巴上能选的行，顺序与渲染一致。
    pub(super) fn rows(self) -> impl Iterator<Item = usize> {
        self.cloud.into_iter().chain([self.settings]).chain(self.pairing)
    }
}

/// 能选的行号（键盘循环与点击都用它）+ 尾巴动作表。
pub(super) fn sync_choices(peers: &[Peer], lan_available: bool, cloud: bool) -> (Vec<usize>, SyncTail) {
    let tail = SyncTail::new(peers.len(), lan_available, cloud);
    let rows = peers
        .iter()
        .enumerate()
        .filter_map(|(i, peer)| {
            (peer.enabled && lan_available && unsupported_peer_reason(peer).is_none()).then_some(i)
        })
        .chain(tail.rows())
        .collect();
    (rows, tail)
}

impl LineView {
    /// 混合选区保留云端行，只在全是文件卡时隐藏。
    pub(super) fn cloud_row_shown(&self, id: u64) -> bool {
        let ids = self.send_ids(id);
        self.items.iter().any(|item| ids.contains(&item.id) && cloud_row_visible(item.kind))
    }

    /// 渲染、键盘与点击共用的行号表。
    pub(super) fn sync_choice_rows(&self, cx: &App) -> (Vec<usize>, SyncTail) {
        let cloud = self.menu.is_some_and(|menu| self.cloud_row_shown(menu.id));
        let (mut rows, tail) = sync_choices(&self.sync_targets, Self::lan_menu_available(cx), cloud);
        if !self.cloud_enabled(cx) {
            rows.retain(|row| Some(*row) != tail.cloud);
        }
        (rows, tail)
    }

    pub(super) fn cloud_enabled(&self, cx: &App) -> bool {
        ui_kit::app_state::read(cx).settings.sync.webdav_available
            && self.sync_menu_dav_pending.as_ref().is_some_and(|ids| !ids.is_empty())
    }
}
