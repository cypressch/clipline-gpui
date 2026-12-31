//! 设置窗：四个页面 + 窗口壳（标题栏/侧栏/底栏）。
//!
//! 拆分约定（见 docs/ARCHITECTURE.md §3）：
//! - 本文件：页面枚举、SettingsView 状态与改键逻辑、打开窗口；
//! - window.rs：Render 实现与外壳；
//! - pages/：每页一个文件，invoke 再按「键帽 / 绳」细分；
//! - widgets.rs：跨页复用的行、分段按钮、绳子滑杆；
//! - fonts.rs：字体下拉浮层。

mod fonts;
mod pages;
mod resize;
mod window;

use gpui_kit::*;

use ui_kit::app_state;
use clip_win::autostart;
use ui_kit::i18n::{self, Lang};

use ui_kit::overlay::SyncTab;
pub use pages::sync::{device_glyph, device_icon};

/// 设置页标识。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    /// 常规。
    General,
    /// 呼出与快捷键。
    Invoke,
    /// 剪贴板。
    Clipboard,
    Privacy,
    Notify,
    /// 外观。
    Look,
    /// 数据管理。
    Data,
    Sync,
    About,
}

impl Page {
    /// 左侧栏展示的全部页面。
    fn all() -> [Page; 9] {
        [Page::General, Page::Look, Page::Invoke, Page::Clipboard, Page::Privacy, Page::Notify, Page::Data, Page::Sync, Page::About]
    }

    /// 页面的本地化名称。
    fn title(self, lang: Lang) -> &'static str {
        match self {
            Page::General => i18n::t(lang, "settings.general.title"),
            Page::Invoke => i18n::t(lang, "settings.invoke.title"),
            Page::Clipboard => i18n::t(lang, "settings.clipboard.title"),
            Page::Privacy => i18n::t(lang, "settings.privacy.title"),
            Page::Notify => i18n::t(lang, "settings.notify.page"),
            Page::Look => i18n::t(lang, "settings.look.title"),
            Page::Data => i18n::t(lang, "settings.data.title"),
            Page::Sync => ui_kit::i18n::t(lang, "settings.window.data_sync"),
            Page::About => i18n::t(lang, "settings.about.title"),
        }
    }
}

/// 设置窗口的根视图。
pub struct SettingsView {
    /// 当前选中的页面。
    page: Page,
    /// 是否正在等用户按新的组合键。
    capturing: bool,
    quick_capture: Option<usize>,
    action_capture: clip_store::settings::Shortcut,
    /// 操作结果提示（改键成功 / 自启动失败等）。
    status: Option<String>,
    /// 提示是否为成功态（决定提示用绿色还是强调色）。
    status_ok: bool,
    /// 被拒的组合键：失败后先展示 2.4s，再回落当前生效值。
    rejected: Option<String>,
    /// 开机自启动当前状态。
    autostart_enabled: bool,
    /// 全局设置订阅：切语言 / 主题时本窗口重绘。
    _sub: Option<Subscription>,
    /// 打开动效进度（0→1）。
    frames: ui_kit::motion::FrameClock,
    opened: std::time::Instant,
    key_motion: Option<std::time::Instant>,
    /// 是否已经启动过打开动效。
    /// 打开时的设置快照，「取消」时回滚。
    snapshot: clip_store::settings::Settings,
    autostart_at_open: bool,
    footer_error: Option<String>,
    /// 字体下拉是否展开。
    font_menu_open: bool,
    /// 字体搜索框。
    font_input: gpui_kit::Entity<gpui_kit::component::input::InputState>,
    _font_sub: Option<Subscription>,
    /// 字体列表分页（不走滚动，翻页访问全部字体）。
    font_page: usize,
    /// 正在拖边框改大小的状态（None 表示没在拖）。
    resize: Option<resize::ResizeDrag>,
    /// 最大化前的完整外框；None 表示普通窗口。
    restore_frame: Option<clip_win::win_frame::WindowFrame>,
    /// 是否已经开过重压进度刷新循环（只在跑的时候刷，跑完自己退）。
    repack_watching: bool,
    /// 数据管理页的状态（概览、保留规则、旧版数据、危险动作）。
    data: pages::data::DataPage,
    sync: pages::sync::SyncPage,
    privacy: pages::privacy::PrivacyPage,
    sound_files: pages::notify::SoundFiles,
    /// 鼠标正悬在哪颗交通点上（决定画不画 ✕ / − / +）。
    hovered_dot: Option<TrafficDot>,
}

/// 标题栏三颗交通灯。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrafficDot {
    /// 红点：关闭设置窗。
    Close,
    /// 黄点：最小化到任务栏。
    Min,
    /// 绿点：最大化 / 还原。
    Zoom,
}

impl SettingsView {
    /// 创建设置视图，默认停在外观页（便于验收主题切换）。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let font_input = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx).placeholder(ui_kit::i18n::t(i18n::resolve(&app_state::read(cx).settings.lang), "settings.window.font_search_placeholder"))
        });
        let _font_sub =
            Some(
                cx.subscribe_in(&font_input, window, |this, state, event, _window, cx| {
                    if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                        let _ = state.read(cx);
                        this.font_page = 0;
                        cx.notify();
                    }
                }),
            );
        let autostart_enabled = autostart::enabled();
        Self {
            page: Page::General,
            capturing: false,
            quick_capture: None,
            action_capture: clip_store::settings::Shortcut::Summon,
            status: None,
            status_ok: false,
            rejected: None,
            autostart_enabled,
            _sub: None,
            frames: Default::default(),
            opened: std::time::Instant::now(),
            key_motion: None,
            snapshot: app_state::read(cx).settings.clone(),
            autostart_at_open: autostart_enabled,
            footer_error: None,
            font_menu_open: false,
            font_input,
            _font_sub,
            font_page: 0,
            resize: None,
            restore_frame: None,
            repack_watching: false,
            data: pages::data::DataPage::default(),
            sync: pages::sync::SyncPage::default(),
            privacy: pages::privacy::PrivacyPage::new(window, cx),
            sound_files: pages::notify::SoundFiles::default(),
            hovered_dot: None,
        }
    }

    /// 订阅全局设置，语言 / 主题改动后立刻重绘。
    fn watch(&mut self, cx: &mut Context<Self>) {
        self._sub = Some(cx.observe_global::<app_state::AppState>(|_this, cx| cx.notify()));
        (crate::hooks::get().observe_updates)(cx);
        cx.on_release(|this, cx| {
            if this.page == Page::About { crate::hooks::update::viewing(cx, false); }
        }).detach();
    }

    /// 交通灯悬停态变化：只在真的换了点才重绘，鼠标在窗内滑动不引起多余重绘。
    pub(crate) fn set_dot_hover(
        &mut self,
        dot: TrafficDot,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let next = if hovered {
            Some(dot)
        } else if self.hovered_dot == Some(dot) {
            None
        } else {
            self.hovered_dot
        };
        if self.hovered_dot != next {
            self.hovered_dot = next;
            cx.notify();
        }
    }

    /// 开始抓取新的组合键，并用定时任务轮询结果。
    fn begin_capture(&mut self, cx: &mut Context<Self>) {
        self.capture_action(clip_store::settings::Shortcut::Summon, cx);
    }

    /// 复用同一录制钩子，改写指定操作。
    fn capture_action(&mut self, action: clip_store::settings::Shortcut, cx: &mut Context<Self>) {
        if !self.capturing {
            self.action_capture = action;
            self.capture_for(None, cx);
        }
    }

    fn capture_for(&mut self, slot: Option<usize>, cx: &mut Context<Self>) {
        if self.capturing {
            return;
        }
        self.capturing = true;
        self.quick_capture = slot;
        self.status = None;
        self.rejected = None;
        self.key_motion = Some(std::time::Instant::now());
        clip_win::hotkey_capture::start();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                let captured = clip_win::hotkey_capture::poll();
                let keep_running = this.update(cx, |view, cx| {
                    match captured {
                        Some(spec) if view.capturing => {
                            view.capturing = false;
                            if let Some(slot) = view.quick_capture.take() {
                                let settings = &app_state::read(cx).settings;
                                if clip_win::hotkey::validate_quick(&spec, slot, settings) {
                                    view.change_quick(cx, |settings| settings.quick_keys[slot] = spec);
                                } else {
                                    view.status = Some(i18n::t(i18n::resolve(&settings.lang), "quick.invalid").into());
                                    view.status_ok = false;
                                }
                            } else {
                                view.apply_hotkey(view.action_capture, &spec, cx);
                            }
                            cx.notify();
                            false
                        }
                        // 还没抓到就继续等；按 Esc 取消或外部结束后退出等待。
                        None if !clip_win::hotkey_capture::is_capturing() => {
                            view.capturing = false;
                            view.quick_capture = None;
                            cx.notify();
                            false
                        }
                        _ => view.capturing,
                    }
                });
                if !matches!(keep_running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn change_quick(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut clip_store::settings::Settings)) {
        let mut settings = app_state::read(cx).settings.clone();
        change(&mut settings);
        match clip_store::settings::save_settings(&settings) {
            Ok(()) => {
                clip_win::hotkey::configure_quick(&settings);
                crate::hooks::install_settings(cx, settings);
                self.status = None;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }).detach();
            }
            Err(err) => { self.status = Some(err); self.status_ok = false; }
        }
        cx.notify();
    }

    /// 还原打开时的设置，也还原不由 AppState 驱动的系统副作用。
    fn revert(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.capturing {
            clip_win::hotkey_capture::cancel();
            self.capturing = false;
        }
        let mut snapshot = self.snapshot.clone();
        let live = &app_state::read(cx).settings;
        // 设置窗口的取消只撤销该窗口能改动的项目。
        snapshot.top_collapsed = live.top_collapsed;
        snapshot.clipboard_listening = live.clipboard_listening;
        snapshot.sync = live.sync.clone();
        snapshot.update_check = live.update_check;
        snapshot.update_last_check = live.update_last_check;
        snapshot.update_skipped = live.update_skipped.clone();
        let live = live.clone();
        if self.autostart_enabled != self.autostart_at_open {
            autostart::set(self.autostart_at_open)?;
            self.autostart_enabled = self.autostart_at_open;
        }
        let changed = live.hotkey_clip != snapshot.hotkey_clip;
        if changed {
            clip_win::hotkey::rebind(&snapshot.hotkey_clip)?;
        }
        if let Err(err) = clip_store::settings::save_settings(&snapshot) {
            if changed {
                clip_win::hotkey::rebind(&live.hotkey_clip)
                    .map_err(|restore_err| format!("{err}; {restore_err}"))?;
            }
            return Err(err);
        }
        let notify_changed = app_state::read(cx).settings.notify_enabled != snapshot.notify_enabled;
        clip_win::hotkey::configure_quick(&snapshot);
        let notify_enabled = snapshot.notify_enabled;
        crate::hooks::install_settings(cx, snapshot);
        if notify_changed {
            crate::hooks::notify::set_enabled(notify_enabled, cx);
        }
        Ok(())
    }

    /// 保存新绑定，只有呼出键需要向系统重注册。
    fn apply_hotkey(&mut self, action: clip_store::settings::Shortcut, spec: &str, cx: &mut Context<Self>) {
        let live = app_state::read(cx).settings.clone();
        let lang = i18n::resolve(&live.lang);
        let mut updated = live.clone();
        action.set(&mut updated, spec.to_owned());
        let summon = action == clip_store::settings::Shortcut::Summon;
        let result = if !clip_win::esc_hook::validate_shortcut(action, spec, &live) {
            Err(format!("组合键重复或无效：{spec}"))
        } else if summon {
            clip_win::hotkey::rebind(spec)
        } else {
            Ok(())
        };
        match result {
            Ok(()) => match clip_store::settings::save_settings(&updated) {
                Ok(()) => {
                    crate::hooks::install_settings(cx, updated);
                    self.status = Some(format!("{} {}", i18n::t(lang, "app.rebound"), spec));
                    self.status_ok = true;
                    self.key_motion = Some(std::time::Instant::now());
                    self.rejected = None;
                }
                Err(err) => {
                    if summon && let Err(restore_err) = clip_win::hotkey::rebind(&live.hotkey_clip) {
                        eprintln!("恢复快捷键失败：{restore_err}");
                    }
                    self.status = Some(format!("{}：{err}", i18n::t(lang, "app.save_failed")));
                    self.status_ok = false;
                }
            },
            Err(err) => {
                // 详细原因只进日志；界面给用户一句能看懂、能行动的话。
                eprintln!("改键失败：{err}");
                self.status = Some(i18n::t(lang, "settings.invoke.invalid_hotkey").to_string());
                self.status_ok = false;
                if action != clip_store::settings::Shortcut::Summon {
                    return;
                }
                // 先把被拒的组合键挂在绳上，2.4s 后回落旧值，只留红色提示。
                self.rejected = Some(spec.to_string());
                self.key_motion = Some(std::time::Instant::now());
                let target = spec.to_string();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(2400))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.rejected.as_deref() == Some(target.as_str()) {
                            view.rejected = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }
}

// 弱引用不延长设置窗寿命，也能更新已打开或最小化的那一扇。
struct SettingsInstance(WeakEntity<SettingsView>);
impl Global for SettingsInstance {}

pub fn open(cx: &mut App) {
    open_at(cx, None);
}

pub fn open_sync(cx: &mut App, tab: SyncTab) {
    open_at(cx, Some(OpenPage::Sync(tab, false)));
}

pub fn open_sync_pairing(cx: &mut App) {
    open_at(cx, Some(OpenPage::Sync(SyncTab::Lan, true)));
}

pub fn open_data(cx: &mut App) {
    open_at(cx, Some(OpenPage::Data));
}

#[derive(Clone, Copy)]
enum OpenPage { Data, Sync(SyncTab, bool) }

fn select_page(view: &mut SettingsView, page: OpenPage, cx: &mut Context<SettingsView>) {
    view.font_menu_open = false;
    if view.capturing {
        clip_win::hotkey_capture::cancel();
    }
    view.capturing = false;
    view.quick_capture = None;
    match page {
        OpenPage::Data => {
            view.page = Page::Data;
            view.start_scan(cx);
        }
        OpenPage::Sync(tab, pairing) => {
            view.page = Page::Sync;
            view.sync.show_tab(tab);
            if pairing {
                view.start_lan_pairing(i18n::resolve(&app_state::read(cx).settings.lang), cx);
            }
        }
    }
}

/// 打开设置窗口：独立面板，居中、置顶、无系统标题栏（自绘 Mac 交通灯）。
fn open_at(cx: &mut App, page: Option<OpenPage>) {
    // 已经有一扇活着（可能被最小化了）：还原置前，不再开第二个。
    let existing = clip_win::win_frame::settings_hwnd();
    if existing != 0 {
        if clip_win::win_frame::restore_window(existing).is_ok() {
            clip_win::win_frame::set_topmost_raw(existing);
            if let Some(page) = page
                && let Some(view) = cx.try_global::<SettingsInstance>().and_then(|entry| entry.0.upgrade())
            {
                view.update(cx, |view, cx| {
                    select_page(view, page, cx);
                    cx.notify();
                });
            }
            return;
        }
        // 窗口已经被红点关掉了，句柄作废，按新开处理。
        clip_win::win_frame::set_settings_hwnd(0);
    }
    // 创建前先算好居中位置，避免窗口先在左上角落一下再跳到中间。
    let (ox, oy) = clip_win::win_frame::centered_origin(920.0, 640.0);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(ox), px(oy)),
            // 窗口与面板同尺寸：不再留出一圈透明阴影边，视觉上就是红圈范围。
            size: size(px(920.), px(640.)),
        })),
        titlebar: None,
        focus: false,
        // 隐藏时准备无框客户区和首帧；Normal 让 Windows 建任务栏入口。
        show: false,
        kind: WindowKind::Normal,
        // 保留自绘热区，避免系统模态缩放循环阻断 GPUI 刷新。
        is_resizable: false,
        is_minimizable: true,
        window_min_size: Some(size(px(920.), px(640.))),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let result = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| SettingsView::new(window, cx));
        // 订阅全局设置，改语言/主题后立刻重绘。
        cx.set_global(SettingsInstance(view.downgrade()));
        view.update(cx, |this, cx| {
            if let Some(page) = page {
                select_page(this, page, cx);
            }
            this.watch(cx);
        });
        // 默认主题底色会填满透明窗的四角，面板自己负责背景。
        cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
    });
    match result {
        Ok(handle) => {
            let _ = handle.update(cx, |_root, window, cx| {
                window.set_window_title("ClipLine Settings");
                window.on_window_should_close(cx, |_, _| {
                    clip_win::win_frame::set_settings_hwnd(0);
                    true
                });
                if let Err(err) = clip_win::win_frame::configure_settings_frame(window) {
                    eprintln!("{err}");
                }
                // 记下句柄：最小化后靠它把同一扇窗口还原回来。
                if let Ok(hwnd) = clip_win::win_frame::hwnd_of(window) {
                    clip_win::win_frame::set_settings_hwnd(hwnd.0 as isize);
                }
                let _ = clip_win::win_frame::center_on_monitor(window, 920.0, 640.0);
                // 设置窗进入置顶层，绳窗仍保留自己的置顶层级。
                let _ = clip_win::win_frame::set_topmost(window);
                let _ = clip_win::app_icon::set_window_icon(window);
                // on_next_frame 在绘制前执行，再交还一轮 UI 任务后才显示。
                window.on_next_frame(move |_, cx| {
                    cx.spawn(async move |cx| {
                        let _ = handle.update(cx, |_root, window, _| {
                            let _ = clip_win::win_frame::show_window(window);
                            window.activate_window();
                        });
                    }).detach();
                });
                clip_win::win_frame::request_paint(window);
            });
        }
        Err(err) => eprintln!("打开设置窗口失败：{err}"),
    }
}

/// 订阅应用持有的更新状态和角标，维持原有重绘条件。
pub fn observe_updates<Updates: Global, Badge: Global>(cx: &mut Context<SettingsView>) {
    cx.observe_global::<Updates>(|this, cx| {
        if this.page == Page::About { cx.notify(); }
    }).detach();
    cx.observe_global::<Badge>(|_, cx| cx.notify()).detach();
}
