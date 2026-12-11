//! 数据同步：按设计稿分节，未接通的能力不显示为可用。

use ::sync::{
    db::sync::incoming::ConflictChoice,
    sync_activity,
    sync_lan_service::{self as lan, PairJob},
    sync_worker::{self, RoundStatus},
};
use gpui_kit::{component::input::InputState, *};
use ui_kit::{i18n::Lang, overlay::SyncTab, theme::{self, Palette}};

mod actions;
mod lan_view;
mod review;
mod view;

use actions::PeerAction;

#[derive(Default)]
pub(crate) struct SyncPage {
    fields: Option<[Entity<InputState>; sync_worker::DRAFT_FIELDS]>,
    port: Option<Entity<InputState>>,
    port_notice: Option<(bool, &'static str)>,
    draft_notice: Option<&'static str>,
    device_notice: Option<(bool, &'static str)>,
    lan_job: Option<PairJob>,
    lan_code: Option<Entity<InputState>>,
    lan_transferring: bool,
    lan_round: Option<&'static str>,
    lan_peers: Option<Vec<lan::Peer>>,
    lan_notice: Option<&'static str>,
    lan_confirmation: Option<(String, PeerAction, std::time::Instant)>,
    checked: bool,
    tab: Option<SyncTab>,
    pub(in crate::settings) scroll: ScrollHandle,
    scope_focus: Option<FocusHandle>,
    target: Option<String>,
    last_round: Option<RoundStatus>,
    activity: Option<sync_activity::Snapshot>,
    acknowledged: bool,
    conflicts: Option<u64>,
    review: Option<Result<Option<::sync::db::sync::ConflictPreview>, ()>>,
    review_loading: bool,
    review_choice: Option<ConflictChoice>,
    review_notice: Option<bool>,
    visit: u64,
    busy: bool,
    status: Option<(bool, String)>,
}

impl SyncPage {
    pub(in crate::settings) fn show_tab(&mut self, tab: SyncTab) {
        if self.tab != Some(tab) {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.tab = Some(tab);
        self.scope_focus = None;
    }

    fn set_target(&mut self, target: Option<(String, Option<RoundStatus>)>) {
        let (url, status) = target.unzip();
        self.target = url;
        self.last_round = status.flatten();
    }

    pub(in crate::settings) fn leave(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.fields = None;
        self.port = None;
        self.port_notice = None;
        self.draft_notice = None;
        self.device_notice = None;
        self.lan_job = None;
        self.lan_code = None;
        self.lan_peers = None;
        self.lan_notice = None;
        self.lan_confirmation = None;
        self.lan_round = None;
        self.checked = false;
        self.tab = None;
        self.scope_focus = None;
        self.target = None;
        self.last_round = None;
        self.activity = None;
        self.acknowledged = false;
        self.conflicts = None;
        self.review = None;
        self.review_loading = false;
        self.review_choice = None;
        self.review_notice = None;
        self.status = None;
    }
}

fn label(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

impl SyncPage {
    fn paired_devices(&self) -> Option<&[lan::Peer]> {
        self.activity.as_ref().and_then(|activity| activity.lan_peers.as_deref())
            .or(self.lan_peers.as_deref())
    }
}

pub fn device_glyph(name: &str) -> &'static str {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["笔记本", "laptop", "macbook"]) { "\u{E770}" }
        else if has(&["平板", "ipad", "tablet"]) { "\u{E70A}" }
        else if has(&["手机", "phone", "安卓"]) { "\u{E8EA}" }
        else if has(&["台式", "主机", "desktop", "pc"]) { "\u{E7F4}" }
        else { "\u{E772}" }
}

pub fn device_icon(p: Palette, name: &str, side: f32) -> Div {
    let glyph = device_glyph(name);
    div().size(px(side)).flex_none().flex().items_center().justify_center()
        .rounded(theme::rs(6.)).bg(theme::with_alpha(p.accent, 25)).text_color(p.ink)
        .font_family("Segoe MDL2 Assets").text_size(px(18.)).child(glyph)
}
