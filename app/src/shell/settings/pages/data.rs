//! 数据管理页：概览、历史保留、旧版数据、数据操作、数据位置。
//!
//! 这一页是唯一会删数据的地方，拆成三段节奏：
//! 1. 概览只读，打开页面时在后台算一次；
//! 2. 保留规则改完不立刻删，要再点一次「立即清理」并二次确认；
//! 3. 清空与重置都是两级上膛（点→确认→再确认），重置不留备份、不可回退。

use crate::shell::theme::rs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;

use clip_core::model::Kind;
use crate::migrate;
use crate::shell::app_state;
use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::{
    button, button_danger, button_danger_armed, button_ghost, row_desc, segmented, settings_row,
    switch,
};
use crate::shell::theme::{self, Palette};
use clip_store::maintenance;
use clip_store::maintenance::Scan;
use clip_store::maintenance::Stats;
use clip_store::settings::Settings;
use clip_store::db;

/// 危险动作的上膛状态：同一次点击只对同一种动作有效。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Armed {
    /// 按新保留规则清一次。
    Prune,
    /// 清空全部历史。
    Wipe,
    /// 重置第一级确认。
    ResetFirst,
    /// 重置第二级确认（点了就真重置）。
    ResetSecond,
    FileCleanupFirst,
    FileCleanupSecond,
}

impl Armed {
    /// 上膛后多久自动回落（秒）。
    fn hold_secs(self) -> u64 {
        match self {
            Armed::ResetSecond | Armed::FileCleanupSecond => 10,
            _ => 6,
        }
    }
}

/// 概览里一行分布。
pub(crate) struct Tally {
    /// 左侧名字。
    label: String,
    /// 条数。
    count: usize,
    /// 是否灰显（「未分类」「其它」「等待回收」这类补充行）。
    muted: bool,
}

/// 数据管理页的全部界面状态。
#[derive(Default)]
pub(crate) struct DataPage {
    /// 最近一次概览统计。
    stats: Option<Stats>,
    /// 是否正在算。
    counting: bool,
    /// 是否刚更新过（显示「刚刚更新」）。
    updated: bool,
    /// 最近一次扫描结果。
    scan: Option<Scan>,
    /// 是否正在扫。
    scanning: bool,
    /// 清理失效文件的回话。
    sweep_note: Option<String>,
    file_cleanup: Option<crate::storage::sync_maintenance::FileCleanup>,
    file_cleanup_busy: bool,
    file_cleanup_note: Option<String>,
    /// 保留规则的回话。
    prune_note: Option<String>,
    /// 清空 / 重置 / 迁移的回话。
    action_note: Option<String>,
    /// 当前上膛的动作与时间。
    armed: Option<(Armed, Instant)>,
    /// 旧版（Tauri）数据预览。
    legacy: Option<migrate::Preview>,
    /// 上一代 data.json 预览（自动找到的那份）。
    legacy_json: Option<migrate::legacy_json::Preview>,
    /// 旧版数据段的回话。
    legacy_note: Option<String>,
    /// 待确认的迁移目标目录。
    move_target: Option<PathBuf>,
    /// 是否正在复制。
    moving: bool,
    /// 已复制到哪、多大。
    move_note: Option<String>,
}

impl SettingsView {
    /// 数据管理页正文。
    pub(crate) fn page_data(
        &mut self,
        content: Div,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        // 第一次进这一页才统计（打开页面算一次，之后靠刷新按钮）。
        if self.data.stats.is_none() && !self.data.counting {
            self.start_stats(cx);
        }
        if self.data.legacy.is_none() && self.data.legacy_json.is_none() {
            self.refresh_legacy(cx);
        }
        let mut content = content.child(self.overview_section(lang, palette, cx));

        content = content
            .child(self.retention_section(settings, lang, palette, cx))
            .child(self.legacy_section(settings, lang, palette, cx))
            .child(self.actions_section(lang, palette, cx))
            .child(self.location_section(lang, palette, cx));
        content
    }

    /// 在后台算一遍概览，算完回填并重绘。
    fn start_stats(&mut self, cx: &mut Context<Self>) {
        if self.data.counting {
            return;
        }
        eprintln!("数据管理：开始统计概览");
        self.data.counting = true;
        self.data.updated = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let stats = cx
                .background_executor()
                .spawn(async { maintenance::collect() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.data.stats = Some(stats);
                view.data.counting = false;
                view.data.updated = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// 重新检测旧版数据（Tauri 目录 + 上一代 data.json）。
    fn refresh_legacy(&mut self, cx: &mut Context<Self>) {
        self.data.legacy = migrate::preview();
        self.data.legacy_json = migrate::legacy_json::preview();
        cx.notify();
    }

    /// 上膛：后续点击只有在同一种动作、有效期内才算确认。
    fn arm(&mut self, armed: Armed, cx: &mut Context<Self>) {
        eprintln!("数据管理：上膛 {armed:?}");
        self.data.armed = Some((armed, Instant::now()));
        cx.notify();
        let hold = armed.hold_secs();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(hold))
                .await;
            let _ = this.update(cx, |view, cx| {
                let stale = view
                    .data
                    .armed
                    .is_some_and(|(kind, at)| kind == armed && at.elapsed().as_secs() >= hold);
                if stale {
                    view.data.armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 当前某个动作是否处于「已上膛」。
    fn is_armed(&self, armed: Armed) -> bool {
        self.data
            .armed
            .is_some_and(|(kind, at)| kind == armed && at.elapsed().as_secs() < armed.hold_secs())
    }

    /// 概览段：六块卡片，两块一行。
    fn overview_section(
        &self,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut section = section_head(
            i18n::t(lang, "data_overview"),
            i18n::t(lang, "data_overview_desc"),
            palette,
        );
        if self.data.updated {
            section = section.child(note_line(i18n::t(lang, "data_just_now"), palette, true));
        }
        let refresh = if self.data.counting {
            button_ghost(
                "stats-refresh",
                i18n::t(lang, "data_counting"),
                palette,
                |_, _, _| {},
            )
        } else {
            button_ghost(
                "stats-refresh",
                i18n::t(lang, "data_refresh"),
                palette,
                cx.listener(|this, _, _, cx| this.start_stats(cx)),
            )
        };
        section = section.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().flex_1())
                .child(refresh),
        );
        let Some(stats) = self.data.stats.as_ref() else {
            return section.child(card(
                palette,
                div()
                    .text_size(px(12.))
                    .text_color(palette.ink_soft)
                    .child(i18n::t(lang, "data_counting")),
            ));
        };
        // 第一行：条目构成 + 类型分布。
        section = section.child(
            div()
                .flex()
                .gap_3()
                .child(card(palette, breakdown_block(stats, lang, palette)))
                .child(card(palette, kind_block(stats, lang, palette))),
        );
        // 第二行：存储空间（整行宽）。
        section = section.child(card(palette, storage_block(stats, lang, palette)));
        // 第三行：来源 + 分类。
        section = section.child(
            div()
                .flex()
                .gap_3()
                .child(card(palette, source_block(stats, lang, palette)))
                .child(card(palette, category_block(stats, lang, palette))),
        );
        // 第四行：内存占用（整行宽，硬指标 50MB）。
        section = section.child(card(palette, memory_block(stats, lang, palette)));
        section
    }

    /// 历史保留段：两条规则 + 「立即清理」二次确认。
    fn retention_section(
        &mut self,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let unlimited = i18n::t(lang, "retention_unlimited").to_string();
        let day = |days: u32| match lang {
            Lang::Zh => format!("{days} 天"),
            Lang::En => format!("{days}d"),
        };
        let time_options = vec![
            ("7".to_string(), day(7)),
            ("14".to_string(), day(14)),
            ("30".to_string(), day(30)),
            ("90".to_string(), day(90)),
            ("180".to_string(), day(180)),
            ("0".to_string(), unlimited.clone()),
        ];
        let time_select = segmented(
            "retention-time",
            time_options,
            settings.retention_days.to_string(),
            |value, _window, cx| {
                let days = value.parse::<u32>().unwrap_or(30);
                let updated = app_state::set_clip_prefs(cx, Some(days), None);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存保留天数失败：{err}");
                }
            },
        );
        let limit_options = vec![
            ("100".to_string(), "100".to_string()),
            ("500".to_string(), "500".to_string()),
            ("1000".to_string(), "1000".to_string()),
            ("5000".to_string(), "5000".to_string()),
            ("0".to_string(), unlimited),
        ];
        let limit_current = settings.max_items.to_string();
        let limit_select = segmented(
            "retention-limit",
            limit_options,
            limit_current.clone(),
            |value, _window, cx| {
                let limit = value.parse::<u32>().unwrap_or(0);
                let updated = app_state::update(cx, move |list| list.max_items = limit);
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存保留上限失败：{err}");
                }
            },
        );
        // 不在预设里的旧值（比如以前手存的 2 万条）就明说，不让用户以为没选中是坏了。
        let preset = ["100", "500", "1000", "5000", "0"];
        let mut limit_desc = i18n::t(lang, "retention_limit_desc").to_string();
        if !preset.contains(&limit_current.as_str()) {
            limit_desc.push(' ');
            limit_desc.push_str(&i18n::t(lang, "retention_custom").replace("{n}", &limit_current));
        }
        let armed = self.is_armed(Armed::Prune);
        let mut control = div().flex().flex_wrap().items_center().gap_1();
        if armed {
            control = control
                .child(button_danger_armed(
                    "prune-go",
                    i18n::t(lang, "prune_confirm"),
                    palette,
                    cx.listener(|this, _, _window, cx| {
                        this.data.armed = None;
                        this.data.prune_note = Some(this.run_prune(cx));
                    }),
                ))
                .child(button_ghost(
                    "prune-cancel",
                    i18n::t(lang, "prune_never"),
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.data.armed = None;
                        cx.notify();
                    }),
                ));
        } else {
            control = control.child(button_danger(
                "prune-arm",
                i18n::t(lang, "prune_now"),
                palette,
                cx.listener(|this, _, _, cx| this.arm(Armed::Prune, cx)),
            ));
        }
        let mut section = section_head(
            i18n::t(lang, "retention_sec"),
            i18n::t(lang, "retention_note"),
            palette,
        )
        .child(row_desc(
            i18n::t(lang, "retention_time"),
            i18n::t(lang, "retention_time_desc"),
            time_select,
        ))
        .child(row_desc(
            i18n::t(lang, "retention_limit"),
            limit_desc,
            limit_select,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .pt(px(2.))
                .child(control),
        );
        if let Some(note) = &self.data.prune_note {
            section = section.child(note_line(note, palette, true));
        }
        section
    }

    /// 按当前设置真删一次，返回给界面的一句话。
    fn run_prune(&mut self, cx: &mut Context<Self>) -> String {
        let settings = app_state::read(cx).settings.clone();
        let lang = i18n::resolve(&settings.lang);
        let mut removed = db::with(|db| db.prune(settings.retention_days)).unwrap_or_default();
        if let Some(limit) = settings.max_items() {
            removed.extend(db::with(|db| db.trim(limit)).unwrap_or_default());
        }
        if !removed.is_empty() {
            crate::clipboard::remove_items(&removed);
        }
        // 删完重算概览，让上面的数字跟着掉。
        self.data.stats = None;
        self.start_stats(cx);
        if removed.is_empty() {
            i18n::t(lang, "prune_none").to_string()
        } else {
            i18n::t(lang, "prune_done").replace("{n}", &removed.len().to_string())
        }
    }

    /// 旧版数据段：迁移状态 + 启动检测开关（选文件的活交给迁移窗）。
    fn legacy_section(
        &mut self,
        settings: &Settings,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 有旧目录就说旧目录，没有再说自动找到的 data.json。
        let mut desc = match &self.data.legacy {
            Some(preview) => i18n::t(lang, "legacy_found")
                .replace("{path}", &preview.data_dir.display().to_string())
                .replace("{items}", &preview.clips.to_string())
                .replace("{images}", &preview.images.to_string()),
            None => match &self.data.legacy_json {
                Some(json) => i18n::t(lang, "legacy_picked")
                    .replace("{path}", &json.path.display().to_string())
                    .replace("{items}", &json.clips.to_string())
                    .replace("{images}", &json.images.to_string()),
                None => i18n::t(lang, "legacy_none").to_string(),
            },
        };
        let has_source = self.data.legacy.is_some() || self.data.legacy_json.is_some();
        if !has_source {
            desc.push(' ');
            desc.push_str(i18n::t(lang, "legacy_pick_hint"));
        }
        let rescan = button_ghost(
            "legacy-rescan",
            i18n::t(lang, "legacy_rescan"),
            palette,
            cx.listener(|this, _, _, cx| {
                this.data.legacy = None;
                this.data.legacy_json = None;
                this.refresh_legacy(cx);
            }),
        );
        let import = button(
            "legacy-import",
            i18n::t(lang, "legacy_import"),
            palette,
            cx.listener(|_this, _, _, cx| {
                migrate::view::open(cx);
            }),
        );
        let controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(rescan)
            .child(import);
        let auto = settings.detect_legacy;
        let auto_switch = switch("detect-legacy", auto, palette, move |_, _window, cx| {
            let updated = app_state::update(cx, move |list| list.detect_legacy = !auto);
            if let Err(err) = clip_store::settings::save_settings(&updated) {
                eprintln!("保存旧版检测开关失败：{err}");
            }
        });
        let mut section = section_head(
            i18n::t(lang, "legacy_sec"),
            i18n::t(lang, "legacy_note"),
            palette,
        )
        .child(row_desc(i18n::t(lang, "legacy_row"), desc, controls))
        .child(row_desc(
            i18n::t(lang, "legacy_auto"),
            i18n::t(lang, "legacy_auto_desc"),
            auto_switch,
        ));
        if let Some(note) = &self.data.legacy_note {
            section = section.child(note_line(note, palette, true));
        }
        section
    }

    fn run_file_cleanup(&mut self, execute: bool, lang: Lang, cx: &mut Context<Self>) {
        if self.data.file_cleanup_busy || (execute && !self.is_armed(Armed::FileCleanupSecond)) {
            return;
        }
        let expected = self.data.file_cleanup.take();
        self.data.armed = None;
        self.data.file_cleanup_busy = true;
        self.data.file_cleanup_note = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if execute {
                        let plan = expected.ok_or(crate::storage::sync_maintenance::FileCleanupError::Changed)?;
                        crate::storage::sync_maintenance::clean_file_cards(plan).map(Err)
                    } else {
                        crate::storage::sync_maintenance::scan_file_cleanup().map(Ok)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.data.file_cleanup_busy = false;
                view.data.file_cleanup_note = match outcome {
                    Ok(Ok(plan)) => {
                        view.data.file_cleanup = Some(plan);
                        None
                    }
                    Ok(Err((cards, bytes, incomplete))) => {
                        view.data.scan = None;
                        view.data.stats = None;
                        view.start_stats(cx);
                        let result = i18n::t(lang, "file_cleanup_done")
                            .replace("{cards}", &cards.to_string())
                            .replace("{bytes}", &maintenance::human_bytes(bytes));
                        Some(if incomplete {
                            format!("{result} · {}", i18n::t(lang, "file_cleanup_partial"))
                        } else {
                            result
                        })
                    }
                    Err(err) => Some(
                        i18n::t(
                            lang,
                            match err {
                                crate::storage::sync_maintenance::FileCleanupError::Busy => "file_cleanup_busy_sync",
                                crate::storage::sync_maintenance::FileCleanupError::Changed => "file_cleanup_changed",
                                crate::storage::sync_maintenance::FileCleanupError::Database => "file_cleanup_db_error",
                            },
                        )
                        .to_string(),
                    ),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn file_cleanup_row(&self, lang: Lang, palette: Palette, cx: &mut Context<Self>) -> Div {
        let tr = |key| i18n::t(lang, key);
        let mut detail = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(desc_line(tr("file_cleanup_desc"), palette));
        let mut control = div().flex().items_center().gap_1();
        if self.data.file_cleanup_busy {
            detail = detail.child(note_line(tr("file_cleanup_working"), palette, true));
        } else if let Some(plan) = &self.data.file_cleanup {
            let (cards, snapshots, objects, bytes) = plan.counts();
            let found = tr("file_cleanup_found")
                .replace("{cards}", &cards.to_string())
                .replace("{snapshots}", &snapshots.to_string())
                .replace("{objects}", &objects.to_string())
                .replace("{bytes}", &maintenance::human_bytes(bytes));
            detail = detail.child(note_line(&found, palette, true));
            if cards != 0 || snapshots != 0 || objects != 0 {
                if self.is_armed(Armed::FileCleanupSecond) {
                    control = control.child(button_danger_armed(
                        "file-cleanup-go",
                        tr("file_cleanup_final"),
                        palette,
                        cx.listener(move |this, _, _, cx| this.run_file_cleanup(true, lang, cx)),
                    ));
                } else if self.is_armed(Armed::FileCleanupFirst) {
                    control = control.child(button_danger_armed(
                        "file-cleanup-next",
                        tr("file_cleanup_confirm"),
                        palette,
                        cx.listener(|this, _, _, cx| {
                            if this.is_armed(Armed::FileCleanupFirst) {
                                this.arm(Armed::FileCleanupSecond, cx);
                            }
                        }),
                    ));
                } else {
                    control = control.child(button_danger(
                        "file-cleanup-arm",
                        tr("file_cleanup"),
                        palette,
                        cx.listener(|this, _, _, cx| this.arm(Armed::FileCleanupFirst, cx)),
                    ));
                }
            }
            control = control.child(button_ghost(
                "file-cleanup-cancel",
                tr("prune_never"),
                palette,
                cx.listener(|this, _, _, cx| {
                    this.data.armed = None;
                    this.data.file_cleanup = None;
                    cx.notify();
                }),
            ));
        } else {
            control = control.child(button_ghost(
                "file-cleanup-scan",
                tr("sweep_scan"),
                palette,
                cx.listener(move |this, _, _, cx| this.run_file_cleanup(false, lang, cx)),
            ));
        }
        if let Some(note) = &self.data.file_cleanup_note {
            detail = detail.child(note_line(note, palette, true));
        }
        action_row(tr("file_cleanup"), detail, control, palette)
    }

    /// 数据操作段：清理失效文件、文件卡、清空历史、重置应用。
    fn actions_section(
        &self,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 5.1 清理失效文件：扫描 → 清理两步。
        let scan_control = if self.data.scanning {
            button_ghost(
                "sweep-scan",
                i18n::t(lang, "sweep_scanning"),
                palette,
                |_, _, _| {},
            )
        } else if self.data.scan.is_some() {
            button_danger_armed(
                "sweep-clean",
                i18n::t(lang, "sweep_clean"),
                palette,
                cx.listener(move |this, _, _, cx| {
                    let lang = i18n::resolve(&app_state::read(cx).settings.lang);
                    let cleaned = maintenance::clean();
                    crate::notify::count(crate::notify::Class::Status, "nt_cleaned", cleaned.cards);
                    crate::clipboard::reload_from_disk();
                    this.data.scan = None;
                    this.data.sweep_note = Some(
                        i18n::t(lang, "sweep_done")
                            .replace("{cards}", &cleaned.cards.to_string())
                            .replace("{rows}", &cleaned.rows.to_string())
                            .replace("{files}", &cleaned.files.to_string())
                            .replace("{bytes}", &maintenance::human_bytes(cleaned.freed)),
                    );
                    this.data.stats = None;
                    this.start_stats(cx);
                }),
            )
        } else {
            button_ghost(
                "sweep-scan",
                i18n::t(lang, "sweep_scan"),
                palette,
                cx.listener(|this, _, _, cx| this.start_scan(cx)),
            )
        };
        let mut sweep_block = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(desc_line(i18n::t(lang, "sweep_desc"), palette));
        if let Some(scan) = self.data.scan {
            let text = if scan.cards == 0 && scan.orphans == 0 && scan.stray_files == 0 {
                i18n::t(lang, "sweep_zero").to_string()
            } else {
                i18n::t(lang, "sweep_found")
                    .replace("{cards}", &scan.cards.to_string())
                    .replace("{orphans}", &scan.orphans.to_string())
                    .replace("{files}", &scan.stray_files.to_string())
                    .replace("{bytes}", &maintenance::human_bytes(scan.orphan_bytes))
            };
            sweep_block = sweep_block.child(note_line(&text, palette, true));
        } else if let Some(note) = &self.data.sweep_note {
            sweep_block = sweep_block.child(note_line(note, palette, true));
        }

        // 5.2 清空历史：上膛 → 确认。
        let wipe_control = if self.is_armed(Armed::Wipe) {
            let palette_keep = palette;
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(button_danger_armed(
                    "wipe-go",
                    i18n::t(lang, "wipe_confirm"),
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.data.armed = None;
                        let lang = i18n::resolve(&app_state::read(cx).settings.lang);
                        match crate::storage::sync_maintenance::wipe_history() {
                            Ok((items, freed)) => {
                                this.data.action_note = Some(
                                    i18n::t(lang, "wipe_done")
                                        .replace("{n}", &items.to_string())
                                        .replace("{bytes}", &maintenance::human_bytes(freed)),
                                );
                            }
                            Err(err) => {
                                this.data.action_note =
                                    Some(format!("{}：{err}", i18n::t(lang, "action_failed")));
                            }
                        }
                        this.data.scan = None;
                        this.data.stats = None;
                        this.start_stats(cx);
                    }),
                ))
                .child(button_ghost(
                    "wipe-cancel",
                    i18n::t(lang, "wipe_never"),
                    palette_keep,
                    cx.listener(|this, _, _, cx| {
                        this.data.armed = None;
                        cx.notify();
                    }),
                ))
        } else {
            div().child(button_danger(
                "wipe-arm",
                i18n::t(lang, "wipe"),
                palette,
                cx.listener(|this, _, _, cx| this.arm(Armed::Wipe, cx)),
            ))
        };

        // 5.3 重置：两级确认，不留备份。
        let reset_control = if self.is_armed(Armed::ResetSecond) {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(button_danger_armed(
                    "reset-go",
                    i18n::t(lang, "reset_final"),
                    palette,
                    cx.listener(|this, _, _window, cx| {
                        this.data.armed = None;
                        let lang = i18n::resolve(&app_state::read(cx).settings.lang);
                        match crate::storage::sync_maintenance::reset() {
                            Ok(()) => {
                                let defaults = clip_store::settings::Settings::default();
                                app_state::install(cx, defaults);
                                this.data.action_note =
                                    Some(i18n::t(lang, "reset_done").to_string());
                                this.data.scan = None;
                                this.data.stats = None;
                                this.start_stats(cx);
                            }
                            Err(err) => {
                                this.data.action_note =
                                    Some(format!("{}：{err}", i18n::t(lang, "action_failed")));
                            }
                        }
                        cx.notify();
                    }),
                ))
                .child(button_ghost(
                    "reset-cancel",
                    i18n::t(lang, "prune_never"),
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.data.armed = None;
                        cx.notify();
                    }),
                ))
        } else if self.is_armed(Armed::ResetFirst) {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(button_danger_armed(
                    "reset-step2",
                    i18n::t(lang, "reset_confirm"),
                    palette,
                    cx.listener(|this, _, _, cx| this.arm(Armed::ResetSecond, cx)),
                ))
                .child(button_ghost(
                    "reset-cancel",
                    i18n::t(lang, "prune_never"),
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.data.armed = None;
                        cx.notify();
                    }),
                ))
        } else {
            div().child(button_danger(
                "reset-arm",
                i18n::t(lang, "reset"),
                palette,
                cx.listener(|this, _, _, cx| this.arm(Armed::ResetFirst, cx)),
            ))
        };
        let mut section =
            section_head(i18n::t(lang, "ops_sec"), i18n::t(lang, "ops_note"), palette)
                .child(action_row(
                    i18n::t(lang, "sweep"),
                    sweep_block,
                    scan_control,
                    palette,
                ))
                .child(self.file_cleanup_row(lang, palette, cx))
                .child(action_row(
                    i18n::t(lang, "wipe"),
                    desc_line(i18n::t(lang, "wipe_desc"), palette),
                    wipe_control,
                    palette,
                ))
                .child(action_row(
                    i18n::t(lang, "reset"),
                    desc_line(i18n::t(lang, "reset_desc"), palette),
                    reset_control,
                    palette,
                ));
        if self.is_armed(Armed::ResetSecond) {
            section = section.child(note_line(i18n::t(lang, "reset_hint"), palette, false));
        }
        if let Some(note) = &self.data.action_note {
            section = section.child(note_line(note, palette, true));
        }
        section
    }

    /// 后台扫一遍失效文件与孤儿资源。
    fn start_scan(&mut self, cx: &mut Context<Self>) {
        self.data.scanning = true;
        self.data.sweep_note = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let scan = cx
                .background_executor()
                .spawn(async { maintenance::scan() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.data.scanning = false;
                view.data.scan = Some(scan);
                cx.notify();
            });
        })
        .detach();
    }

    /// 数据位置段：当前路径、打开文件夹、迁移到别的目录。
    fn location_section(
        &self,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let path = clip_store::paths::data_dir();
        let shown = path.display().to_string();
        let open = button_ghost(
            "open-data-dir",
            i18n::t(lang, "open_folder"),
            palette,
            cx.listener(|_, _, _, _cx| {
                if let Err(err) = crate::platform::shell_open::open_path(&clip_store::paths::data_dir()) {
                    eprintln!("打开数据目录失败：{err}");
                }
            }),
        );
        let mut controls = div().flex().flex_wrap().items_center().gap_2().child(open);
        if self.data.moving {
            controls = controls.child(button_ghost(
                "move-busy",
                i18n::t(lang, "move_running"),
                palette,
                |_, _, _| {},
            ));
        } else if let Some(target) = &self.data.move_target {
            let target = target.clone();
            controls = controls
                .child(button_danger_armed(
                    "move-go",
                    i18n::t(lang, "move_confirm"),
                    palette,
                    cx.listener(move |this, _, _window, cx| this.run_move(target.clone(), cx)),
                ))
                .child(button_ghost(
                    "move-cancel",
                    i18n::t(lang, "move_never"),
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.data.move_target = None;
                        cx.notify();
                    }),
                ));
        } else {
            controls = controls.child(button(
                "move-pick",
                i18n::t(lang, "move_dir"),
                palette,
                cx.listener(|this, _, _, cx| this.pick_move_target(cx)),
            ));
        }
        let mut section = section_head(
            i18n::t(lang, "location_sec"),
            i18n::t(lang, "location_note"),
            palette,
        )
        .child(
            settings_row(
                div()
                    .font_family("Cascadia Mono")
                    .text_size(px(11.5))
                    .text_color(palette.ink_soft)
                    .child(shown),
                controls,
            )
            .py_2(),
        );
        if let Some(target) = &self.data.move_target {
            section = section.child(note_line(
                &format!("{} {}", i18n::t(lang, "move_dir"), target.display()),
                palette,
                true,
            ));
        }
        if let Some(note) = &self.data.move_note {
            section = section.child(note_line(note, palette, true));
            if self.data.move_target.is_none() {
                section = section.child(div().flex().justify_end().child(button(
                    "restart-app",
                    i18n::t(lang, "restart_now"),
                    palette,
                    |_, _, _| {
                        if let Err(err) = crate::storage::sync_maintenance::restart_app() {
                            eprintln!("重启失败：{err}");
                        }
                    },
                )));
            }
        }
        section
    }

    /// 弹出目录选择器挑新数据目录。
    fn pick_move_target(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择新的数据目录".into()),
        });
        cx.spawn(async move |this, cx| {
            let picked = match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) | Err(_) | Ok(Err(_)) => None,
            };
            let _ = this.update(cx, |view, cx| {
                view.data.move_target = picked;
                view.data.move_note = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// 真搬数据目录：后台复制 → 写指针 → 提示重启。
    fn run_move(&mut self, target: PathBuf, cx: &mut Context<Self>) {
        self.data.moving = true;
        self.data.move_target = None;
        self.data.move_note = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { maintenance::migrate_dir(&target) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.data.moving = false;
                let lang = i18n::resolve(&app_state::read(cx).settings.lang);
                view.data.move_note = Some(match result {
                    Ok(bytes) => i18n::t(lang, "move_done")
                        .replace("{path}", &clip_store::paths::data_dir().display().to_string())
                        .replace("{bytes}", &maintenance::human_bytes(bytes)),
                    Err(err) => format!("{}：{err}", i18n::t(lang, "action_failed")),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

/// 段落标题 + 说明。
fn section_head(title: &str, note: &str, palette: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .mt(px(6.))
        .child(div().text_sm().child(title.to_string()))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(note.to_string()),
        )
}

/// 概览卡片外壳：纸底 + 圆角 + 内边距，两张一行时各自撑一半。
fn card(palette: Palette, body: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap_2()
        .p(px(12.))
        .bg(palette.card)
        .rounded_tl(rs(10.))
        .rounded_tr(rs(10.))
        .rounded_bl(rs(10.))
        .rounded_br(rs(10.))
        .border_1()
        .border_color(theme::with_alpha(palette.ink_soft, 40))
        .child(body)
}

/// 卡片标题行：左边标题，右边合计。
fn card_title(title: &str, total: String, palette: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(div().text_size(px(12.5)).child(title.to_string()))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(total),
        )
}

/// 一行分布：名字 + 数字 + 4px 横条（条宽按占比，最短 3px 保证 1 条也能看见）。
fn tally_row(item: Tally, total: usize, palette: Palette) -> Div {
    const BAR: f32 = 120.0;
    let frac = if total == 0 {
        0.0
    } else {
        (item.count as f32 / total as f32).clamp(0.0, 1.0)
    };
    let fill = (BAR * frac).max(if item.count == 0 { 0.0 } else { 3.0 });
    let color = if item.muted {
        palette.ink_soft
    } else {
        palette.accent
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(11.5))
                .text_color(if item.muted {
                    palette.ink_soft
                } else {
                    palette.ink
                })
                .child(item.label),
        )
        .child(
            div()
                .w(px(40.))
                .text_size(px(11.5))
                .text_color(if item.muted {
                    palette.ink_soft
                } else {
                    palette.ink
                })
                .child(item.count.to_string()),
        )
        .child(
            div()
                .w(px(BAR))
                .h(px(4.))
                .bg(theme::with_alpha(palette.ink_soft, 40))
                .child(div().w(px(fill)).h(px(4.)).bg(color).rounded(rs(2.))),
        )
}

/// 条目构成块。
fn breakdown_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let total = stats.live;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(card_title(
            i18n::t(lang, "comp_total"),
            total.to_string(),
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "comp_pinned").to_string(),
                count: stats.pinned,
                muted: false,
            },
            total,
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "comp_categorized").to_string(),
                count: stats.categorized,
                muted: false,
            },
            total,
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "comp_reclaimable").to_string(),
                count: stats.reclaimable,
                muted: true,
            },
            total.max(1),
            palette,
        ))
        .child(
            div()
                .pt(px(2.))
                .text_size(px(11.))
                .text_color(palette.ink_soft)
                .child(format!(
                    "{} {} {}",
                    i18n::t(lang, "comp_foot"),
                    total,
                    i18n::t(lang, "comp_foot_unit")
                )),
        )
}

/// 类型分布块。
fn kind_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let total = stats.live;
    let mut block = div().flex().flex_col().gap_1().child(card_title(
        i18n::t(lang, "dist_kind"),
        total.to_string(),
        palette,
    ));
    for (slot, kind) in Kind::all().iter().enumerate() {
        block = block.child(tally_row(
            Tally {
                label: i18n::t(lang, maintenance::kind_key(*kind)).to_string(),
                count: stats.kinds[slot],
                muted: false,
            },
            total,
            palette,
        ));
    }
    block
}

/// 存储空间块：四格数字 + 合计。
fn storage_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(card_title(
            i18n::t(lang, "dist_storage"),
            maintenance::human_bytes(stats.storage_total()),
            palette,
        ))
        .child(
            div()
                .flex()
                .gap_3()
                .child(stat_cell(
                    i18n::t(lang, "storage_db"),
                    maintenance::human_bytes(stats.db_bytes),
                    Some(format!(
                        "+ {} WAL",
                        maintenance::human_bytes(stats.wal_bytes)
                    )),
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "storage_images"),
                    maintenance::human_bytes(stats.image_bytes),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "storage_thumbs"),
                    maintenance::human_bytes(stats.thumb_bytes),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "storage_other"),
                    maintenance::human_bytes(stats.other_bytes),
                    None,
                    palette,
                )),
        )
}

/// 一格数字：小标题 + 主数字 + 可选后缀。
fn stat_cell(label: &str, value: String, sub: Option<String>, palette: Palette) -> Div {
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(10.5))
                .text_color(palette.ink_soft)
                .child(label.to_string()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().text_size(px(13.)).child(value))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(palette.ink_soft)
                        .child(sub.unwrap_or_default()),
                ),
        )
}

/// 应用来源分布块：前 8 + 「其它」；关掉来源采集时整块换一句话。
fn source_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let mut block = div().flex().flex_col().gap_1().child(card_title(
        i18n::t(lang, "dist_source"),
        i18n::t(lang, "dist_source_top").to_string(),
        palette,
    ));
    if stats.sources.is_empty() && stats.sources_rest == 0 {
        return block.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(i18n::t(lang, "dist_source_off")),
        );
    }
    let total: usize = stats.sources.iter().map(|(_, n)| *n).sum::<usize>() + stats.sources_rest;
    for (name, count) in &stats.sources {
        block = block.child(tally_row(
            Tally {
                label: name.clone(),
                count: *count,
                muted: false,
            },
            total,
            palette,
        ));
    }
    if stats.sources_rest > 0 {
        let rest_apps = stats.source_apps.saturating_sub(stats.sources.len());
        block = block.child(tally_row(
            Tally {
                label: match lang {
                    Lang::Zh => format!("其它（{rest_apps} 个应用）"),
                    Lang::En => format!("Others ({rest_apps} apps)"),
                },
                count: stats.sources_rest,
                muted: true,
            },
            total,
            palette,
        ));
    }
    block
}

/// 分类分布块：各分类 + 「未分类」。
fn category_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let total = stats.live;
    let mut block = div().flex().flex_col().gap_1().child(card_title(
        i18n::t(lang, "dist_category"),
        stats.categorized.to_string(),
        palette,
    ));
    for (name, count) in &stats.categories {
        block = block.child(tally_row(
            Tally {
                label: name.clone(),
                count: *count,
                muted: false,
            },
            total,
            palette,
        ));
    }
    block.child(tally_row(
        Tally {
            label: match lang {
                Lang::Zh => "未分类".to_string(),
                Lang::En => "Uncategorized".to_string(),
            },
            count: stats.uncategorized,
            muted: true,
        },
        total,
        palette,
    ))
}

/// 内存占用块：工作集 / 私用 / 解码缓存 / 硬指标（50MB，超出时工作集变色）。
fn memory_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let over = stats.over_budget();
    let mut block = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(card_title(
            i18n::t(lang, "mem_board"),
            maintenance::human_bytes(stats.mem_working_set),
            palette,
        ))
        .child(
            div()
                .flex()
                .gap_3()
                .child(stat_cell(
                    i18n::t(lang, "mem_workset"),
                    maintenance::human_bytes(stats.mem_working_set),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "mem_private"),
                    maintenance::human_bytes(stats.mem_private),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "mem_cache"),
                    maintenance::human_bytes(stats.cache_bytes as u64),
                    Some(format!(
                        "/ {}",
                        maintenance::human_bytes(stats.cache_budget as u64)
                    )),
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "mem_limit"),
                    maintenance::human_bytes(maintenance::MEMORY_BUDGET),
                    Some(i18n::t(lang, "mem_limit_unit").to_string()),
                    palette,
                )),
        );
    if over {
        let over_by = stats.mem_working_set - maintenance::MEMORY_BUDGET;
        block = block.child(div().text_size(px(11.)).text_color(palette.accent).child(
            match lang {
                Lang::Zh => format!(
                    "工作集超出硬指标 {}（50 MB 是目标值，实际地板比它高）",
                    maintenance::human_bytes(over_by)
                ),
                Lang::En => format!(
                    "Working set is {} over the 50 MB target",
                    maintenance::human_bytes(over_by)
                ),
            },
        ));
    }
    block
}

/// 操作行：左标题 + 说明（可多行），右控件。
fn action_row(
    label: &str,
    body: impl IntoElement,
    control: impl IntoElement,
    palette: Palette,
) -> Div {
    settings_row(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.to_string()))
            .child(body),
        control,
    )
    .border_t_1()
    .border_color(theme::with_alpha(palette.ink_soft, 24))
}

/// 说明小字。
fn desc_line(text: &str, palette: Palette) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(palette.ink_soft)
        .child(text.to_string())
}

/// 结果提示行（`ok` 决定颜色：成功用强调色，警示用正文色）。
fn note_line(text: &str, palette: Palette, ok: bool) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(if ok { palette.accent } else { palette.ink })
        .child(text.to_string())
}
