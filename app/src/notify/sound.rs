//! 扫描本地音效；输出设备和解码留给后台线程。
use rodio::{Decoder, OutputStreamBuilder, Sink, Source, buffer::SamplesBuffer};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{Cursor, Read},
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
};

const LIMIT: usize = 2 * 1024 * 1024;
pub const SILENT: &str = "none";
pub const PAPER: &str = "paper";
pub const PEG: &str = "peg";

/// 扫描两级目录，不进入子目录和符号链接；存储完整文件名以区别同干名的格式。
pub fn scan() -> BTreeMap<String, PathBuf> {
    let mut files = BTreeMap::new();
    let local = clip_store::paths::data_dir().join("sound");
    let portable = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("sound")));
    for dir in std::iter::once(local).chain(portable) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(name) = entry.file_name().into_string().ok() else {
                continue;
            };
            let ext = path
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default();
            if ["wav", "ogg", "flac"]
                .iter()
                .any(|v| ext.eq_ignore_ascii_case(v))
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                files
                    .entry(format!("file:{}", name.to_lowercase()))
                    .or_insert(path);
            }
        }
    }
    files.into_iter().take(60).collect()
}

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

struct Sample {
    channels: u16,
    rate: u32,
    pcm: Arc<[f32]>,
}
enum Command {
    Play(String, u8),
    Stop,
}
static WORKER: OnceLock<mpsc::SyncSender<Command>> = OnceLock::new();
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 总闸关闭时既停止已播放的声音，也让队列中尚未消费的播放请求失效。
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
    if !enabled && let Some(worker) = WORKER.get() {
        let _ = worker.try_send(Command::Stop);
    }
}

/// 不在 UI 线程打开声卡；零音量、无音效和关闭总闸时不启动线程。
pub fn play(key: &str, volume: u8) {
    if volume == 0 || key == SILENT || !ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(4);
        let _ = std::thread::Builder::new()
            .name("clipline-sound".into())
            .spawn(move || run(rx));
        tx
    });
    let _ = tx.try_send(Command::Play(key.to_owned(), volume.min(100)));
}

/// 准备短促的木夹轻响和纸页声；不依赖系统声音主题和额外资源文件。
fn builtin(key: &str) -> Sample {
    let rate = 22_050;
    let peg = key == PEG;
    let mut noise = 17u32;
    let mut previous = 0.0f32;
    let pcm: Vec<_> = (0..if peg { 1050 } else { 3600 })
        .map(|i| {
            let t = i as f32 / rate as f32;
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (noise as i32) as f32 / i32::MAX as f32;
            let high = n - previous;
            let low = (n + previous) * 0.5;
            previous = n;
            if peg {
                ((t * 890.0 * std::f32::consts::TAU).sin() * 0.32 + high * 0.12)
                    * (-t * 128.0).exp()
            } else {
                // 原版只有微弱的高频噪声，换成带可听中频的两段翻页轻响。
                let rustle = |age: f32, hz: f32| {
                    if age < 0.0 {
                        return 0.0;
                    }
                    let phase = std::f32::consts::TAU * age * (hz - 900.0 * age);
                    let envelope = (age * 450.0).min(1.0) * (-age * 34.0).exp();
                    envelope * (0.26 * phase.sin() + 0.20 * low + 0.05 * high)
                };
                rustle(t, 740.0) + 0.6 * rustle(t - 0.040, 520.0)
            }
        })
        .collect();
    Sample {
        channels: 1,
        rate,
        pcm: pcm.into(),
    }
}

/// 重扫时只验证当前选中的文件，不在界面线程解码。
pub fn readable(path: &std::path::Path) -> bool {
    decode(path).is_some()
}

/// 压缩输入和解码后的 PCM 都有上限；过长文件只播开头，坏文件静音。
fn decode(path: &std::path::Path) -> Option<Sample> {
    let mut input = Vec::new();
    fs::File::open(path)
        .ok()?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut input)
        .ok()?;
    if input.len() > LIMIT {
        return None;
    }
    let source = Decoder::try_from(Cursor::new(input)).ok()?;
    let (channels, rate) = (source.channels(), source.sample_rate());
    if channels == 0 || channels > 8 || !(8_000..=192_000).contains(&rate) {
        return None;
    }
    let budget = (LIMIT / size_of::<f32>() / channels as usize) * channels as usize;
    let mut pcm: Vec<_> = source.take(budget).collect();
    pcm.truncate(pcm.len() / channels as usize * channels as usize);
    (!pcm.is_empty()).then(|| Sample {
        channels,
        rate,
        pcm: pcm.into(),
    })
}

/// 只留一个在播的音效和最多三份短 PCM；磁盘变动后不继续使用旧缓存。
fn run(rx: mpsc::Receiver<Command>) {
    let mut cache: VecDeque<(
        String,
        Option<(PathBuf, u64, std::time::SystemTime)>,
        Sample,
    )> = VecDeque::new();
    let mut stream = None;
    let mut sink: Option<Sink> = None;
    loop {
        let command = match rx.recv_timeout(std::time::Duration::from_secs(4)) {
            Ok(command) => command,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                sink = None;
                stream = None;
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let Command::Play(key, volume) = command else {
            sink = None;
            continue;
        };
        if !ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
            sink = None;
            continue;
        }
        let stamp = if key == PEG || key == PAPER {
            None
        } else {
            let Some(path) = scan().remove(&key) else {
                continue;
            };
            let Ok(meta) = path.metadata() else { continue };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            Some((path, meta.len(), modified))
        };
        let sample =
            if let Some(index) = cache.iter().position(|(k, s, _)| *k == key && *s == stamp) {
                cache.remove(index).unwrap().2
            } else if let Some((path, _, _)) = &stamp {
                let Some(sample) = decode(path) else { continue };
                sample
            } else {
                builtin(&key)
            };
        cache.retain(|(k, _, _)| *k != key);
        while cache.len() >= 3
            || cache.iter().map(|(_, _, s)| s.pcm.len()).sum::<usize>() + sample.pcm.len()
                > LIMIT / size_of::<f32>()
        {
            cache.pop_front();
        }
        if ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
            if stream.is_none() {
                stream = OutputStreamBuilder::open_default_stream().ok();
            }
            if let Some(stream) = &stream {
                let next = Sink::connect_new(stream.mixer());
                next.set_volume(f32::from(volume) / 100.0);
                next.append(SamplesBuffer::new(
                    sample.channels,
                    sample.rate,
                    sample.pcm.to_vec(),
                ));
                sink = Some(next);
            }
        }
        cache.push_back((key, stamp, sample));
        // 保持 Sink 存活，换音效或静音时由 drop 停止。
        let _ = &sink;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_sound_has_an_audible_level_without_clipping() {
        let paper = builtin(PAPER);
        let peak = paper.pcm.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        let rms = (paper.pcm.iter().map(|v| v * v).sum::<f32>() / paper.pcm.len() as f32).sqrt();
        assert!(rms > 0.05, "纸页有效电平过低：{rms}");
        assert!(peak < 1.0, "纸页峰值削波：{peak}");
    }
}
