//! 分类的颜色、底栏胶囊、卡片上的分类标记，以及分类管理面板。
//!
//! 设计口径（Design Critic 2026-11-26）：八色固定、**不跟主题变**（分类色是用户数据），
//! 全部灰调低饱和，跟绳/木头/纸一个语感；胶囊跟类型胶囊同高 24、字号 11，只多一个 6px 色点；
//! 选中时整颗变成该分类色实底 + 白字；超过「胶囊上限」折成「●●● +N」，再点展开成横向滚动。

mod colors;
mod manager;
mod marks;
mod pills;

pub use colors::{CATEGORY_COLORS, DEFAULT_CATEGORY_COLOR, color_of};
pub(crate) use colors::hsv_rgb;
pub(crate) use manager::{CatRowDrag, PillDrag};
pub(crate) use marks::{DRAG_ANIM_S, DRAG_LIFT, RIGHT_HOLD_MS, RightUp, card_mark, label_content, right_up_action};
pub(crate) use pills::{add_pill, pill};
pub(crate) use marks::{MANAGER_ROW_GAP, MANAGER_ROW_H, manager_buttons, manager_row};
