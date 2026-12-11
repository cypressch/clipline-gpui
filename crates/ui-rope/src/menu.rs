//! 卡片右键菜单（方案 C：一叠便签 + 卡通回形针）。
//!
//! 稿与数值出处：design/clipline-rope/menu.html、docs/IMPLEMENTATION.md 的 16.5「卡片右键菜单」。
//! 菜单模块管理模型、几何与绘制；点下去做什么由 line::LineView 的 run_menu_action 执行。

mod model;
mod view;

pub(crate) use model::{CardMenu, MenuAction, place};
pub(crate) use view::SyncMenuActivity;
