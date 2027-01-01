//! 左键长按：绳内调整顺序，越线后投递到落点应用。
use super::*;
use clip_win::{global_click, win_frame};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Carry {
    ticket: u64,
    pub(super) rank: HashMap<u64, usize>,
    ghost: Option<Ghost>,
}
#[derive(Clone, Copy)]
struct Ghost {
    vertical: bool,
    out: bool,
    target: Option<u64>,
    changed: Instant,
    released: bool,
}
fn outside(vertical: bool, x: f32, y: f32, w: f32, h: f32) -> bool {
    if vertical {
        x < 10. || x >= w || y < 0. || y >= h
    } else {
        y >= h - 10. || y < 0. || x < 0. || x >= w
    }
}
fn reorder(ids: &mut Vec<u64>, from: u64, to: u64) -> bool {
    let Some(a) = ids.iter().position(|&id| id == from) else {
        return false;
    };
    let Some(b) = ids.iter().position(|&id| id == to) else {
        return false;
    };
    if a == b {
        return false;
    }
    ids.remove(a);
    ids.insert(b, from);
    true
}

impl Carry {
    pub(crate) fn cancel(&mut self) {
        self.ticket += 1;
        self.ghost = None;
    }
}
impl LineView {
    pub(super) fn arm_carry(
        &mut self,
        id: u64,
        pos: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(raw) = win_frame::hwnd_of(window) else {
            return;
        };
        let raw = raw.0 as isize;
        let scale = window.scale_factor();
        let vertical =
            app_state::read(cx).settings.line_layout == clip_core::vertical::Layout::Vertical;
        self.drag_origin = Some((id, pos));
        self.carry.ticket += 1;
        self.carry.ghost = None;
        let ticket = self.carry.ticket;
        global_click::track_drop(true);
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let mut active = false;
            let mut badge = None;
            loop {
                let Ok(again) = weak.update(cx, |view, cx| {
                    if view.carry.ticket != ticket {
                        return false;
                    }
                    let release = global_click::take_drop();
                    let down = win_frame::left_button_down();
                    if view.drag_origin != Some((id, pos))
                        || view.menu.is_some()
                        || view.status_filter.active()
                        || !win_frame::rope_intent_shown()
                        || (!active && (release.is_some() || !down))
                        || (!down && release.is_none())
                        || !view.card_bounds.contains_key(&id)
                        || vertical
                            != (app_state::read(cx).settings.line_layout
                                == clip_core::vertical::Layout::Vertical)
                    {
                        global_click::track_drop(false);
                        view.drag_origin = None;
                        if active {
                            view.carry.ghost = None;
                            cx.notify();
                        }
                        return false;
                    }
                    let Some((l, t, r, b)) = win_frame::window_rect_raw(raw) else {
                        return false;
                    };
                    let Some((sx, sy)) = release
                        .map(|(x, y, _)| (x, y))
                        .or_else(|| win_frame::cursor_screen_pos().ok())
                    else {
                        return false;
                    };
                    let (x, y) = ((sx - l) as f32 / scale, (sy - t) as f32 / scale);
                    let out = outside(
                        vertical,
                        x,
                        y,
                        (r - l) as f32 / scale,
                        (b - t) as f32 / scale,
                    );
                    let pinned = |key| {
                        view.items
                            .iter()
                            .find(|i| i.id == key)
                            .map(|i| i.topped_at.is_some())
                    };
                    let target = if out {
                        None
                    } else {
                        view.card_bounds
                            .iter()
                            .min_by_key(|(_, rect)| {
                                let d = if vertical {
                                    rect.origin.y.as_f32() + rect.size.height.as_f32() / 2. - y
                                } else {
                                    rect.origin.x.as_f32() + rect.size.width.as_f32() / 2. - x
                                };
                                d.abs() as i32
                            })
                            .map(|(&id, _)| id)
                            .filter(|&other| pinned(id) == pinned(other))
                    };
                    let now = Instant::now();
                    let prev = view.carry.ghost;
                    if active
                        && release.is_none()
                        && prev.is_some_and(|g| g.out == out && g.target == target)
                    {
                        return true;
                    }
                    let changed = prev
                        .filter(|g| {
                            active && g.out == out && g.target == target && release.is_none()
                        })
                        .map_or(now, |g| g.changed);
                    let floating = badge.get_or_insert_with(|| {
                        let label = view
                            .items
                            .iter()
                            .find(|i| i.id == id && !i.sensitive)
                            .map(|i| {
                                i.text
                                    .trim()
                                    .chars()
                                    .take(24)
                                    .map(|c| if c.is_control() { ' ' } else { c })
                                    .collect::<String>()
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("#{id}"));
                        let accent = view.palette.accent;
                        let color = [accent.r, accent.g, accent.b].map(|v| (v * 255.) as u8);
                        clip_win::DragGhost::carry(
                            &label,
                            color,
                            app_state::read(cx).settings.reduced_motion,
                        )
                    });
                    floating.set_outside(out);
                    active = true;
                    view.dragged = true;
                    view.pending_copy.remove(&id);
                    view.carry.ghost = Some(Ghost {
                        vertical,
                        out,
                        target,
                        changed,
                        released: release.is_some(),
                    });
                    cx.notify();
                    if release.is_none() {
                        return true;
                    }
                    view.drag_origin = None;
                    floating.release();
                    if out {
                        cx.defer(move |_| {
                            if let Some((_, _, root)) = release
                                && let Some(hwnd) = global_click::drop_target(sx, sy, root)
                            {
                                clip_win::submit_selection(vec![id], true, hwnd);
                            }
                        });
                    } else if let Some(other) = target {
                        {
                            let mut ids: Vec<_> = view.items.iter().map(|i| i.id).collect();
                            ids.sort_by_key(|key| view.carry.rank.get(key).copied().unwrap_or(0));
                            if reorder(&mut ids, id, other) {
                                view.carry.rank = ids
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, key)| (key, i + 1))
                                    .collect();
                                view.start_single_jolt(id, cx);
                            }
                        }
                    }
                    false
                }) else {
                    break;
                };
                if !again {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn paint_carry(
        &mut self,
        layer: Div,
        frame: &Frame,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Div {
        let Some(g) = self.carry.ghost else {
            return layer;
        };
        let p = frame.palette;
        let size = window.viewport_size();
        let (w, h) = (size.width.as_f32(), size.height.as_f32());
        let t = if frame.prefs.reduced_motion {
            1.
        } else {
            (g.changed.elapsed().as_secs_f32() / 0.22).min(1.)
        };
        if t < 1. {
            self.frames.request(window, cx, crate::hooks::window_hz)
        } else if g.released {
            self.carry.ghost = None;
            return layer;
        }
        let k = 1. - (1. - t).powi(3);
        let alpha = if g.released { 1. - k } else { 1. };
        let mut overlay = div().absolute().inset_0().opacity(alpha);
        let ink = if g.out { p.accent } else { p.rope };
        for n in 0..((if g.vertical { h } else { w }) / 14.) as usize {
            let at = n as f32 * 14.;
            let dash = div().absolute().bg(ink).rounded_full();
            overlay = overlay.child(if g.vertical {
                dash.left(px(9.)).top(px(at)).w(px(2.)).h(px(7.))
            } else {
                dash.left(px(at)).top(px(h - 11.)).w(px(7.)).h(px(2.))
            });
        }
        if let Some(rect) = g.target.and_then(|id| self.card_bounds.get(&id)) {
            let pad = 2. + (1. - k) * 6.;
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(rect.origin.x - px(pad))
                    .top(rect.origin.y - px(pad))
                    .w(rect.size.width + px(2. * pad))
                    .h(rect.size.height + px(2. * pad))
                    .rounded(rs(12.))
                    .border_2()
                    .border_color(p.accent),
            );
        }
        layer.child(overlay)
    }
}
#[cfg(test)]
mod tests {
    use super::{outside, reorder};
    #[test]
    fn boundaries_follow_layout() {
        assert!(outside(true, 9., 100., 360., 800.));
        assert!(!outside(true, 30., 795., 360., 800.));
        assert!(outside(false, 400., 420., 900., 427.));
        assert!(!outside(false, 4., 210., 900., 427.));
    }
    #[test]
    fn reorder_both_directions() {
        let mut ids = vec![1, 2, 3, 4];
        assert!(reorder(&mut ids, 1, 3));
        assert_eq!(ids, [2, 3, 1, 4]);
        assert!(reorder(&mut ids, 1, 2));
        assert_eq!(ids, [1, 2, 3, 4]);
        assert!(!reorder(&mut ids, 1, 9));
    }
}
