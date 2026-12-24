//! 右缘单列晾衣绳的几何规格。
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Horizontal,
    Vertical,
}

impl<'de> Deserialize<'de> for Layout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "vertical" => Self::Vertical,
            _ => Self::Horizontal,
        })
    }
}

pub const WINDOW_WIDTH: f32 = 360.;
pub const CARD_LEFT: f32 = 20.;
pub const CARD_RIGHT: f32 = 330.;
pub const CARD_WIDTH: f32 = CARD_RIGHT - CARD_LEFT;
pub const ROPE_X: f32 = 334.;
pub const CLIP_LEFT: f32 = ROPE_X - 15.;
pub const CLIP_W: f32 = 34.;
pub const CLIP_H: f32 = 17.;
pub const GAP: f32 = 10.;
pub const HEADER_TOP: f32 = 16.;
pub const FILTER_TOP: f32 = 50.;
pub const CONTEXT_TOP: f32 = 85.;
pub const LIST_TOP: f32 = 96.;
pub const CONTEXT_SHIFT: f32 = 28.;
pub const CONTEXT_SECONDS: f32 = 0.18;
pub const LIST_BOTTOM: f32 = 60.;
pub const MIN_HEIGHT: f32 = 60.;
pub const MAX_HEIGHT: f32 = 176.;
pub const WHEEL_STEP: f32 = 48.;
pub const ENTER_MS: u64 = 280;
pub const EXIT_MS: u64 = 160;

pub fn bead_y(offset: f32, maximum: f32, viewport: f32) -> Option<f32> {
    (maximum > 0. && bead_travel(viewport) > 0.)
        .then(|| 8. + bead_travel(viewport) * (offset / maximum).clamp(0., 1.))
}

pub const BEAD_HEIGHT: f32 = 28.;

pub fn bead_travel(viewport: f32) -> f32 {
    (viewport - BEAD_HEIGHT - 16.).max(0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bead_reaches_both_ends_and_stays_inside_its_track() {
        assert_eq!(bead_y(0., 1000., 400.), Some(8.));
        assert_eq!(bead_y(1000., 1000., 400.), Some(400. - BEAD_HEIGHT - 8.));
        assert_eq!(bead_y(400., 0., 400.), None);
        assert_eq!(bead_y(400., 1000., 20.), None);
    }
}
