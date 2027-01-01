//! 单列纸卡的尺寸和绘制。
use super::*;
use clip_core::model::Kind;
use gpui_kit::prelude::FluentBuilder;

pub(super) fn height_key(item: &ClipItem) -> HeightKey {
    HeightKey(
        item.id,
        item.content_hash,
        item.note
            .as_ref()
            .is_some_and(|note| !note.trim().is_empty()),
        item.code_language.is_some(),
    )
}

fn line_limit(item: &ClipItem) -> usize {
    if height_key(item).2 { 4 } else { 6 }
}

fn safe_text(item: &ClipItem, text: &str) -> String {
    if clip_store::privacy::hides(item.sensitive) {
        clip_store::privacy::mask(&item.text)
    } else {
        text.to_owned()
    }
}

const CLOUD_GUTTER: f32 = 32.;

pub(super) fn cloud_slot(item: &ClipItem, frame: &Frame) -> bool {
    frame.prefs.sync.webdav_available && item.kind != Kind::File
}

pub(super) fn body_extra_indent(item: &ClipItem, frame: &Frame, scale: f32) -> f32 {
    if cloud_slot(item, frame) && (item.code_language.is_none() || clip_store::privacy::hides(item.sensitive)) {
        CLOUD_GUTTER - 14. * scale
    } else {
        0.
    }
}

pub(super) fn card_height(
    item: &ClipItem,
    text: &str,
    width: f32,
    scale: f32,
    font: f32,
    style: Option<(&Window, TextStyle)>,
) -> f32 {
    let note = if height_key(item).2 { 25. * scale } else { 0. };
    let height = if clip_store::privacy::hides(item.sensitive) {
        text_height(item, text, width, scale, font, style) + 18.
    } else {
        match item.kind {
            Kind::Image => 116. * scale,
            Kind::Color => 80. * scale,
            Kind::File => 78. * scale,
            Kind::Link => 77. * scale,
            Kind::Text => text_height(item, text, width, scale, font, style),
        }
    };
    (height + note).clamp(MIN_HEIGHT, MAX_HEIGHT)
}

fn text_height(
    item: &ClipItem,
    text: &str,
    width: f32,
    scale: f32,
    font: f32,
    style: Option<(&Window, TextStyle)>,
) -> f32 {
    let code = item.code_language.is_some() && !clip_store::privacy::hides(item.sensitive);
    let font_size = if code { 10. } else { 12.5 } * font * scale;
    let line_height = font_size * if code { 1.6 } else { 1.5 };
    let width = (width - 28. * scale).max(1.);
    let estimate = || {
        text.chars()
            .count()
            .div_ceil(((width / (font_size * 0.8)) as usize).max(1))
            .max(1)
    };
    let lines = style
        .and_then(|(window, mut style)| {
            let text = safe_text(item, text);
            if code {
                style.font_family = "Consolas".into();
            }
            let run = style.to_run(text.len());
            window
                .text_system()
                .shape_text(text.into(), px(font_size), &[run], Some(px(width)), None)
                .ok()
                .map(|layouts| {
                    layouts
                        .iter()
                        .map(|line| {
                            (line.size(px(line_height)).height.as_f32() / line_height).round()
                                as usize
                        })
                        .sum::<usize>()
                })
        })
        .unwrap_or_else(estimate)
        .clamp(1, line_limit(item));
    (if code { 66. } else { 39. }) * scale + line_height * lines as f32
}

/// 拉链头沿绳心滑动，拉片的镂空和按压位移提示拖动。
pub(super) fn zipper_pull(p: Palette, fill: Rgba, press: f32) -> Div {
    let edge = clip::mix(fill, p.ink, 0.32);
    div()
        .relative()
        .w(px(14. + 5. * press))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div().w(px(10.)).h(px(10.)).rounded(rs(3.))
                .bg(fill).border_1().border_color(edge).shadow_sm(),
        )
        .child(div().w(px(4.)).h(px(3.)).bg(edge))
        .child(
            div().relative().top(px(press)).w_full().h(px(14.)).rounded(rs(4.))
                .border_2().border_color(fill).bg(with_alpha(p.card, 165))
                .shadow_md().hover(move |d| d.border_color(p.accent)),
        )
}

pub(in crate::render) fn rope(p: Palette) -> Div {
    let dark = clip::mix(p.rope, p.ink, 0.23);
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left(px(ROPE_X - 2.))
                .top(px(18.))
                .bottom(px(24.))
                .w(px(4.))
                .rounded(rs(2.))
                .bg(dark)
                .shadow_sm()
                .child(
                    div()
                        .absolute()
                        .left(px(0.5))
                        .top_0()
                        .bottom_0()
                        .w(px(1.))
                        .bg(p.rope),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(ROPE_X - 6.))
                .top(px(10.))
                .size(px(12.))
                .rounded_full()
                .bg(p.peg_top)
                .border_1()
                .border_color(p.peg_bottom)
                .shadow_sm(),
        )
        .child(
            div()
                .absolute()
                .left(px(ROPE_X - 6.))
                .bottom(px(17.))
                .w(px(12.))
                .h(px(16.))
                .rounded(rs(4.))
                .bg(p.peg_bottom)
                .border_1()
                .border_color(p.peg_top),
        )
        .children([-4., -1., 2.].map(|x| {
            div()
                .absolute()
                .left(px(ROPE_X + x))
                .bottom(px(7. + x.abs() / 2.))
                .w(px(2.))
                .h(px(12.))
                .rounded(rs(1.))
                .bg(dark)
        }))
}

pub(in crate::render) fn peg(frame: &Frame, left: f32, height: f32) -> Div {
    div()
        .absolute()
        .w(px(CLIP_W))
        .h(px(CLIP_H))
        .left(px(CLIP_LEFT - left))
        .top(px((height - CLIP_H) / 2.))
        .child(clip::side_peg(frame.palette, frame.clip_style))
}

impl LineView {
    pub(super) fn vertical_card(
        &mut self,
        item: ClipItem,
        badge: Option<usize>,
        width: f32,
        height: f32,
        scale: f32,
        font: f32,
        frame: &Frame,
        images: &mut HashSet<peekimg::Key>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = frame.palette;
        let id = item.id;
        let selected = self.multi && self.selected.contains(&id);
        let hovered = !item.sync_conflict && self.hovered == Some(id);
        let cloud_slot = cloud_slot(&item, frame);
        let actions = hovered && !self.multi;
        let hover_phase = if hovered && !frame.prefs.reduced_motion {
            let step = self
                .vertical
                .hovered_at
                .map_or(1., |at| (at.elapsed().as_secs_f32() / 0.14).min(1.));
            if step < 1. {
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            step
        } else {
            1.
        };
        let editable = matches!(item.kind, Kind::Text | Kind::Link | Kind::Color);
        let masked = clip_store::privacy::hides(item.sensitive);
        let excerpt = self
            .vertical
            .text
            .get(&(id, item.content_hash))
            .and_then(Option::as_ref);
        let original = excerpt.map(String::as_str).unwrap_or(&item.text);
        let display = safe_text(&item, original);
        let needle = if masked { "" } else { &frame.needle };
        let active = self
            .hit_focus
            .filter(|(item, _)| *item == id)
            .map(|(_, hit)| hit);
        let deep = self.search_deep.get(&id).and_then(Option::as_deref);
        let text = if !needle.is_empty() && search::ranges(&display, needle).is_empty() {
            deep.and_then(|text| {
                search::ranges(text, needle)
                    .first()
                    .map(|hit| search::snippet(text, hit, 95))
            })
            .unwrap_or(display)
        } else {
            display
        };
        let note_style = ui_card::NoteStyle::from_key(&frame.prefs.note_card_style);
        let strip = note_style == ui_card::NoteStyle::Strip && height_key(&item).2;
        let base = div()
            .absolute()
            .inset_0()
            .when(
                strip && (masked || !matches!(item.kind, Kind::Image | Kind::Color)),
                |body| body.bottom(px(29.)),
            )
            .rounded(rs(10.))
            .overflow_hidden()
            .flex()
            .flex_col();
        let footer = || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(16.))
                .text_size(px(9.5 * font))
                .text_color(p.ink_soft)
                .child(div().flex_1())
                .pr(px(
                    if !self.multi && (hovered || item.topped_at.is_some() || item.pinned) {
                        42.
                    } else {
                        0.
                    },
                ))
                .child(clip_win::timefmt::clock_time(item.ts))
        };
        let formatted = |s: String| search::marked(s, needle, active, frame.amber);
        let display_note = item
            .note
            .as_deref()
            .filter(|note| !note.trim().is_empty())
            .map(clip_store::privacy::display);
        let note = display_note.as_deref().map(|text| {
            let note_hits = search::ranges(text, needle);
            let note_hit = active
                .and_then(|index| index.checked_sub(search::ranges(&item.text, needle).len()))
                .filter(|index| *index < note_hits.len());
            ui_card::note::card_note_sized(
                note_style,
                text,
                p,
                needle,
                self.note_hovered == Some(id),
                note_hit,
                px(width),
                px(height),
            )
            .id(("vertical-note", id))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(id)
                } else {
                    this.note_hovered.filter(|other| *other != id)
                };
                if this.note_hovered != next {
                    this.note_hovered = next;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_note(id, window, cx);
            }))
        });
        let body = match item.kind {
            Kind::Image if !masked => {
                let image = item.thumb_path.as_ref().and_then(|path| {
                    let key = (
                        path.clone(),
                        640,
                        ((height * 640. / width) / 16.).round().max(1.) as u32 * 16,
                    );
                    images.insert(key.clone());
                    self.images.render_get_with(
                        key,
                        |view| &mut view.images,
                        peekimg::decode_cover,
                        cx,
                    )
                });
                base.child(
                    div()
                        .h_full()
                        .w_full()
                        .rounded(rs(10.))
                        .flex_shrink_0()
                        .relative()
                        .bg(with_alpha(p.rope, 75))
                        .children(image.map(|data| {
                            img(data)
                                .size_full()
                                .rounded(rs(10.))
                                .object_fit(ObjectFit::Fill)
                        }))
                        .child(
                            div()
                                .absolute()
                                .left(px(10.))
                                .right(px(12.))
                                .bottom(px(8.))
                                .child(footer()),
                        ),
                )
            }
            Kind::Color if !masked => base
                .child(
                    div()
                        .h(px(50. * scale))
                        .flex_shrink_0()
                        .rounded_t(rs(10.))
                        .bg(parse_hex_color(&item.text).unwrap_or(p.rope)),
                )
                .child(
                    div()
                        .h(px(30. * scale))
                        .px_3()
                        .flex()
                        .items_center()
                        .child(div().flex_1().child(footer()))
                        .child(div().pl_2().text_size(px(10.)).child(text.clone())),
                ),
            Kind::Link if !masked => base
                .px_3()
                .when(cloud_slot, |body| body.pl(px(CLOUD_GUTTER)))
                .py_2()
                .gap_1()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(28.))
                                .rounded(rs(7.))
                                .bg(with_alpha(p.accent, 24))
                                .text_color(p.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child("↗"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12. * font))
                                        .child(super::link_host(&item.text)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(10. * font))
                                        .text_color(p.ink_soft)
                                        .child(formatted(text.clone())),
                                ),
                        ),
                )
                .child(footer()),
            Kind::File if !masked => {
                let file = item.files.first();
                let label = file
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| text.clone());
                let path = file
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                base.px_3()
                    .py_2()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(file.map(|path| {
                                div()
                                    .w(px(29.))
                                    .h(px(36.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(fileicon::row_icon(fileicon::Family::of_path(
                                        path,
                                        item.first_is_dir(),
                                    )))
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12. * font))
                                            .child(formatted(label)),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(10. * font))
                                            .text_color(p.ink_soft)
                                            .child(formatted(path)),
                                    ),
                            ),
                    )
                    .child(footer())
            }
            Kind::Text if item.code_language.is_some() && !masked => base
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px_3()
                        .pt(px(27. * scale))
                        .overflow_hidden()
                        .text_color(p.ink)
                        .font_family("Consolas")
                        .text_size(px(10. * scale * font))
                        .line_height(px(16. * scale * font))
                        .line_clamp(line_limit(&item))
                        .child(formatted(text.clone())),
                )
                .child(
                    div()
                        .h(px(30. * scale))
                        .flex_shrink_0()
                        .px_3()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .child(footer()),
                ),
            _ => {
                let sensitive = item.sensitive.then(|| {
                    div()
                        .text_size(px(9.))
                        .text_color(p.accent)
                        .child(t(frame.lang, "card.sensitive"))
                });
                base.px(px(14. * scale))
                    .when(cloud_slot, |body| body.pl(px(CLOUD_GUTTER)))
                    .py(px(8. * scale))
                    .when(item.code_language.is_some(), |body| body.pt(px(27. * scale)))
                    .gap(px(3. * scale))
                    .justify_center()
                    .children(sensitive)
                    .child(
                        div()
                            .w_full()
                            .text_size(px(12.5 * scale * font))
                            .line_height(px(18.75 * scale * font))
                            .line_clamp(if item.kind == Kind::Link {
                                2
                            } else {
                                line_limit(&item)
                            })
                            .overflow_hidden()
                            .child(formatted(text.clone())),
                    )
                    .child(footer())
            }
        };
        let press_item = item.clone();
        let press_conflict = item.sync_conflict;
        let mut card = div()
            .id(("vertical-card", id))
            .size_full()
            .relative()
            .rounded(rs(10.))
            .bg(p.card)
            .text_color(p.ink)
            .cursor_pointer()
            .when(hovered, |d| d.shadow_md())
            .when(!hovered, |d| d.shadow_sm())
            .on_hover(cx.listener(move |this, over: &bool, window, cx| {
                let next = if !press_conflict && *over && window.is_window_hovered() {
                    Some(id)
                } else {
                    this.hovered.filter(|other| *other != id)
                };
                if this.hovered != next {
                    this.hovered = next;
                    this.vertical.hovered_at = next.map(|_| Instant::now());
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(move |this, _, window, cx| {
                if !press_conflict && window.is_window_hovered() && this.hovered != Some(id) {
                    this.hovered = Some(id);
                    this.vertical.hovered_at = Some(Instant::now());
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    this.press_card(&press_item, event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, _, cx| this.press_card_right(id, event, cx)),
            )
            .on_click(cx.listener(move |this, event, _, cx| this.click_card(id, event, cx)))
            .child(body)
            .when(hovered, |card| {
                // 一圈薄薄的绳色描边顺着夹口淡入，卡面保持原位。
                card.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(ui_kit::corners::paper_face(
                            rs(10.),
                            with_alpha(p.accent, (14. * hover_phase) as u8),
                            Some(with_alpha(p.accent, (165. * hover_phase) as u8)),
                        )),
                )
            })
            .children(note);
        let category = item
            .category_id
            .and_then(|id| self.categories.iter().find(|category| category.id == id));
        let category_style = ui_card::CardStyle::from_key(&frame.prefs.category_card_style);
        let source = (frame.prefs.show_source && !hovered)
            .then(|| item.source.clone())
            .flatten()
            .map(|name| ui_card::cards::source_badge_content(name, item.source_icon.clone(), p));
        let label = category
            .filter(|_| category_style == ui_card::CardStyle::Label && !actions)
            .map(|category| {
                crate::category::label_content(category, p)
                    .shadow_sm()
                    .max_w(px(90.))
            });
        if source.is_some() || label.is_some() {
            card = card.child(
                div()
                    .absolute()
                    .left(px(10.))
                    .bottom(px(7.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(source)
                    .children(label),
            );
        }
        if !self.multi && (actions || item.topped_at.is_some()) {
            let pinned = item.topped_at.is_some();
            let amber = rgb(crate::top::AMBER);
            card = card.child(
                div()
                    .id(("top-card", id))
                    .absolute()
                    .right(px(if actions || item.pinned { 32. } else { 4. }))
                    .bottom(px(4.))
                    .size(px(if actions { 24. } else { 22. }))
                    .rounded(rs(if actions { 12. } else { 11. }))
                    .bg(if pinned { amber } else { rgb(0xFFFFFF) })
                    .shadow_sm()
                    .hover(move |s| s.bg(if pinned { rgb(0x96661C) } else { rgb(0xFFF2D4) }))
                    .active(|s| s.bg(rgb(0xF4CB81)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(crate::top::pin_glyph(
                        12.,
                        if pinned { rgb(0xFFFFFF) } else { amber },
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.change_top(&[id], !pinned, false, cx);
                    })),
            );
        }
        if let Some(category) = category.filter(|_| category_style != ui_card::CardStyle::Label) {
            card = card.child(crate::category::card_mark(
                category_style,
                category,
                p,
                false,
            ));
        }
        if item.topped_at.is_some() {
            card = card.child(
                div()
                    .absolute()
                    .left_0()
                    .top_2()
                    .bottom_2()
                    .w(px(3.))
                    .rounded(rs(2.))
                    .bg(frame.amber),
            );
        }
        if let Some(index) = badge.filter(|_| !actions && !selected) {
            let label = frame
                .quick
                .as_ref()
                .filter(|(_, valid)| valid[index])
                .map_or_else(|| (index + 1).to_string(), |(keys, _)| keys[index].clone());
            card = card.child(
                div()
                    .absolute()
                    .top(px(7.))
                    .right(px(7.))
                    .min_w(px(18.))
                    .h(px(18.))
                    .px_1()
                    .rounded(rs(6.))
                    .bg(p.panel)
                    .text_color(p.accent)
                    .text_size(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(label),
            );
        }
        if item.pinned && !actions && !selected {
            card = card.child(
                div()
                    .absolute()
                    .bottom(px(6.))
                    .right(px(7.))
                    .size(px(18.))
                    .rounded_full()
                    .bg(p.accent)
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("★"),
            );
        }
        if let Some(transfer) = self.media_index.for_card(id, &item.uid) {
            card = card.child(
                div()
                    .absolute()
                    .left(px(10.))
                    .right(px(10.))
                    .bottom(px(3.))
                    .h(px(3.))
                    .rounded(rs(1.5))
                    .bg(p.panel)
                    .child(
                        div()
                            .h_full()
                            .w(relative(transfer.ratio()))
                            .rounded(rs(1.5))
                            .bg(transfer.color()),
                    ),
            );
        }
        if selected {
            // 描边从夹口一侧展开，勾章随纸面落定。
            let progress = if frame.prefs.reduced_motion {
                1.
            } else {
                self.vertical.selected_at.get(&id).map_or(1., |at| {
                    let t = (at.elapsed().as_secs_f32() / 0.18).min(1.);
                    1. - (1. - t).powi(3)
                })
            };
            if progress < 1. {
                self.frames.request(window, cx, crate::hooks::window_hz);
            }
            card = card
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(rs(10.))
                        .border_2()
                        .border_color(p.accent)
                        .opacity(progress)
                        .left(px(5. * (1. - progress))),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(6. - 4. * (1. - progress)))
                        .right(px(6.))
                        .opacity(progress)
                        .size(px(19.))
                        .rounded_full()
                        .bg(p.accent)
                        .text_color(rgb(0xFFFFFF))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("✓"),
                );
        }
        if actions {
            for (index, icon) in ["search", "close", "edit", "favorite"]
                .into_iter()
                .enumerate()
            {
                if index == 2 && !editable {
                    continue;
                }
                card = card.child(
                    signs::tag(
                        ("vertical-action", index),
                        ui_card::glyph::draw(ui_card::glyph::IconSize::Compact,
                            icon,
                            if index == 3 && item.pinned {
                                p.accent
                            } else {
                                p.ink
                            },
                        ),
                        false,
                        p,
                    )
                    .absolute()
                    .size(px(24.))
                    .px_0()
                    .rounded(rs(12.))
                    .opacity(hover_phase)
                    .when(index % 2 == 0, |d| d.left(px(4.)))
                    .when(index % 2 == 1, |d| d.right(px(4.)))
                    .when(index < 2, |d| d.top(px(4.)))
                    .when(index >= 2, |d| d.bottom(px(4.)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        match index {
                            0 => this.open_preview(id, cx),
                            1 => {
                                if clip_win::remove_item(id) {
                                    this.items.retain(|item| item.id != id);
                                    this.selected.remove(&id);
                                }
                            }
                            2 => this.begin_edit_full(id, window, cx),
                            _ => {
                                let next = clip_win::toggle_pin(id);
                                if let Some(item) = this.items.iter_mut().find(|item| item.id == id)
                                {
                                    item.pinned = next;
                                }
                            }
                        }
                        cx.notify();
                    })),
                );
            }
        }
        if cloud_slot && !actions
            && !self.menu.is_some_and(|menu| menu.id == id)
            && !self.cat_drag_card.is_some_and(|(dragged, _, _, _, moved)| moved && dragged == id)
        {
            card = card.child(ui_card::cards::dav_status(p, item.dav_state, scale));
        }
        if let Some(language) = item.code_language.as_deref() {
            let x = if actions { 32. } else if cloud_slot { 32. * scale } else { 8. * scale };
            card = card.child(crate::render::language_tag::mark(language, p, scale, px(x), px(7. * scale)));
        }
        if item.sync_conflict {
            let tag = crate::render::conflict_tag::render(
                &item, self.conflict_hover, &self.frames, window, frame.amber, p, frame.lang, cx,
            );
            card = card.child(ui_card::cards::conflict_overlay(tag));
        }
        card
    }
}
