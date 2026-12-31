#[path = "mod.rs"]
mod settings;

pub use settings::{device_glyph, device_icon, observe_updates, open, open_data, open_sync, open_sync_pairing};
pub mod hooks;
