use gpui_kit::*;

use crate::shell::app_state;
use crate::shell::i18n::{self, Lang};
use crate::shell::settings::SettingsView;
use crate::shell::settings::widgets::{button, row, row_desc, row_desc_with_hint, segmented, switch};
use clip_store::repack;
use clip_store::settings::Settings;

impl SettingsView {
    /// 剪贴板页：滚动方式、来源开关、图片压缩档位与存量重压（保留规则搬到数据管理页了）。
    pub(crate) fn page_clipboard(&mut self, content: Div, settings: &Settings, lang: Lang) -> Div {
        let scroll = segmented(
            "scroll",
            vec![
                ("pages".into(), i18n::t(lang, "scroll_pages").to_string()),
                ("smooth".into(), i18n::t(lang, "scroll_smooth").to_string()),
            ],
            settings.scroll_mode.clone(),
            |value, _window, cx| {
                let updated = app_state::set_clip_prefs(cx, None, Some(value));
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存滚动方式失败：{err}");
                }
            },
        );
        // 来源信息开关：关掉 = 不采集（连图标都不抽）+ 卡片不画徽标，历史卡片保留原样。
        let show_source = settings.show_source;
        let palette = crate::shell::settings::widgets::current_palette();
        let source_switch = switch("show-source", show_source, palette, move |_, _window, cx| {
            let updated = app_state::update(cx, move |settings| settings.show_source = !show_source);
            if let Err(err) = clip_store::settings::save_settings(&updated) {
                eprintln!("保存来源显示开关失败：{err}");
            }
        });
        content
            .child(row(i18n::t(lang, "scroll_mode"), scroll))
            .child(row_desc(
                i18n::t(lang, "show_source"),
                i18n::t(lang, "show_source_desc"),
                source_switch,
            ))
            .child(row_desc(i18n::t(lang, "copy_to_front"), i18n::t(lang, "copy_to_front_desc"),
                switch("copy-to-front", settings.copy_to_front, palette, |_, _, cx| {
                    let updated = app_state::update(cx, |s| s.copy_to_front = !s.copy_to_front);
                    if let Err(err) = clip_store::settings::save_settings(&updated) { eprintln!("保存复制置前失败：{err}"); }
                })))
            .child(row_desc_with_hint(i18n::t(lang, "copy_jump"),
                (!settings.copy_to_front).then(|| i18n::t(lang, "copy_jump_need_prev")),
                i18n::t(lang, "copy_jump_desc"),
                if settings.copy_to_front {
                    switch("copy-jump", settings.copy_jump, palette, |_, _, cx| {
                        let updated = app_state::update(cx, |s| if s.copy_to_front { s.copy_jump = !s.copy_jump });
                        if let Err(err) = clip_store::settings::save_settings(&updated) { eprintln!("保存复制跳转失败：{err}"); }
                    }).into_any_element()
                } else {
                    super::super::widgets::switch_track("copy-jump", settings.copy_jump, palette, false).into_any_element()
                }, !settings.copy_to_front))
            .child(self.image_compress_row(settings, lang))
            .child(self.repack_row(lang))
    }

    /// 图片压缩档位：无损 / 高保真 / 更小。
    fn image_compress_row(&self, settings: &Settings, lang: Lang) -> impl IntoElement {
        let tiers = segmented(
            "compress-tier",
            vec![
                (
                    "lossless".into(),
                    i18n::t(lang, "compress_lossless").to_string(),
                ),
                ("high".into(), i18n::t(lang, "compress_high").to_string()),
                ("small".into(), i18n::t(lang, "compress_small").to_string()),
            ],
            settings.image_compress.clone(),
            |value, _window, cx| {
                let updated = app_state::update(cx, move |settings| {
                    settings.image_compress = value;
                });
                if let Err(err) = clip_store::settings::save_settings(&updated) {
                    eprintln!("保存图片压缩档位失败：{err}");
                }
                // 不需要手动重绘：上面那次全局广播会让设置窗跟着刷。
            },
        );
        row_desc(
            i18n::t(lang, "compress_tier"),
            i18n::t(lang, "compress_tier_desc"),
            tiers,
        )
    }

    /// 存量重压：按钮 + 进度。跑起来后每 250ms 刷新一次到结束。
    fn repack_row(&self, lang: Lang) -> impl IntoElement {
        let palette = crate::shell::settings::widgets::current_palette();
        let progress = repack::progress();
        if progress.running {
            let control = button("repack-cancel", i18n::t(lang, "repack_cancel"), palette, |_, _, _| {
                repack::cancel();
            });
            let text = match lang {
                Lang::Zh => format!(
                    "正在重压 {}/{} 张（鼠标可继续用，随时可停）",
                    progress.done, progress.total
                ),
                Lang::En => format!(
                    "Recompressing {}/{} images (you can keep using the app)",
                    progress.done, progress.total
                ),
            };
            return row_desc(i18n::t(lang, "repack"), text, control);
        }
        let control = button("repack-start", i18n::t(lang, "repack_start"), palette, |_, _window, cx| {
            if !repack::start() {
                return;
            }
            // 借一次空广播叫醒设置窗：它自己会开 250ms 的进度刷新循环。
            app_state::update(cx, |_| {});
        });
        let text = if progress.total == 0 {
            i18n::t(lang, "repack_desc").to_string()
        } else {
            match lang {
                Lang::Zh => format!(
                    "上一轮处理 {} 张，省下 {}；能压的都处理过了",
                    progress.done - progress.failed,
                    human_bytes(progress.saved)
                ),
                Lang::En => format!(
                    "Last run: {} images, {} saved",
                    progress.done - progress.failed,
                    human_bytes(progress.saved)
                ),
            }
        };
        row_desc(i18n::t(lang, "repack"), text, control)
    }
}

/// 字节数说人话（省下的空间用它显示）。
fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}
