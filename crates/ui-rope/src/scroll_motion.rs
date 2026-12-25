use std::time::Instant;

/// 三次贝塞尔 (.33,.30,.67,1)，横轴线性，移动在尾段减速。
fn scroll_ease(t: f32) -> f32 {
    let u = 1. - t;
    3. * u * u * t * 0.30 + 3. * u * t * t + t.powi(3)
}

/// 连续刻度缩短过渡时间，单格仍移动同样距离。
fn wheel_duration(interval: f32) -> f32 {
    0.13 + 0.07 * ((interval - 0.02) / 0.06).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::{Instant, ScrollMotion, scroll_ease, wheel_duration};
    use std::time::Duration;

    #[test]
    fn wheel_accumulates_distance_and_home_reaches_zero() {
        let now = Instant::now();
        let mut motion = ScrollMotion::default();
        let (mut offset, mut target) = (0., 0.);
        assert!(motion.wheel((&mut offset, &mut target), -48., 800., true, now));
        assert_eq!(target, 48.);
        let next = now + Duration::from_millis(30);
        assert!(motion.advance(&mut offset, target, false, next).is_some());
        assert!(offset > 0. && offset < 48.);
        assert!(motion.wheel((&mut offset, &mut target), -48., 800., true, next));
        assert_eq!(target, 96.);
        assert!(motion.advance(&mut offset, target, false, next + Duration::from_millis(200)).is_none());
        assert_eq!(offset, 96.);
        target = 0.;
        motion.jump(&mut offset, target, true, next);
        assert!(motion.advance(&mut offset, target, false, next + Duration::from_millis(100)).is_some());
        assert!(offset > 0. && offset < 96.);
        assert!(motion.advance(&mut offset, target, false, next + Duration::from_millis(330)).is_none());
        assert_eq!(offset, 0.);
    }


    #[test]
    fn rapid_detents_shorten_the_transition() {
        assert!(wheel_duration(0.035) < wheel_duration(0.08));
        assert_eq!(wheel_duration(0.), wheel_duration(0.02));
        assert_eq!(wheel_duration(1.), wheel_duration(0.08));
    }

    #[test]
    fn wheel_bezier_settles_without_overshoot() {
        assert_eq!(scroll_ease(0.), 0.);
        assert_eq!(scroll_ease(1.), 1.);
        assert!((1..=100).all(|t| scroll_ease(t as f32 / 100.) > scroll_ease((t - 1) as f32 / 100.)));
        assert!(1. - scroll_ease(0.9) < scroll_ease(0.1));
    }
}

#[derive(Default)]
pub(super) struct ScrollMotion {
    transition: Option<(Instant, f32, f32, f32)>,
    last_wheel: Option<Instant>,
}

impl ScrollMotion {
    pub(super) fn wheel(
        &mut self, (offset, target): (&mut f32, &mut f32),
        delta: f32, limit: f32, animate: bool, now: Instant,
    ) -> bool {
        // 反向从当前纸面起步，同向连续刻度累加。
        let reversing = (*target - *offset) * delta > 0.;
        let base = if reversing { *offset } else { *target };
        let next = (base - delta).clamp(0., limit);
        if next == *target { return false; }
        if animate {
            let interval = self.last_wheel.replace(now).filter(|_| !reversing)
                .map_or(0.08, |last| now.saturating_duration_since(last).as_secs_f32());
            self.transition = Some((now, *offset, next, wheel_duration(interval)));
        } else {
            *offset = next;
            *self = Self::default();
        }
        *target = next;
        true
    }

    /// 回到绳首与卡片定位共用同一条贝塞尔曲线。
    pub(super) fn jump(&mut self, offset: &mut f32, target: f32, animate: bool, now: Instant) {
        *self = Self::default();
        if animate && (*offset - target).abs() > 0.5 {
            self.transition = Some((now, *offset, target, 0.32));
        } else {
            *offset = target;
        }
    }

    /// 仅在过渡尚未结束时返回夹子的轻摆量。
    pub(super) fn advance(&mut self, offset: &mut f32, target: f32, reduced: bool, now: Instant) -> Option<f32> {
        let (start, from, to, duration) = self.transition?;
        if target != to || *offset == target {
            *offset = target;
            self.transition = None;
            return None;
        }
        let t = (now.saturating_duration_since(start).as_secs_f32() / duration).min(1.);
        if reduced || t >= 1. {
            *offset = target;
            self.transition = None;
            return None;
        }
        let previous = *offset;
        *offset = from + (target - from) * scroll_ease(t);
        Some(((*offset - previous) * 0.15).clamp(-2.5, 2.5) * (1. - t))
    }
}
