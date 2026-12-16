//! 检查状态归 UI 线程，网络请求、磁盘复制和校验走后台。

use clip_win::update as net;
use ui_kit::app_state;
use gpui_kit::{App, Global};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub enum State {
    Idle,
    Checking,
    Latest,
    Available(net::Available),
    Downloading(net::Available, u64),
    Ready(net::Available, Arc<net::Verified>),
    Restarting,
    Error(Option<net::Available>, String),
}

pub struct Updates {
    pub state: State,
    viewing: bool,
    last_attempt: Option<Instant>,
    progress: Option<Arc<AtomicU64>>,
    timed: bool,
}
impl Global for Updates {}

pub(crate) use ui_rope::UpdateBadge as Badge;

fn badge(cx: &mut App, unseen: bool) {
    if cx.global::<Badge>().0 != unseen {
        cx.set_global(Badge(unseen));
    }
}

pub fn install(cx: &mut App) {
    cx.set_global(Badge(false));
    cx.set_global(Updates {
        state: State::Idle,
        viewing: false,
        last_attempt: None,
        progress: None,
        timed: false,
    });
}

/// 首次呼出后再启动定时检查，启动与托盘常驻阶段不提前加载网络栈。
pub fn start(cx: &mut App) {
    if cx.global_mut::<Updates>().timed {
        return;
    }
    cx.global_mut::<Updates>().timed = true;
    cx.spawn(async move |cx| {
        let mut delay = Duration::from_secs(12);
        loop {
            cx.background_executor().timer(delay).await;
            // 绳子收起时不做自动检查，避免托盘常驻阶段拉入网络栈与证书缓存。
            if clip_win::hotkey::line_hwnd() == 0 {
                delay = Duration::from_secs(60);
                continue;
            }
            let _ = cx.update(|cx| check(cx, false));
            delay = Duration::from_secs(6 * 3600);
        }
    })
    .detach();
}

pub fn read(cx: &App) -> &Updates {
    cx.global::<Updates>()
}

fn set(cx: &mut App, state: State) {
    cx.global_mut::<Updates>().state = state;
}

pub fn viewing(cx: &mut App, viewing: bool) {
    let update = cx.global_mut::<Updates>();
    update.viewing = viewing;
    if viewing {
        badge(cx, false);
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn save(cx: &mut App, change: impl FnOnce(&mut clip_store::settings::Settings)) -> bool {
    let mut settings = app_state::read(cx).settings.clone();
    change(&mut settings);
    match clip_store::settings::save_settings(&settings) {
        Ok(()) => {
            crate::shell::install_settings(cx, settings);
            true
        }
        Err(err) => {
            set(cx, State::Error(None, err));
            false
        }
    }
}

pub fn frequency(cx: &mut App, frequency: clip_store::settings::Frequency) {
    if !save(cx, |s| s.update_check = frequency) {
        return;
    }
    if frequency == clip_store::settings::Frequency::Never
        && !matches!(
            read(cx).state,
            State::Checking | State::Downloading(..) | State::Ready(..) | State::Restarting
        )
    {
        set(cx, State::Idle);
        badge(cx, false);
    }
}

pub fn check(cx: &mut App, manual: bool) {
    let update = read(cx);
    if matches!(
        update.state,
        State::Checking | State::Downloading(..) | State::Ready(..) | State::Restarting
    ) || update
        .last_attempt
        .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    {
        return;
    }
    let settings = &app_state::read(cx).settings;
    let now = now();
    if !manual && !settings.update_check.due(settings.update_last_check, now) {
        return;
    }
    let skipped = settings.update_skipped.clone();
    let update = cx.global_mut::<Updates>();
    update.last_attempt = Some(Instant::now());
    update.state = State::Checking;
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { net::check(&skipped) })
            .await;
        let _ = cx.update(|cx| {
            if !save(cx, |s| s.update_last_check = now) {
                return;
            }
            if !manual && app_state::read(cx).settings.update_check == clip_store::settings::Frequency::Never {
                set(cx, State::Idle);
                return;
            }
            let unseen = matches!(result, Ok(Some(_))) && !read(cx).viewing;
            badge(cx, unseen);
            set(
                cx,
                match result {
                    Ok(Some(release)) => State::Available(release),
                    Ok(None) => State::Latest,
                    Err(err) => {
                        eprintln!("检查更新失败：{err}");
                        State::Error(None, err)
                    }
                },
            );
        });
    })
    .detach();
}

pub fn dismiss(cx: &mut App, version: Option<String>) {
    if let Some(version) = version {
        if !save(cx, |s| s.update_skipped = version) {
            return;
        }
    }
    badge(cx, false);
    set(cx, State::Idle);
}

pub fn clear_skip(cx: &mut App) {
    let _ = save(cx, |s| s.update_skipped.clear());
}

pub fn download(cx: &mut App, release: net::Available) {
    if !matches!(
        read(cx).state,
        State::Available(_) | State::Error(Some(_), _)
    ) {
        return;
    }
    let progress = Arc::new(AtomicU64::new(0));
    let worker = progress.clone();
    cx.global_mut::<Updates>().progress = Some(progress.clone());
    set(cx, State::Downloading(release.clone(), 0));
    let poll_release = release.clone();
    cx.spawn(async move |cx| {
        let mut last = 0;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let keep = cx.update(|cx| {
                if !read(cx)
                    .progress
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &progress))
                {
                    return false;
                }
                let read = progress.load(Ordering::Relaxed);
                if read == u64::MAX {
                    return false;
                }
                if read != last {
                    set(cx, State::Downloading(poll_release.clone(), read));
                    last = read;
                }
                true
            });
            if !keep {
                break;
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let copy = worker.clone();
        let candidate = release.clone();
        let result = cx
            .background_executor()
            .spawn(async move { net::download(&candidate, &copy) })
            .await;
        let _ = cx.update(|cx| {
            if !read(cx)
                .progress
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &worker))
            {
                return;
            }
            cx.global_mut::<Updates>().progress = None;
            set(
                cx,
                match result {
                    Ok(path) => State::Ready(release, Arc::new(path)),
                    Err(err) => {
                        eprintln!("下载更新失败：{err}");
                        State::Error(Some(release), err)
                    }
                },
            );
        });
    })
    .detach();
}

pub fn cancel(cx: &mut App) {
    let release = match &read(cx).state {
        State::Downloading(release, _) | State::Ready(release, _) => release.clone(),
        _ => return,
    };
    if let Some(progress) = cx.global_mut::<Updates>().progress.take() {
        progress.store(u64::MAX, Ordering::Relaxed);
    }
    set(cx, State::Available(release));
}

pub fn restart(cx: &mut App) {
    let State::Ready(release, path) = read(cx).state.clone() else {
        return;
    };
    let settings = &app_state::read(cx).settings;
    if let Err(err) = clip_store::settings::save_settings(settings) {
        set(cx, State::Error(Some(release), err));
        return;
    }
    set(cx, State::Restarting);
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { net::restart(&path) })
            .await;
        let _ = cx.update(|cx| match result {
            Ok(()) => cx.quit(),
            Err(err) => set(cx, State::Error(Some(release), err.to_string())),
        });
    })
    .detach();
}
