//! 通知音效的设置键与默认选项。

pub const SILENT: &str = "none";
pub const PAPER: &str = "paper";
pub const PEG: &str = "peg";

#[derive(Clone, Copy)]
pub enum Cue {
    Startup,
    Copy,
    Paste,
}

impl Cue {
    /// 音效开关、选择和音量都从同一个设置快照读取。
    pub fn prefs(self, s: &clip_store::settings::Settings) -> (bool, &str, u8) {
        match self {
            Self::Startup => (s.sound_startup, &s.sound_startup_file, 60),
            Self::Copy => (s.sound_copy, &s.sound_copy_file, s.sound_copy_volume),
            Self::Paste => (s.sound_paste, &s.sound_paste_file, s.sound_paste_volume),
        }
    }

    /// 空设置用内置默认；启动和粘贴用纸页，复制用木夹。
    pub fn selection(self, value: &str) -> &str {
        if !value.is_empty() {
            return value;
        }
        match self {
            Self::Copy => PEG,
            _ => PAPER,
        }
    }
}
