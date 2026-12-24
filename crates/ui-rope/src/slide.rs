use std::time::Instant;

pub(super) const TOOLBAR_PUSH: f32 = 120.;
const DURATION: f32 = 0.16;

/// 同一条让位曲线可以从当前位置折返，不用等上一次动画结束。
pub(super) struct Slide {
    from: f32,
    to: f32,
    started: Instant,
    duration: f32,
}

impl Slide {
    pub(super) fn new(value: f32, now: Instant) -> Self {
        Self::with_duration(value, now, DURATION)
    }

    pub(super) fn with_duration(value: f32, now: Instant, duration: f32) -> Self {
        Self {
            from: value,
            to: value,
            started: now,
            duration,
        }
    }

    pub(super) fn update(&mut self, to: f32, now: Instant, reduced: bool) -> (f32, bool) {
        if reduced {
            *self = Self::with_duration(to, now, self.duration);
        } else if to != self.to {
            self.from = self.sample(now).0;
            self.to = to;
            self.started = now;
        }
        self.sample(now)
    }

    fn sample(&self, now: Instant) -> (f32, bool) {
        let t = now.duration_since(self.started).as_secs_f32() / self.duration;
        if self.from == self.to || t >= 1. {
            (self.to, false)
        } else {
            (
                self.from + (self.to - self.from) * (1. - (1. - t).powi(3)),
                true,
            )
        }
    }
}

#[derive(Default)]
pub(super) struct CardSlides {
    hover: Option<Slide>,
    pin: Option<Slide>,
}

impl CardSlides {
    pub(super) fn update(
        &mut self,
        hovered: bool,
        topped: bool,
        favorite: bool,
        now: Instant,
        reduced: bool,
    ) -> (f32, f32, bool) {
        let (hover, sliding) = self
            .hover
            .get_or_insert_with(|| Slide::new(0., now))
            .update(f32::from(hovered), now, reduced);
        let right = if hovered || favorite { 32. } else { 4. };
        let (pin, moving) = if topped {
            self.pin
                .get_or_insert_with(|| Slide::new(if favorite { 32. } else { 4. }, now))
                .update(right, now, reduced)
        } else {
            self.pin = None;
            (32., false)
        };
        (hover, pin, sliding || moving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn multi_controls_move_both_ways_and_reverse_without_jumping() {
        let start = Instant::now();
        let half = start + Duration::from_millis(80);
        let mut gap = Slide::new(0., start);
        assert_eq!(gap.update(TOOLBAR_PUSH, start, false), (0., true));
        let (mid, true) = gap.update(TOOLBAR_PUSH, half, false) else {
            panic!("仍应在移动")
        };
        assert!(mid > 0. && mid < TOOLBAR_PUSH);
        assert_eq!(gap.update(0., half, false), (mid, true));
        assert_eq!(
            gap.update(0., half + Duration::from_millis(170), false),
            (0., false)
        );
    }

    #[test]
    fn pin_uses_favorite_slot_only_when_it_is_free() {
        let start = Instant::now();
        let end = start + Duration::from_millis(170);
        let mut card = CardSlides::default();
        assert_eq!(
            card.update(false, true, false, start, false),
            (0., 4., false)
        );
        assert_eq!(card.update(true, true, false, start, false), (0., 4., true));
        assert_eq!(card.update(true, true, false, end, false), (1., 32., false));
        assert_eq!(card.update(false, true, false, end, false), (1., 32., true));
        assert_eq!(
            card.update(false, true, false, end + Duration::from_millis(170), false),
            (0., 4., false)
        );
        let end = end + Duration::from_millis(170);
        assert_eq!(card.update(false, true, true, end, true), (0., 32., false));
        assert_eq!(card.update(false, true, false, end, true), (0., 4., false));
    }
}
