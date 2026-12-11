use super::{Peer, SUB_W, clip::clip_colors, cycle_sync_choice, sort_sync_targets, sync_choices, sync_device_height, sync_position};
use gpui_kit::{point, px, size};

fn peer(name: &str, status: &str, enabled: bool, last_sync: i64) -> Peer {
    let mut peer = Peer::default();
    peer.name = name.into();
    peer.status = status.into();
    peer.enabled = enabled;
    peer.last_sync = Some(last_sync);
    peer
}

#[test]
fn version_unsupported_requires_explicit_negative_capability() {
    assert_eq!(super::version_reason(None), None);
    assert_eq!(super::version_reason(Some(true)), None);
    assert_eq!(super::version_reason(Some(false)), Some("rope.menu.sync.version_unsupported"));
}

#[test]
fn disconnected_device_remains_in_menu_but_cannot_send() {
    let mut peers = [
        peer("disconnected", "online", false, 1),
        peer("active", "online", true, 0),
    ];
    sort_sync_targets(&mut peers);
    assert_eq!(peers[1].name, "disconnected");
    assert_eq!(sync_choices(&peers, true), [0, 2, 3]);
}

#[test]
fn sync_menu_sorts_presence_then_most_recently_synced() {
    let mut peers = [
        peer("offline", "offline", true, 9),
        peer("old", "online", true, 1),
        peer("reconnecting", "reconnecting", true, 9),
        peer("recent", "online", true, 2),
    ];
    sort_sync_targets(&mut peers);
    assert_eq!(
        peers.map(|p| p.name),
        ["recent", "old", "reconnecting", "offline"]
    );
}

#[test]
fn keyboard_wraps_past_disabled_rows_but_can_select_offline() {
    let peers = [
        peer("disabled", "offline", false, 1),
        peer("offline", "offline", true, 0),
    ];
    let choices = sync_choices(&peers, true);
    assert_eq!(cycle_sync_choice(&choices, 3, 1), 1);
    assert_eq!(cycle_sync_choice(&choices, 1, -1), 3);
}

#[test]
fn empty_devices_reserve_a_row_and_offer_pairing_when_enabled() {
    assert_eq!(sync_device_height(0), 34.);
    assert_eq!(sync_device_height(21), 8. * 34.);
    assert_eq!(sync_choices(&[], true), [0, 1, 2]);
    assert_eq!(sync_choices(&[], false), [0, 1]);
}

#[test]
fn sync_panel_uses_its_own_width_when_flipping_left() {
    let panel = sync_position(
        point(px(540.), px(20.)),
        34.,
        200.,
        size(px(920.), px(440.)),
    );
    assert_eq!(panel.x, px(540. - SUB_W - 4.));
}

#[test]
fn sync_panel_clamps_both_axes_in_a_small_window() {
    let panel = sync_position(point(px(4.), px(86.)), 34., 84., size(px(200.), px(100.)));
    assert_eq!(panel, point(px(8.), px(8.)));
}

/// 回形针线身跟着主题走：粉主题提亮后是 #E780A3，石墨改用 peg_top 且墨线更深。
#[test]
fn clip_colors_follow_theme() {
    let pink = ui_kit::theme::ThemeId::Pink.palette();
    let (wire, ink) = clip_colors(pink);
    assert_eq!(
        (
            (wire.r * 255.0).round() as u32,
            (wire.g * 255.0).round() as u32,
            (wire.b * 255.0).round() as u32
        ),
        (0xE7, 0x80, 0xA3)
    );
    assert_eq!(
        (
            (ink.r * 255.0).round() as u32,
            (ink.g * 255.0).round() as u32
        ),
        (0x2E, 0x2A)
    );
    let graphite = ui_kit::theme::ThemeId::Graphite.palette();
    let (wire, ink) = clip_colors(graphite);
    // 石墨：线身取 peg_top(#5C616A) 提亮到 #797D85，墨线压深到 #1C1E22。
    assert_eq!(
        (
            (wire.r * 255.0).round() as u32,
            (wire.g * 255.0).round() as u32,
            (wire.b * 255.0).round() as u32
        ),
        (0x79, 0x7D, 0x85)
    );
    assert_eq!((ink.r * 255.0).round() as u32, 0x1C);
}
