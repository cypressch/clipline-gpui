//! 旧数据迁移提示窗口（P-05）：导入 / 暂不 / 以后不再提示。
//!
//! 新目录已有数据时额外提供「覆盖 / 跳过 / 合并」三选一，默认合并（最不容易丢数据）。
//! 旧目录只读，导入只往新目录写。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;

use crate::migrate::{self, Conflict};

/// 迁移提示窗口的根视图。
pub struct MigrationView {
    /// 当前选中的冲突策略。
    conflict: Conflict,
    /// 操作结果提示。
    status: Option<String>,
    /// 是否已经导入完成。
    finished: bool,
    /// 旧数据规模预览（窗口打开时算一次即可）。
    preview: Option<migrate::Preview>,
    /// 上一代 data.json 的规模（JSON 时代的卡片）。
    legacy: Option<migrate::legacy_json::Preview>,
}

impl MigrationView {
    /// 创建视图，默认选择「合并」并统计旧数据规模。
    fn new() -> Self {
        Self {
            conflict: Conflict::Merge,
            status: None,
            finished: false,
            preview: migrate::preview(),
            legacy: migrate::legacy_json::preview(),
        }
    }
}

/// 打开迁移提示窗口。
pub fn open(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            // 同样避开顶部的绳子窗口，保证标题栏和按钮都能点到。
            origin: point(px(420.), px(300.)),
            // 加上「上一代 data.json」两行之后 440 会裁掉底部按钮，放到 540。
            size: size(px(600.), px(540.)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("ClipLine 数据迁移".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_resizable: false,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };
    let result = cx.open_window(options, |window, cx| {
        let view = cx.new(|_| MigrationView::new());
        cx.new(|cx| base::Root::new(view, window, cx))
    });
    match result {
        Ok(handle) => {
            // 绳子窗口是置顶的，提示框也提到置顶，避免被压住。
            let _ = handle.update(cx, |_root, window, _cx| crate::platform::win_frame::set_topmost(window));
        }
        Err(err) => eprintln!("打开迁移窗口失败：{err}"),
    }
}

/// 一个分段按钮组：选中的策略高亮。
fn conflict_picker(
    current: Conflict,
    on_pick: impl Fn(&Conflict, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_pick = std::rc::Rc::new(on_pick);
    let mut row = div().flex().gap_2();
    for (value, label) in [
        (Conflict::Overwrite, "覆盖"),
        (Conflict::Skip, "跳过"),
        (Conflict::Merge, "合并"),
    ] {
        let mut button = Button::new(format!("conflict-{label}")).label(label);
        if value == current {
            button = button.primary();
        }
        let pick = on_pick.clone();
        row = row.child(button.on_click(move |_, window, cx| {
            pick(&value, window, cx);
        }));
    }
    row
}

impl Render for MigrationView {
    /// 渲染提示内容、冲突策略与三个操作按钮。
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (old_path, clips, images, has_settings) = match &self.preview {
            Some(preview) => (
                preview.data_dir.display().to_string(),
                preview.clips,
                preview.images,
                preview.settings,
            ),
            None => ("（未找到旧版数据）".to_string(), 0, 0, false),
        };
        let new_path = crate::storage::data_dir().display().to_string();

        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .bg(rgb(0xfafafa))
            .child(div().text_lg().child("发现旧版 ClipLine 数据"))
            .child(
                div()
                    .text_sm()
                    .child("可以把旧目录的数据导入到新目录；旧目录只读，不会被修改。"),
            )
            .child(div().text_xs().child(format!("旧数据目录：{old_path}")))
            .child(div().text_xs().child(format!(
                "旧卡片 {clips} 条 · 图片 {images} 张 · 旧设置{}",
                if has_settings { "有" } else { "无" }
            )))
            .child(div().text_xs().child(format!("新目录：{new_path}")));

        // 上一代 data.json（JSON 存储时代）也要一起搬进 SQLite。
        let legacy_line = match &self.legacy {
            Some(legacy) => format!(
                "上一代 data.json：{} 条卡片 · 图片 {} 张 · 来源 {}",
                legacy.clips,
                legacy.images,
                legacy.path.display()
            ),
            None => "没有找到上一代 data.json（新装或已迁移过）".to_string(),
        };
        let mut content = content.child(div().text_xs().child(legacy_line));
        content = content.child(div().text_xs().child(
            "导入后旧 data.json 会改名为 .bak-时间戳 留底，可随时退回；旧目录只读不改。",
        ));

        // 新目录已有数据时才需要选冲突策略。
        if !self.finished {
            content = content
                .child(div().text_sm().child("导入冲突的处理方式（无冲突时不影响结果）："))
                .child(conflict_picker(self.conflict, cx.listener(|this, value, _window, cx| {
                    this.conflict = *value;
                    cx.notify();
                })))
                .child(div().text_xs().child(self.conflict.hint()));
        }

        if let Some(status) = &self.status {
            content = content.child(div().text_sm().child(status.clone()));
        }

        let mut actions = div().flex().gap_2();
        if self.finished {
            actions = actions.child(Button::new("migrate-close").label("关闭").primary().on_click(
                cx.listener(|_this, _, window, _cx| {
                    window.remove_window();
                }),
            ));
        } else {
            actions = actions.child(
                Button::new("migrate-import")
                    .label("导入")
                    .primary()
                    .on_click(cx.listener(|this, _, _window, cx| {
                        match migrate::import(this.conflict) {
                            Ok(report) => {
                                // 导入后立刻重载内存列表并广播设置，绳子窗口 300ms 内自动刷新。
                                crate::clipboard::reload_from_disk();
                                let (settings, warning) = crate::storage::load_settings();
                                if let Some(warning) = warning {
                                    eprintln!("导入后读取设置警告：{warning}");
                                }
                                crate::shell::app_state::install(cx, settings);
                                migrate::mark_skipped();
                                this.status = Some(format!(
                                    "导入完成：卡片 {} 条，跳过 {} 条，图片 {} 张{}。",
                                    report.items_added,
                                    report.items_skipped,
                                    report.images_copied,
                                    if report.settings_written { "，设置已更新" } else { "" }
                                ));
                                this.finished = true;
                            }
                            Err(err) => {
                                this.status = Some(format!("导入失败：{err}"));
                            }
                        }
                        cx.notify();
                    })),
            );
            actions = actions.child(Button::new("migrate-later").label("暂不").on_click(
                cx.listener(|_this, _, window, _cx| {
                    window.remove_window();
                }),
            ));
            actions = actions.child(Button::new("migrate-never").label("以后不再提示").on_click(
                cx.listener(|_this, _, window, _cx| {
                    migrate::mark_skipped();
                    window.remove_window();
                }),
            ));
        }
        content = content.child(actions);
        content
    }
}
