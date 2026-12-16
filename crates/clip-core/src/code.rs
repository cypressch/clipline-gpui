//! 剪贴板代码的保守识别。着色支持与识别规则互相独立。

mod detect;
mod highlight;
mod languages;

pub use detect::{Detection, MAX_DETECT_BYTES, detect, detect_language};
pub use highlight::{MAX_HIGHLIGHT_BYTES, highlight};
pub use languages::{LanguageInfo, language_label, languages};
