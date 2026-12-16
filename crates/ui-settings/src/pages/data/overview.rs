//! 数据概览与统计卡片。

use clip_core::model::Kind;
use clip_store::maintenance::{self, Stats};
use gpui_kit::*;
use ui_kit::{i18n::{self, Lang}, theme::{self, Palette, rs}, widgets::button_ghost};

use super::{SettingsView, note_line};

/// 概览里一行分布。
pub(crate) struct Tally {
    /// 左侧名字。
    label: String,
    /// 条数。
    count: usize,
    /// 是否灰显（「未分类」「其它」「等待回收」这类补充行）。
    muted: bool,
}

impl SettingsView {
    /// 概览段：六块卡片，两块一行。
    pub(super) fn overview_section(
        &self,
        lang: Lang,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut section = section_head(
            i18n::t(lang, "settings.data.overview.data_overview"),
            i18n::t(lang, "settings.data.overview.data_overview_desc"),
            palette,
        );
        if self.data.updated {
            section = section.child(note_line(i18n::t(lang, "settings.data.overview.data_just_now"), palette, true));
        }
        let refresh = if self.data.counting {
            button_ghost(
                "stats-refresh",
                i18n::t(lang, "settings.data.overview.data_counting"),
                palette,
                |_, _, _| {},
            )
        } else {
            button_ghost(
                "stats-refresh",
                i18n::t(lang, "settings.data.overview.data_refresh"),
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
                    .child(i18n::t(lang, "settings.data.overview.data_counting")),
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
}

/// 段落标题 + 说明。
pub(super) fn section_head(title: &str, note: &str, palette: Palette) -> Div {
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
            i18n::t(lang, "settings.data.overview.comp_total"),
            total.to_string(),
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "settings.data.overview.comp_pinned").to_string(),
                count: stats.pinned,
                muted: false,
            },
            total,
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "settings.data.overview.comp_categorized").to_string(),
                count: stats.categorized,
                muted: false,
            },
            total,
            palette,
        ))
        .child(tally_row(
            Tally {
                label: i18n::t(lang, "settings.data.overview.comp_reclaimable").to_string(),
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
                    i18n::t(lang, "settings.data.overview.comp_foot"),
                    total,
                    i18n::t(lang, "settings.data.overview.comp_foot_unit")
                )),
        )
}

/// 类型分布块。
fn kind_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let total = stats.live;
    let mut block = div().flex().flex_col().gap_1().child(card_title(
        i18n::t(lang, "settings.data.overview.dist_kind"),
        total.to_string(),
        palette,
    ));
    for (slot, kind) in Kind::all().iter().enumerate() {
        block = block.child(tally_row(
            Tally {
                label: i18n::t(lang, match kind {
                    clip_core::model::Kind::Text => "card.text",
                    clip_core::model::Kind::Link => "rope.menu.link",
                    clip_core::model::Kind::Color => "card.color",
                    clip_core::model::Kind::Image => "rope.menu.image",
                    clip_core::model::Kind::File => "rope.menu.file",
                }).to_string(),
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
            i18n::t(lang, "settings.data.overview.dist_storage"),
            maintenance::human_bytes(stats.storage_total()),
            palette,
        ))
        .child(
            div()
                .flex()
                .gap_3()
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.storage_db"),
                    maintenance::human_bytes(stats.db_bytes),
                    Some(format!(
                        "+ {} WAL",
                        maintenance::human_bytes(stats.wal_bytes)
                    )),
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.storage_images"),
                    maintenance::human_bytes(stats.image_bytes),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.storage_thumbs"),
                    maintenance::human_bytes(stats.thumb_bytes),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.storage_other"),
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
        i18n::t(lang, "settings.data.overview.dist_source"),
        i18n::t(lang, "settings.data.overview.dist_source_top").to_string(),
        palette,
    ));
    if stats.sources.is_empty() && stats.sources_rest == 0 {
        return block.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.ink_soft)
                .child(i18n::t(lang, "settings.data.overview.dist_source_off")),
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
                label: ui_kit::i18n::t(lang, "settings.data.others_rest_apps_apps").replace("{rest_apps}", &rest_apps.to_string()),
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
        i18n::t(lang, "settings.data.overview.dist_category"),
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
            label: ui_kit::i18n::t(lang, "settings.data.uncategorized").to_string(),
            count: stats.uncategorized,
            muted: true,
        },
        total,
        palette,
    ))
}

/// 内存占用块：专用工作集 / 私用提交 / 解码缓存 / 硬指标（50MB，超出时专用工作集变色）。
fn memory_block(stats: &Stats, lang: Lang, palette: Palette) -> Div {
    let over = stats.over_budget();
    let mut block = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(card_title(
            i18n::t(lang, "settings.data.overview.mem_board"),
            maintenance::human_bytes(stats.mem_private_working_set),
            palette,
        ))
        .child(
            div()
                .flex()
                .gap_3()
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.mem_workset"),
                    maintenance::human_bytes(stats.mem_private_working_set),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.mem_private"),
                    maintenance::human_bytes(stats.mem_private),
                    None,
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.mem_cache"),
                    maintenance::human_bytes(stats.cache_bytes as u64),
                    Some(format!(
                        "/ {}",
                        maintenance::human_bytes(stats.cache_budget as u64)
                    )),
                    palette,
                ))
                .child(stat_cell(
                    i18n::t(lang, "settings.data.overview.mem_limit"),
                    maintenance::human_bytes(maintenance::MEMORY_BUDGET),
                    Some(i18n::t(lang, "settings.data.overview.mem_limit_unit").to_string()),
                    palette,
                )),
        );
    if over {
        let over_by = stats.mem_private_working_set - maintenance::MEMORY_BUDGET;
        block = block.child(div().text_size(px(11.)).text_color(palette.accent).child(
            ui_kit::i18n::t(lang, "settings.data.working_set_is_0_over_the").replace("{0}", &(maintenance::human_bytes(over_by)).to_string()),
        ));
    }
    block
}
