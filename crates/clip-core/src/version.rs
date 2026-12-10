//! 版本号来自工作区 Cargo.toml，经 Cargo 注入。

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CHANNEL: &str = if cfg!(debug_assertions) {
    "dev"
} else {
    "portable"
};
