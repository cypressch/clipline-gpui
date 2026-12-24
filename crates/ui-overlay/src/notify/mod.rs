//! 通知事件可跨线程投递；窗口、设置和票的生命周期只由 UI 线程管理。
pub mod sound;
mod ticket;

use ui_kit::app_state;
use ui_kit::{i18n, overlay::NotifyClass};
use clip_store::settings::Settings;
use clip_core::model::{ClipItem, Kind};
use gpui_kit::*;
use std::{
    collections::VecDeque,
    sync::OnceLock,
    time::{Duration, Instant},
};
use ticket::{Ticket, WorkArea};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Copy,
    Result,
    Status,
    Startup,
    Warning,
    Error,
}

impl From<clip_win::NotifyClass> for Class {
    /// 将 Windows 事件映射到通知票分类。
    fn from(class: clip_win::NotifyClass) -> Self {
        match class {
            clip_win::NotifyClass::Copy => Self::Copy,
            clip_win::NotifyClass::Result => Self::Result,
            clip_win::NotifyClass::Error => Self::Error,
        }
    }
}

impl From<NotifyClass> for Class {
    fn from(class: NotifyClass) -> Self {
        match class {
            NotifyClass::Result => Self::Result,
            NotifyClass::Warning => Self::Warning,
            NotifyClass::Error => Self::Error,
        }
    }
}

struct Event {
    class: Class,
    label: &'static str,
    detail: String,
    count: Option<usize>,
    cue: Option<sound::Cue>,
    preview: Option<ticket::Preview>,
}
static EVENTS: OnceLock<async_channel::Sender<(u64, Event)>> = OnceLock::new();

#[derive(Default)]
struct Tickets(VecDeque<(WindowHandle<Ticket>, WorkArea)>);
impl Global for Tickets {}

/// 事件投递不阻塞剪贴板监听或 UI 操作。
fn submit(event: Event) {
    submit_at(clip_store::privacy::epoch(), event);
}

fn submit_at(privacy_epoch: u64, event: Event) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send((privacy_epoch, event));
    }
}

/// 发一张本地化的功能提示票。
pub fn notice(class: Class, label: &'static str, detail: impl Into<String>) {
    submit(Event {
        class,
        label,
        detail: detail.into(),
        count: None,
        cue: None,
        preview: None,
    });
}

/// 带数量的操作反馈。
pub fn count(class: Class, label: &'static str, n: usize) {
    submit(Event {
        class,
        label,
        detail: String::new(),
        count: Some(n),
        cue: None,
        preview: None,
    });
}

/// 安装唯一的 UI 消费者，无消息时挂起。
pub fn install(cx: &mut App, settings: &Settings) {
    let (tx, rx) = async_channel::bounded(16);
    if EVENTS.set(tx).is_err() {
        return;
    }
    cx.set_global(Tickets::default());
    sound::set_enabled(settings.notify_enabled);
    cx.spawn(async move |cx| {
        while let Ok((privacy_epoch, event)) = rx.recv().await {
            cx.update(|cx| {
                if event.class != Class::Copy || privacy_epoch == clip_store::privacy::epoch() {
                    display(event, cx);
                }
            });
        }
    })
    .detach();
}

/// 启动音效独立于启动提示偏好，两者都受总闸控制。
pub fn startup() {
    submit(Event {
        class: Class::Startup,
        label: "app.notify.started",
        detail: String::new(),
        count: None,
        cue: Some(sound::Cue::Startup),
        preview: None,
    });
}

/// 粘贴快捷键只发音效，不读取目标程序或截获输入。
pub fn paste() {
    submit(Event {
        class: Class::Copy,
        label: "",
        detail: String::new(),
        count: None,
        cue: Some(sound::Cue::Paste),
        preview: None,
    });
}

/// 播放与票共用总闸；试听可绕过音效单项开关。
pub fn play(cue: sound::Cue, settings: &Settings, preview: bool) {
    let (enabled, value, volume) = cue.prefs(settings);
    if settings.notify_enabled && (preview || enabled) {
        sound::play(cue.selection(value), volume);
    }
}

/// 仅提取适合出现在桌面上的短摘要，不把完整剪贴板内容放入队列。
pub fn copied(item: &ClipItem, image_size: Option<(u32, u32)>) {
    let privacy_epoch = clip_store::privacy::epoch();
    let (label, detail, count) = if clip_store::privacy::hides(item.sensitive) {
        ("app.notify.copied", snippet(&clip_store::privacy::mask(&item.text)), None)
    } else { match item.kind {
        Kind::Image => {
            let size = item
                .image_path
                .as_ref()
                .and_then(|p| p.metadata().ok())
                .map(|m| size_label(m.len()));
            let dimensions = image_size.map(|(w, h)| format!("{w} × {h}"));
            (
                "app.notify.copied",
                dimensions
                    .into_iter()
                    .chain(size)
                    .collect::<Vec<_>>()
                    .join(" · "),
                None,
            )
        }
        Kind::File => {
            let bytes = item
                .files
                .iter()
                .enumerate()
                .filter(|(i, _)| !item.dir_flags.get(*i).copied().unwrap_or(false))
                .filter_map(|(_, path)| path.metadata().ok().filter(|meta| meta.is_file()))
                .fold(0u64, |sum, m| sum.saturating_add(m.len()));
            (
                "app.notify.copied_files",
                if bytes > 0 {
                    size_label(bytes)
                } else {
                    String::new()
                },
                Some(item.files.len()),
            )
        }
        Kind::Link => {
            let url = url::Url::parse(item.text.trim()).ok();
            let host = url.as_ref().and_then(|u| u.host_str()).unwrap_or_default();
            let tail = url
                .as_ref()
                .and_then(|u| u.path_segments()?.rfind(|s| !s.is_empty()))
                .unwrap_or_default();
            (
                "app.notify.copied",
                snippet(
                    &[host, tail]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
                None,
            )
        }
        _ => ("app.notify.copied", snippet(&item.text), None),
    } };
    submit_at(privacy_epoch, Event {
        class: Class::Copy,
        label,
        detail,
        count,
        cue: Some(sound::Cue::Copy),
        preview: ticket::Preview::from_item(item),
    });
}

/// 控制字符压成空格，按 Unicode 字符截断而不是切字节。
fn snippet(text: &str) -> String {
    text.chars()
        .take(60)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// 图片与文件共用容量格式。
fn size_label(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1048576.)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.)
    } else {
        format!("{bytes} B")
    }
}

/// 更新总闸立即关闭屏幕上的票，不更改子项。
pub fn set_enabled(enabled: bool, cx: &mut App) {
    sound::set_enabled(enabled);
    if enabled {
        return;
    }
    close_tickets(cx);
}

pub fn close_tickets(cx: &mut App) {
    let old = cx.update_global::<Tickets, _>(|tickets, _| std::mem::take(&mut tickets.0));
    for (handle, _) in old {
        let _ = handle.update(cx, |ticket, window, _| ticket.close(window));
    }
}

/// 按事件种类读取启用条件、复用短时间内的复制票，并将窗口总数限制到三张。
fn display(event: Event, cx: &mut App) {
    let state = app_state::read(cx);
    let settings = &state.settings;
    if !settings.notify_enabled {
        return;
    }
    if let Some(cue) = event.cue {
        play(cue, settings, false);
    }
    if event.label.is_empty()
        || !match event.class {
            Class::Copy => settings.notify_copy_preview,
            Class::Result => settings.notify_result,
            Class::Status => settings.notify_status,
            Class::Startup => settings.notify_startup,
            Class::Warning | Class::Error => settings.notify_error,
        }
    {
        return;
    }
    let lang = i18n::resolve(&settings.lang);
    let mut title = i18n::t(lang, event.label).to_owned();
    if let Some(n) = event.count {
        title = title.replace("{n}", &n.to_string());
    }
    let duration = match settings.notify_duration_ms {
        0 => None,
        ms @ (2000 | 3000 | 5000) => Some(Duration::from_millis(ms.into())),
        _ => Some(Duration::from_secs(3)),
    };
    let palette = state.theme.palette();
    let reduce_motion = settings.reduced_motion;
    let Some(work) = WorkArea::under_cursor(&settings.notify_position) else {
        return;
    };
    let now = Instant::now();
    let mut tickets = cx.update_global::<Tickets, _>(|t, _| std::mem::take(&mut t.0));
    let mut merged = false;
    tickets.retain(|(handle, _)| handle.update(cx, |_, _, _| {}).is_ok());
    if event.class == Class::Copy {
        for (handle, _) in tickets.iter().rev().filter(|(_, area)| *area == work) {
            merged = handle
                .update(cx, |ticket, window, cx| {
                    if ticket.class != Class::Copy
                        || ticket.closing
                        || now.duration_since(ticket.updated) > Duration::from_millis(300)
                    {
                        return false;
                    }
                    ticket.replace(
                        title.clone(),
                        event.detail.clone(),
                        event.preview.clone(),
                        duration,
                        window,
                        cx,
                    );
                    true
                })
                .unwrap_or(false);
            if merged {
                break;
            }
        }
    }
    if !merged {
        while tickets.len() >= 3 {
            if let Some((handle, _)) = tickets.pop_front() {
                let _ = handle.update(cx, |ticket, window, _| ticket.close(window));
            }
        }
        let ticket = Ticket::new(
            event.class,
            title,
            event.detail,
            event.preview,
            duration,
            palette,
            lang,
            reduce_motion,
        );
        let (x, y) = work.anchor(ticket.height());
        if let Ok(handle) =
            cx.open_window(ticket.options(x, y, work.scale), |window, cx| {
                Ticket::prepare_frame(window);
                cx.new(|_| ticket)
            })
        {
            tickets.push_back((handle, work));
            layout(&tickets, cx);
            let _ = handle.update(cx, |ticket, window, cx| ticket.show(handle, window, cx));
        }
    } else {
        layout(&tickets, cx);
    }
    cx.update_global::<Tickets, _>(|t, _| t.0 = tickets);
}

/// 票在入场、退场或摘要尺寸变动时重新计算位置，不对静态帧轮询。
fn layout(tickets: &VecDeque<(WindowHandle<Ticket>, WorkArea)>, cx: &mut App) {
    for (i, (handle, area)) in tickets.iter().enumerate() {
        let heights: Vec<f32> = tickets
            .iter()
            .filter(|(_, a)| a == area)
            .filter_map(|(h, _)| h.update(cx, |t, _, _| t.height()).ok())
            .collect();
        let slot = tickets.iter().take(i).filter(|(_, a)| a == area).count();
        let _ = handle.update(cx, |ticket, window, _| {
            area.place(window, &heights, slot, ticket.height())
        });
    }
}

/// 窗口关闭后收回队列条目，余票合拢。
fn remove(handle: WindowHandle<Ticket>, cx: &mut App) {
    let _ = handle.update(cx, |ticket, window, _| ticket.close(window));
    let mut tickets = cx.update_global::<Tickets, _>(|t, _| std::mem::take(&mut t.0));
    tickets.retain(|(h, _)| h.window_id() != handle.window_id());
    layout(&tickets, cx);
    let last_closed = tickets.is_empty();
    cx.update_global::<Tickets, _>(|t, _| t.0 = tickets);
    // 启动票关闭后若绳子仍未出现，补一次工作集整理，避免启动提示窗口抬高常驻内存。
    if last_closed && clip_win::hotkey::line_hwnd() == 0 {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = cx.update(|_| {
                if clip_win::hotkey::line_hwnd() == 0 {
                    clip_win::memory::trim_working_set();
                }
            });
        })
        .detach();
    }
}
