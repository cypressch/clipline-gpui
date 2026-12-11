//! 旧数据迁移提示窗（P-05）：晾衣绳主题，导入 / 暂不 / 不再提示。
//!
//! 上一版用的是组件库默认样式（白底按钮 + 系统标题栏），和应用的麻绳纸卡不是一套。
//! 现在改成自绘面板：纸底卡片、圆角、自绘红点关闭，按钮与分段都是强调色胶囊。
//!
//! 两种来源都支持：
//! - Tauri 旧版的目录（`%APPDATA%\com.clipline.app` 里 settings.json 指向的 data_dir）；
//! - 上一代 JSON 存储的 `data.json`：自动找三个候选位置，也能让用户自己选一份。
//!
//! 新目录已有数据时额外提供「覆盖 / 跳过 / 合并」三选一，默认合并（最不容易丢数据）。
//! 旧目录只读，导入只往新目录写。

use ui_kit::theme::rs;
use gpui_kit::*;

use migrate::Conflict;
use clip_store::settings::Settings;
use ui_kit::app_state;
use ui_kit::theme::{self, Palette};

/// 迁移提示窗口的根视图。
pub struct MigrationView {
    /// 导入后由应用安装设置并更新字体缩放。
    install_settings: fn(&mut App, Settings),
    /// 当前选中的冲突策略。
    conflict: Conflict,
    /// 操作结果提示。
    status: Option<String>,
    /// 提示是成功态还是失败态。
    status_ok: bool,
    /// 是否已经导入完成。
    finished: bool,
    /// 旧数据规模预览（Tauri 旧版目录）。
    preview: Option<migrate::Preview>,
    /// 上一代 data.json 的自动预览。
    legacy: Option<migrate::legacy_json::Preview>,
    /// 用户自己选的那份 data.json。
    picked: Option<migrate::legacy_json::Preview>,
    /// 鼠标是否停在左上角红点里（决定画不画 ✕）。
    close_hover: bool,
}

impl MigrationView {
    /// 创建视图，默认选择「合并」并统计旧数据规模。
    fn new(install_settings: fn(&mut App, Settings)) -> Self {
        Self {
            install_settings,
            conflict: Conflict::Merge,
            status: None,
            status_ok: true,
            finished: false,
            preview: migrate::preview(),
            legacy: migrate::legacy_json::preview(),
            picked: None,
            close_hover: false,
        }
    }
}

/// 打开迁移提示窗口（无系统标题栏、纸张底、置顶）。
pub fn open(cx: &mut App, install_settings: fn(&mut App, Settings)) {
    const WIDTH: f32 = 620.0;
    const HEIGHT: f32 = 560.0;
    let (x, y) = clip_win::win_frame::centered_origin(WIDTH, HEIGHT);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x), px(y)),
            size: size(px(WIDTH), px(HEIGHT)),
        })),
        titlebar: None,
        focus: false,
        // 面板铺满窗口只解决稳态外观；透明 HWND 在首帧提交前可见仍会闪黑。
        show: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let result = cx.open_window(options, move |window, cx| {
        let view = cx.new(|_| MigrationView::new(install_settings));
        cx.new(|cx| base::Root::new(view, window, cx).bg(transparent_black()))
    });
    match result {
        Ok(handle) => {
            let _ = handle.update(cx, |_root, window, _cx| {
                let _ = clip_win::win_frame::center_on_monitor(window, WIDTH, HEIGHT);
                let _ = clip_win::app_icon::set_window_icon(window);
                let _ = clip_win::win_frame::set_topmost(window);
                let Ok(hwnd) = clip_win::win_frame::hwnd_of(window) else {
                    return;
                };
                // 隐藏的 HWND 不保证收到系统绘制消息，主动请求一帧。
                use windows::Win32::{
                    Foundation::{LPARAM, WPARAM},
                    UI::WindowsAndMessaging::{PostMessageW, WM_PAINT},
                };
                if let Err(err) = unsafe { PostMessageW(Some(hwnd), WM_PAINT, WPARAM(0), LPARAM(0)) } {
                    eprintln!("请求迁移窗口首帧失败：{err}");
                    return;
                }
                window.on_next_frame(move |_window, cx| {
                    // GPUI 在此回调之后提交画面；下一轮 UI 任务再显示 HWND。
                    cx.spawn(async move |cx| {
                        let _ = handle.update(cx, |_root, window, _cx| {
                            let _ = clip_win::win_frame::show_window(window);
                            window.activate_window();
                        });
                    })
                    .detach();
                });
            });
        }
        Err(err) => eprintln!("打开迁移窗口失败：{err}"),
    }
}

/// 取当前主题调色板（跟随设置里的强调色）。
fn palette(cx: &App) -> Palette {
    let state = app_state::read(cx);
    theme::palette_with_accent(state.theme, &state.settings.accent)
}

/// 胶囊按钮：`primary` 实底、`ghost` 灰底、`danger` 描边。
fn pill(
    id: &str,
    label: &str,
    kind: PillKind,
    palette: Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    let (bg, text, border) = match kind {
        PillKind::Primary => (palette.accent, rgb(0xFFFFFF), palette.accent),
        PillKind::Ghost => (theme::with_alpha(palette.ink_soft, 26), palette.ink, rgba(0x00000000)),
        PillKind::Danger => (rgba(0x00000000), palette.accent, palette.accent),
    };
    div()
        .id(ElementId::Name(id.into()))
        .h(px(28.))
        .px(px(14.))
        .flex()
        .items_center()
        .bg(bg)
        .text_color(text)
        .text_size(px(12.5))
        .border_1()
        .border_color(border)
        .rounded(rs(14.))
        .cursor_pointer()
        .hover(move |style| match kind {
            PillKind::Primary => style.opacity(0.9),
            _ => style.bg(theme::with_alpha(palette.ink_soft, 36)),
        })
        .on_click(move |event, window, cx| on_click(event, window, cx))
        .child(label.to_string())
}

/// 交通灯圆点里的图形：鼠标移进红点才显出来。
///
/// 用视图状态而不是 `group_hover`：后者在这扇透明弹窗里实测不触发（图形恒为透明）。
fn dot_glyph(glyph: &'static str, ink: u32, visible: bool) -> Div {
    div()
        .text_size(px(9.))
        .text_color(rgb(ink))
        .opacity(if visible { 1.0 } else { 0.0 })
        .child(glyph)
}

/// 胶囊按钮的三种外观。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PillKind {
    /// 强调色实底（主操作）。
    Primary,
    /// 灰底（次要操作）。
    Ghost,
    /// 描边强调色（危险操作）。
    Danger,
}

/// 冲突策略选择器：三个胶囊，选中实底。
fn tr(key: &'static str) -> &'static str {
    ui_kit::i18n::t(ui_kit::i18n::Lang::Zh, key)
}

fn conflict_picker(
    current: Conflict,
    palette: Palette,
    on_pick: impl Fn(&Conflict, &mut Window, &mut App) + 'static,
) -> Div {
    let on_pick = std::rc::Rc::new(on_pick);
    let mut row = div().flex().items_center().gap_2();
    for (value, label) in [
        (Conflict::Overwrite, tr("overlay.migrate.overwrite")),
        (Conflict::Skip, tr("overlay.migrate.skip")),
        (Conflict::Merge, tr("overlay.migrate.merge")),
    ] {
        let selected = value == current;
        let pick = on_pick.clone();
        row = row.child(pill(
            &format!("conflict-{label}"),
            label,
            if selected { PillKind::Primary } else { PillKind::Ghost },
            palette,
            move |_, window, cx| pick(&value, window, cx),
        ));
    }
    row
}

/// 一张纸卡：标题 + 正文若干行。
fn paper_card(palette: Palette, title: &str, lines: Vec<String>) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .gap_1()
        .p(px(12.))
        .bg(palette.card)
        .rounded_tl(rs(10.))
        .rounded_tr(rs(10.))
        .rounded_bl(rs(10.))
        .rounded_br(rs(10.))
        .border_1()
        .border_color(theme::with_alpha(palette.ink_soft, 40))
        .child(div().text_size(px(12.5)).child(title.to_string()));
    for line in lines {
        card = card.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(line),
        );
    }
    card
}

impl Render for MigrationView {
    /// 渲染提示内容、冲突策略与操作按钮。
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);

        // 旧目录卡：找到就说规模，没找到就说没找到。
        let old_lines = match &self.preview {
            Some(preview) => vec![
                tr("overlay.migrate.directory_path").replace("{path}", &preview.data_dir.display().to_string()),
                tr("overlay.migrate.directory_summary")
                    .replace("{cards}", &preview.clips.to_string())
                    .replace("{images}", &preview.images.to_string())
                    .replace("{settings}", if preview.settings { tr("overlay.migrate.settings_present") } else { tr("overlay.migrate.settings_absent") }),
            ],
            None => vec![tr("overlay.migrate.old_directory_missing").to_string()],
        };
        // 上一代 data.json 卡：用户选过就以选的为准。
        let (json_title, json_lines) = match &self.picked {
            Some(picked) => (
                tr("overlay.migrate.json_selected"),
                vec![
                    tr("overlay.migrate.file_path").replace("{path}", &picked.path.display().to_string()),
                    tr("overlay.migrate.file_summary")
                        .replace("{cards}", &picked.clips.to_string())
                        .replace("{images}", &picked.images.to_string()),
                    tr("overlay.migrate.backup_note").to_string(),
                ],
            ),
            None => match &self.legacy {
                Some(legacy) => (
                    tr("overlay.migrate.json_found"),
                    vec![
                        tr("overlay.migrate.file_path").replace("{path}", &legacy.path.display().to_string()),
                        tr("overlay.migrate.file_summary")
                            .replace("{cards}", &legacy.clips.to_string())
                            .replace("{images}", &legacy.images.to_string()),
                        tr("overlay.migrate.backup_note").to_string(),
                    ],
                ),
                None => (
                    tr("overlay.migrate.json_title"),
                    vec![tr("overlay.migrate.json_missing").to_string()],
                ),
            },
        };
        let new_dir = clip_store::paths::data_dir().display().to_string();

        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(paper_card(palette, tr("overlay.migrate.old_directory_title"), old_lines))
            .child(paper_card(palette, json_title, json_lines))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill("pick-json", tr("overlay.migrate.choose_file"), PillKind::Ghost, palette, cx.listener(
                        |this, _, _, cx| this.pick_file(cx),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(11.))
                            .text_color(palette.ink_soft)
                            .child(tr("overlay.migrate.target_directory").replace("{path}", &new_dir)),
                    ),
            );

        if !self.finished {
            body = body
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette.ink)
                        .child(tr("overlay.migrate.conflict_note")),
                )
                .child(conflict_picker(self.conflict, palette, cx.listener(
                    |this, value, _window, cx| {
                        this.conflict = *value;
                        cx.notify();
                    },
                )))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(palette.ink_soft)
                        .child(match self.conflict {
                            Conflict::Overwrite => tr("overlay.migrate.overwrite_hint"),
                            Conflict::Skip => tr("overlay.migrate.skip_hint"),
                            Conflict::Merge => tr("overlay.migrate.merge_hint"),
                        }),
                );
        }

        if let Some(status) = &self.status {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(if self.status_ok { palette.accent } else { palette.ink })
                    .child(status.clone()),
            );
        }

        // 底部按钮：完成后只留「关闭」，否则导入 / 暂不 / 不再提示。
        let mut actions = div().flex().items_center().justify_end().gap_2();
        if self.finished {
            actions = actions.child(pill("migrate-close", tr("overlay.migrate.close"), PillKind::Primary, palette, |_, window, _| {
                window.remove_window();
            }));
        } else {
            actions = actions
                .child(pill("migrate-never", tr("overlay.migrate.never_remind"), PillKind::Danger, palette, |_, window, _| {
                    migrate::mark_skipped();
                    window.remove_window();
                }))
                .child(pill("migrate-later", tr("overlay.migrate.later"), PillKind::Ghost, palette, |_, window, _| {
                    window.remove_window();
                }))
                .child(pill("migrate-import", tr("overlay.migrate.import"), PillKind::Primary, palette, cx.listener(
                    |this, _, _window, cx| this.run_import(cx),
                )));
        }

        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Name("migrate-close-dot".into()))
                    .w(px(12.))
                    .h(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(0xFF5F57))
                    .rounded(rs(6.))
                    .group("migrate-close")
                    .child(dot_glyph("✕", 0x4C0000, self.close_hover))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0xFF4A41)))
                    .active(|style| style.opacity(0.7))
                    .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                        if this.close_hover != *hovered {
                            this.close_hover = *hovered;
                            cx.notify();
                        }
                    }))
                    // 标题栏上的拖动监听会把按下吃掉（一按下就进系统移动循环），
                    // 红点必须自己先截住按下，否则 click 永远不会到。
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(div().text_size(px(15.)).child(tr("overlay.migrate.title")))
            // 空白处按住可拖动窗口（自绘标题栏没有系统拖拽）。
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                let _ = clip_win::win_frame::begin_window_drag(window);
            });

        // 面板铺满窗口（和设置窗同一口径）：外面不再留一圈透明边，避免看起来被一个透明框套住。
        div()
            .size_full()
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p(px(18.))
                    .bg(palette.panel)
                    .rounded_tl(rs(14.))
                    .rounded_tr(rs(14.))
                    .rounded_bl(rs(14.))
                    .rounded_br(rs(14.))
                    .overflow_hidden()
                    .child(title)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.ink_soft)
                            .child(tr("overlay.migrate.introduction")),
                    )
                    .child(body)
                    .child(div().flex_1())
                    .child(actions),
            )
    }
}

impl MigrationView {
    /// 弹系统文件选择器挑一份旧 data.json。
    fn pick_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("overlay.migrate.file_prompt").into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) | Err(_) | Ok(Err(_)) => None,
            };
            let preview = picked.as_deref().and_then(migrate::legacy_json::preview_of);
            let _ = this.update(cx, |view, cx| {
                match preview {
                    Some(preview) => {
                        view.picked = Some(preview);
                        view.status = None;
                    }
                    None => {
                        if picked.is_some() {
                            view.status = Some(tr("overlay.migrate.unreadable_json").to_string());
                            view.status_ok = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 执行导入并把结果写回界面。
    fn run_import(&mut self, cx: &mut Context<Self>) {
        let file = self.picked.as_ref().map(|picked| picked.path.clone());
        match migrate::import(self.conflict, file, || {
            clip_win::timefmt::day_and_time(clip_store::db::now_ms())
        }) {
            Ok(report) => {
                // 导入后立刻重载内存列表并广播设置，绳子窗口 300ms 内自动刷新。
                clip_store::history::reload_from_disk();
                let (settings, warning) = clip_store::settings::load_settings();
                if let Some(warning) = warning {
                    eprintln!("导入后读取设置警告：{warning}");
                }
                (self.install_settings)(cx, settings);
                migrate::mark_skipped();
                self.status = Some(
                    tr("overlay.migrate.completed")
                        .replace("{added}", &report.items_added.to_string())
                        .replace("{skipped}", &report.items_skipped.to_string())
                        .replace("{images}", &report.images_copied.to_string())
                        .replace("{settings}", if report.settings_written { tr("overlay.migrate.settings_updated") } else { "" }),
                );
                self.status_ok = true;
                self.finished = true;
                crate::notify::notice(crate::notify::Class::Status, "app.notify.imported", "");
            }
            Err(err) => {
                self.status = Some(tr("overlay.migrate.failed_with_detail").replace("{detail}", &err.to_string()));
                self.status_ok = false;
                crate::notify::notice(crate::notify::Class::Error, "app.notify.import_error", "");
            }
        }
        cx.notify();
    }
}
