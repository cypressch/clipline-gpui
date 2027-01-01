// ClipLine-GPUI：基于 Rust + GPUI 的 ClipLine 重构工程。
//
// 约定：本工程每个函数都必须有中文注释，说明它做了什么。

//! 入口只负责组装各层：app（应用壳层）/ line（晾衣绳主界面）/ clipboard（剪贴板域）/
//! storage（数据与时间）/ migrate（旧数据迁移）/ platform（Win32 集成）。
//!
//! 双击 exe 不弹黑色终端窗口：日志改写到 %APPDATA%\clipline.chenclub.top\clipline.log，
//! 见 clip_win::log_file（它把 stdout/stderr 接到日志文件上，所以现有的
//! println!/eprintln! 全部原样落盘）。
#![windows_subsystem = "windows"]

mod shell;
mod motion;
mod storage;
mod tray_menu;
mod update_window;

use gpui_kit::*;

// 入口里按原来的模块名引用各层，避免把业务代码改成深层路径（模块搬家但名字不变）。
use ui_settings as settings;
use ui_kit::theme;
use ui_overlay::{migrate_view, notify, preview};
use clip_win::{
    esc_hook, global_click, hotkey, single_instance, tray, win_frame,
};

/// 构造主界面窗口参数：贴主屏顶部、整屏宽、427 逻辑像素高（底部只比胶囊低 5px）、透明、置顶、不抢焦点。
fn line_window_options(app: &mut App) -> WindowOptions {
    // 取主显示器的边界；取不到时退回 1920×1080 的保守假设。
    let screen = app.primary_display().map(|d| d.bounds()).unwrap_or_else(|| Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(1920.), px(1080.)),
    });
    let vertical = ui_kit::app_state::read(app).settings.line_layout == clip_core::vertical::Layout::Vertical;
    let width = if vertical { px(clip_core::vertical::WINDOW_WIDTH).min(screen.size.width) } else { screen.size.width };
    let origin = if vertical { point(screen.origin.x + screen.size.width - width, screen.origin.y) } else { screen.origin };
    let height = if vertical { screen.size.height } else { px(clip_core::scale::window_height()) };
    WindowOptions {
        // 先按整屏宽、427 高给出初值，创建后再用 Win32 做帧边界补偿。
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin,
            size: size(width, height),
        })),
        // 不要标题栏与系统装饰，做成覆盖层。
        titlebar: None,
        window_decorations: Some(WindowDecorations::Client),
        // 创建时不抢焦点，避免打断用户正在操作的程序。
        focus: false,
        // 启动只驻留托盘，第一次呼出仍走 show_rope。
        show: false,
        // PopUp 在 Windows 上对应 WS_EX_TOPMOST | WS_EX_TOOLWINDOW（置顶、不占任务栏）。
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        // 覆盖层永远不是「活动窗口」，GPUI 默认会把非活动窗口限到约 30fps；
        // 这里关掉非活动限帧，避免动画被腰斩。
        inactive_frame_interval: None,
        // 窗口背景透明，才能透出桌面。
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// 打开主界面的透明覆盖窗（绳子版式），根背景透明。
/// 组件库默认会给根表面铺主题背景色，这里用 Root 的实例样式把它覆盖为全透明。
fn open_transparent_window(options: WindowOptions, theme: theme::ThemeId, cx: &mut App) -> (WindowHandle<base::Root>, Entity<ui_rope::LineView>) {
    let mut line = None;
    let handle = cx.open_window(options, |window, cx| {
        // 先创建内容视图。
        let view = cx.new(|cx| ui_rope::LineView::new(theme, window, cx));
        line = Some(view.clone());
        // 再用 base::Root 包一层；实例样式优先于插件默认样式，因此透明生效。
        cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
    })
    .expect("Failed to open window");
    (handle, line.expect("绳窗未创建视图"))
}

type RopeWindow = (WindowHandle<base::Root>, Entity<ui_rope::LineView>);

/// 销毁主窗并释放缓存；`remove_window` 走完当前更新后再整理工作集。
fn destroy_main_window(
    cx: &mut App,
    main_window: &std::rc::Rc<std::cell::RefCell<Option<RopeWindow>>>,
) {
    let handle = main_window.borrow_mut().take();
    hotkey::set_line_hwnd(0);
    if let Some((handle, _)) = handle {
        let _ = handle.update(cx, |_root, window, _| window.remove_window());
    }
    clip_store::history::clear_text_cache();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(180)).await;
        let _ = cx.update(|_| {
            if clip_win::hotkey::line_hwnd() == 0 {
                clip_win::memory::trim_working_set();
            }
        });
    })
    .detach();
}

/// 程序入口：把真正的主逻辑放到大栈线程里跑。
///
/// debug 构建下 line.rs 的 render 栈帧很大，Windows 默认 1MB 主线程栈会 stack overflow。
fn main() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--version") {
        // GUI 子系统从终端启动时显式接回父控制台；不初始化应用或数据目录。
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        println!("ClipLine {}", clip_core::version::VERSION);
        return;
    }
    let handle = std::thread::Builder::new()
        .name("clipline-main".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(run_app)
        .expect("创建主线程失败");
    let _ = handle.join();
}

#[cfg(test)]
mod heartbeat_sample {
    #[test]
    #[ignore]
    fn heartbeat_desktop_sample() {
        assert!(std::env::var_os("CLIPLINE_HEARTBEAT_SANDBOX").is_some());
        super::main();
    }

    /// 隔离数据目录中的全局快捷键桌面验收入口。
    #[test]
    #[ignore]
    fn shortcuts_desktop_sample() {
        assert!(std::env::var_os("CLIPLINE_DATA_DIR").is_some_and(|path| !path.is_empty()));
        super::main();
    }
}

/// 真正的主逻辑：DPI、单实例、创建窗口与全局钩子。
fn run_app() {
    use ui_kit::i18n::{self, Lang};

    let paper_desktop = cfg!(debug_assertions) && std::env::var_os("CLIPLINE_PAPER_DESKTOP").is_some();
    if paper_desktop {
        assert!(std::env::var_os("CLIPLINE_DATA_DIR").is_some_and(|path| !path.is_empty()));
    }
    let system_lang = if clip_win::locale::system_is_chinese() { Lang::Zh } else { Lang::En };
    i18n::set_system_lang(system_lang);
    storage::register_hooks();
    shell::settings_hooks::register();
    ui_rope::register_hooks(ui_rope::Hooks {
        open_settings: settings::open,
        open_data: settings::open_data,
        open_sync: settings::open_sync,
        open_sync_pairing: settings::open_sync_pairing,
        device_glyph: settings::device_glyph,
        device_icon: settings::device_icon,
        preview_is_open: preview::is_open,
        preview_close: preview::close,
        preview_open: preview::open,
        notice: |class, label, detail| notify::notice(class.into(), label, detail),
        count: |class, label, count| notify::count(class.into(), label, count),
        copied: notify::copied,
        window_hz: motion::window_hz,
    });
    // Windows 通知仍发送原标签，在进入展示层前映射到词表键。
    fn notification_key(label: &'static str) -> &'static str {
        match label {
            "merge_busy" => "merge.busy",
            "merge_pasted" => "merge.pasted",
            "merge_copy_only" => "merge.copy_only",
            "merge_copied" => "merge.copied",
            "nt_deleted" => "app.notify.deleted",
            "nt_pinned" => "app.notify.pinned",
            "nt_unpinned" => "app.notify.unpinned",
            "nt_hotkey_error" => "app.notify.hotkey_error",
            "nt_write_error" => "app.notify.write_error",
            "nt_image_error" => "app.notify.image_error",
            "save_failed" => "app.save_failed",
            _ => label,
        }
    }
    clip_win::register_hooks(clip_win::Hooks {
        notice: |class, label, detail| {
            notify::notice(class.into(), notification_key(label), detail)
        },
        count: |class, label, count| notify::count(class.into(), notification_key(label), count),
        copied: notify::copied,
        paste: notify::paste,
        open_hwnd: preview::open_hwnd,
        queue_pan: preview::queue_pan,
        queue_wheel: preview::queue_wheel,
    });
    // 先把日志接到文件：GUI 子系统没有控制台，越早接管越不会丢开头的日志。
    clip_win::log_file::install();
    // 数据目录骨架（便携版 exe 同级 ClipLineData）：data/images、data/icons、log。
    if let Err(err) = clip_store::paths::prepare_dirs() {
        eprintln!("准备数据目录失败：{err}");
    }
    // 上次交给系统看图器的临时 PNG 已经没用了（WebP 解码出的副本）。
    clip_win::shell_open::clean_decoded_copies();
    // 后台清掉没人引用的图片文件（整理留下的孤儿、写了一半的 .tmp），不挡首帧。
    std::thread::Builder::new()
        .name("clipline-sweep".to_string())
        .spawn(|| {
            let root = clip_store::paths::data_dir();
            let swept = clip_store::db::with(|db| db.sweep_orphans(&root));
            if let Some((rows, files, freed)) = swept {
                if rows > 0 || files > 0 {
                    println!("清理孤儿资源：删 {rows} 行 / {files} 个文件 / {freed} 字节");
                }
            }
        })
        .ok();
    // 先声明 DPI 感知，再创建窗口，否则 Windows 会按 150% 位图缩放我们的画面。
    win_frame::enable_per_monitor_dpi();
    // 单实例：已有进程在跑时直接退出，避免两个实例抢同一个全局快捷键。
    if !cfg!(test) && !paper_desktop && !single_instance::acquire() {
        eprintln!("已有 ClipLine 实例在运行，本进程退出");
        return;
    }
    // --settings 启动时直接打开设置窗口，方便脚本化验收设置页。
    let settings_mode = std::env::args().any(|arg| arg == "--settings");
    application().with_assets(assets::Assets).run(move |cx| {
        // 初始化 Kit 各层（主题、组件、资源）。
        init(cx);
        // 托盘常驻应用由自身控制退出；主窗收起销毁时不能跟着关闭整个进程。
        cx.set_quit_mode(QuitMode::Explicit);
        // 读取设置（首次运行会写入默认 settings.json）。
        let (settings, warning) = storage::load_startup_settings();
        if let Some(warning) = warning {
            eprintln!("设置读取警告：{warning}");
        }
        if clip_store::paths::settings_path().exists() {
            // 已存在就不覆盖，避免把用户改动冲掉。
        } else if let Err(err) = clip_store::settings::save_settings(&settings) {
            eprintln!("写入默认设置失败：{err}");
        } else {
            eprintln!("已写入默认设置：{}", clip_store::paths::settings_path().display());
        }
        let theme = theme::ThemeId::from_key(&settings.theme);
        // 安装跨窗口全局状态，供设置窗口读写。
        crate::shell::install_settings(cx, settings.clone());
        shell::update::install(cx);
        storage::install_media_picker(cx);
        notify::install(cx, &settings);
        #[cfg(test)]
        if paper_desktop && let Ok(mode)=std::env::var("CLIPLINE_WORKBENCH_SAMPLE"){
            workbench_sample(&mode,theme,cx);
            return;
        }
        if paper_desktop {
            let json_mode = std::env::var("CLIPLINE_PAPER_JSON").unwrap_or_default();
            let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .expect("fixture clock after Unix epoch").as_nanos() as u64;
            let editor = json_mode == "edit";
            let text = if editor || json_mode == "1" {
                let row = r#"{"键":"中文😀","values":[true,null,-2.5]}"#;
                format!("[{}]", vec![row; if editor { 2 } else { 80 }].join(","))
            } else {
                "Paper fixture 汉字 😀\nA long line for visual verification of wrap while resizing. ".repeat(24)
            };
            let mut item = clip_core::model::ClipItem::fresh(id, clip_core::model::Kind::Text,
                String::new(), None, Vec::new(), clip_win::clock::now_ms(), None, None);
            clip_store::db::with(|db| db.insert_item(&mut item, &text)).unwrap().unwrap();
            clip_store::history::reload_from_disk();
            let options = line_window_options(cx);
            let (handle, line) = open_transparent_window(options, theme, cx);
            let _ = handle.update(cx, |_, window, _| {
                window.set_window_title("ClipLine Paper Sandbox");
                let hwnd = win_frame::hwnd_of(window).unwrap();
                let _ = win_frame::set_topmost(window);
                let _ = win_frame::show_rope(hwnd);
                win_frame::request_paint(window);
            });
            if std::env::var_os("CLIPLINE_PAPER_PREVIEW").is_some_and(|value| value == "1") {
                cx.spawn(async move |cx| {
                    let _ = line.update(cx, |line, cx| {
                        if editor { line.open_editor(id, cx); } else { line.open_preview(id, cx); }
                    });
                }).detach();
            }
            cx.spawn(async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(300)).await;
                // 夹具没有托盘，直接结束隔离进程，避免只收掉窗口后仍滞留。
                eprintln!("PAPER_FIXTURE_EXIT");
                std::process::exit(0);
            }).detach();
            return;
        }
        // 主窗按需创建：启动阶段只拉起剪贴板监听、托盘与后台同步，不加载 GPUI 渲染窗与图片缓存。
        clip_win::start();
        if cfg!(debug_assertions) && std::env::var_os("CLIPLINE_HEARTBEAT_SANDBOX").is_some() {
            // 临时采样入口：独立数据目录，不抢正在运行实例的钩子和托盘。
            assert!(std::env::var_os("CLIPLINE_DATA_DIR").is_some());
            let options = line_window_options(cx);
            let (_handle, _) = open_transparent_window(options, theme, cx);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(35)).await;
                let _ = cx.update(|cx| cx.quit());
            }).detach();
            return;
        }
        shell::update::start(cx);
        // 原生线程先装上事件通道，随后启动的快捷键/托盘才能把呼出交给界面线程。
        let rope_events = clip_win::rope::install();
        global_click::install();
        esc_hook::install();
        hotkey::configure_quick(&settings);
        if let Err(err) = hotkey::spawn(&settings.hotkey_clip) {
            eprintln!("{err}");
            notify::notice(notify::Class::Error, "app.notify.hotkey_error", err);
        }
        // 托盘图标：左键显示/隐藏绳子，右键菜单可开设置或退出。
        tray::install(ui_kit::i18n::t(
            ui_kit::i18n::resolve(&settings.lang),
            "settings.about.product_name",
        ));
        // 启动提示立即发出，不等绳子首次呼出，避免误以为程序未启动。
        notify::startup();
        if settings_mode {
            settings::open(cx);
        }
        storage::start_sync_workers(&settings);
        // P-05：首次发现旧版数据时弹迁移提示；关掉启动检测或选过「不再提示」就不弹。
        let migration_opened = settings.detect_legacy && migrate::has_pending() && !migrate::prompt_skipped();
        if migration_opened {
            migrate_view::open(cx, shell::install_settings);
        }
        // 绳子窗口生命周期：呼出时创建并落下，收起动画结束后销毁窗口、清缓存并整理工作集。
        let main_window: std::rc::Rc<std::cell::RefCell<Option<RopeWindow>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        cx.spawn(async move |cx| {
            let mut cleanup_task = None;
            while let Ok(event) = rope_events.recv().await {
                use clip_win::rope::RopeEvent;
                let _ = cx.update(|cx| match event {
                    RopeEvent::TrayMenu(x, y) => tray_menu::open((x, y), cx),
                    clip_win::rope::RopeEvent::Hidden => {
                        if win_frame::rope_intent_shown() { return; }
                        let minutes = ui_kit::app_state::read(cx).settings.memory_saver_delay_minutes();
                        cleanup_task.take();
                        if minutes == 0 {
                            destroy_main_window(cx, &main_window);
                        } else {
                            // 同时只保留一次延迟回收，再呼出时直接取消等待。
                            let main_window = main_window.clone();
                            cleanup_task = Some(cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_secs(minutes * 60))
                                    .await;
                                let _ = cx.update(|cx| {
                                    if !clip_win::win_frame::rope_intent_shown() {
                                        destroy_main_window(cx, &main_window);
                                    }
                                });
                            }));
                        }
                    }
                    RopeEvent::Shortcut(action) => {
                        use clip_store::settings::Shortcut;
                        if !win_frame::rope_intent_shown() {
                            return;
                        }
                        if action == Shortcut::Settings {
                            settings::open(cx);
                            return;
                        }
                        if let Some((handle, view)) = main_window.borrow().as_ref() {
                            let _ = handle.update(cx, |_, window, cx| {
                                view.update(cx, |view, cx| match action {
                                    Shortcut::Multi => view.toggle_multi(cx),
                                    Shortcut::Search => view.toggle_search(window, cx),
                                    Shortcut::Pinned => view.toggle_top_collapse(cx),
                                    _ => {}
                                });
                            });
                        }
                    }
                    RopeEvent::Toggle => {
                        let was_shown = win_frame::rope_intent_shown();
                        cleanup_task.take();
                        let raw = clip_win::hotkey::line_hwnd();
                        if was_shown && raw != 0 {
                            let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
                            clip_win::win_frame::hide_rope(hwnd);
                            return;
                        }
                        let mut slot = main_window.borrow_mut();
                        if slot.is_none() {
                            let settings = ui_kit::app_state::read(cx).settings.clone();
                            let theme = theme::ThemeId::from_key(&settings.theme);
                            let options = line_window_options(cx);
                            let (handle, view) = open_transparent_window(options, theme, cx);
                            let raw = handle.update(cx, |_root, window, _cx| {
                                let _ = clip_win::app_icon::set_window_icon(window);
                                let _ = win_frame::disable_window_edge_shadow(window);
                                win_frame::hwnd_of(window).map(|hwnd| hwnd.0 as isize)
                            });
                            match raw {
                                Ok(Ok(raw)) => {
                                    let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
                                    clip_win::hotkey::set_line_hwnd(raw);
                                    let placed = win_frame::place_rope(hwnd, &settings);
                                    if let Err(err) = placed {
                                        eprintln!("窗口对齐失败：{err}");
                                    }
                                    let _ = handle.update(cx, |_root, window, _| win_frame::request_paint(window));
                                    let first_frame = view.clone();
                                    *slot = Some((handle, view));
                                    if settings.line_layout == clip_core::vertical::Layout::Vertical {
                                        let _ = handle.update(cx, move |_, window, _| {
                                            window.on_next_frame(move |_, cx| {
                                                cx.spawn(async move |cx| {
                                                    if clip_win::hotkey::line_hwnd() == raw && !win_frame::rope_intent_shown() {
                                                        win_frame::show_rope(windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void));
                                                        let _ = first_frame.update(cx, |_, cx| cx.notify());
                                                    }
                                                }).detach();
                                            });
                                            win_frame::request_paint(window);
                                        });
                                    } else {
                                        win_frame::show_rope(hwnd);
                                    }
                                    clip_win::start_backfill();
                                }
                                Ok(Err(err)) => {
                                    eprintln!("主窗口句柄不可用：{err}");
                                    let _ = handle.update(cx, |_root, window, _| window.remove_window());
                                }
                                Err(err) => eprintln!("主窗口未就绪：{err}"),
                            }
                        } else if raw != 0 && !was_shown {
                            let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
                            let prefs = &ui_kit::app_state::read(cx).settings;
                            if prefs.line_layout == clip_core::vertical::Layout::Vertical || win_frame::right_rope() || prefs.line_display == "cursor" {
                                if let Err(err) = win_frame::place_rope(hwnd, prefs) { eprintln!("窗口对齐失败：{err}"); }
                            }
                            clip_win::win_frame::show_rope(hwnd);
                            if win_frame::right_rope() && let Some((_, view)) = slot.as_ref() {
                                view.update(cx, |_, cx| cx.notify());
                            }
                            clip_win::start_backfill();
                        }
                    }
                });
            }
        }).detach();
        #[cfg(test)]
        if std::env::var_os("CLIPLINE_TRAY_SAMPLE").is_some() {
            assert!(std::env::var_os("CLIPLINE_DATA_DIR").is_some());
            if let Ok(cursor) = win_frame::cursor_screen_pos() {
                tray_menu::open(cursor, cx);
            }
            cx.spawn(async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(100)).await;
                let _ = cx.update(|cx| cx.quit());
            }).detach();
        }
        // 启动后没有绳子窗口时整理一次工作集：托盘常驻阶段只留最小驻留集。
        if !settings_mode && !migration_opened {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
                let _ = cx.update(|cx| {
                    if clip_win::hotkey::line_hwnd() == 0 && cx.windows().is_empty() {
                        clip_win::memory::trim_working_set();
                    }
                });
            }).detach();
        }
    });
}

#[cfg(test)]
fn workbench_sample(mode:&str,theme:theme::ThemeId,cx:&mut App){
    use clip_core::model::{ClipItem,Kind};
    let root=clip_store::paths::data_dir();
    assert!(root.ends_with("workbench-ui-sandbox") || root.file_name().unwrap().to_string_lossy().starts_with("wbtest-"));
    let now=clip_win::clock::now_ms();
    if mode=="editor"{
        let mut item=ClipItem::fresh(1,Kind::Text,String::new(),None,vec![],now,None,None);
        let body="交付清单\n\n设计稿与图标\n检查窄窗和文字换行\n检查键盘与鼠标操作\n".repeat(80);
        clip_store::db::with(|db|db.insert_item(&mut item,&body)).unwrap().unwrap();
        clip_store::history::reload_from_disk();
        let options=line_window_options(cx);
        let (_,line)=open_transparent_window(options,theme,cx);
        line.update(cx,|line,cx|line.open_preview(1,cx));
    }else if mode=="files" {
        let dir=root.join("设计交付");
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths=vec![dir.clone()];
        for name in ["设计交付说明.md","季度报告.pdf","明细.csv","示例.rs","配置.json","归档.zip"] {
            let path=dir.join(name);
            std::fs::write(&path,"sandbox").unwrap();
            paths.push(path);
        }
        let mut item=ClipItem::fresh(1,Kind::File,String::new(),None,paths,now,None,None);
        clip_store::db::with(|db|db.insert_item(&mut item,"")).unwrap().unwrap();
        clip_store::history::reload_from_disk();
        let item=clip_store::history::store().lock().unwrap().first().unwrap().clone();
        preview::window::open((760.,520.),cx,|_,_|preview::body::PreviewPaper::new(item,None,None,|_,_|{})).unwrap();
    }else if mode=="review" {
        clip_store::db::with(|db|{
            let c=db.connection();
            c.execute_batch("INSERT INTO sync_cutover(singleton,cutover_id,state,frozen_digest,seed_lane) VALUES(1,'fixture','active',zeroblob(32),'test');").unwrap();
            for n in 1..=3{
                let uid=format!("sample-card-{n}");
                c.execute("INSERT INTO item(uid,kind,text,ts,updated_at) VALUES(?1,0,?2,?3,?3)",(&uid,format!("交付清单\n第 {n} 版 · 待校对"),now)).unwrap();
                let local=format!("v2:local:{n}");
                let remote=format!("v2:remote:{n}");
                for (device,id) in [("local",&local),("remote",&remote)]{
                    let head=serde_json::json!({"v":2,"id":id,"origin_device":device,"origin_seq":n,"entity":"item","uid":uid,"op":"put","rev":1,"at":now,"fields_present":["item.core","item.favorite"]});
                    c.execute("INSERT INTO sync_field_change(change_id,header) VALUES(?1,?2)",(id,head.to_string())).unwrap();
                }
                c.execute("INSERT OR REPLACE INTO sync_entity_head VALUES('item',?1,?2)",(&uid,&local)).unwrap();
                let payload=serde_json::json!({"kind":0,"text":"交付清单\n已校对","ts":now,"paste_count":0});
                c.execute("INSERT INTO sync_field VALUES(?1,'item.core',?2)",(&remote,payload.to_string())).unwrap();
                c.execute("INSERT INTO sync_field VALUES(?1,'item.favorite',json_object('pinned',?2))",(&remote,i64::from(n!=3))).unwrap();
                c.execute("INSERT INTO sync_field_conflict(local_id,incoming_id) VALUES(?1,?2)",(&local,&remote)).unwrap();
            }
        }).unwrap();
        ui_overlay::conflict::open(None,cx);
    }
    let seconds=if mode=="empty"{1}else{65};
    cx.spawn(async move|cx|{
        cx.background_executor().timer(std::time::Duration::from_secs(seconds)).await;
        let _=cx.update(quit_windows);
    }).detach();
}

// 先在 UI 线程释放 HWND 和无障碍适配器，避免 COM 析构再次分发焦点事件。
fn quit_windows(cx:&mut App){
    for handle in cx.windows(){
        let _=handle.update(cx,|_,window,_|window.remove_window());
    }
    cx.defer(|cx|cx.quit());
}
