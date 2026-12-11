use super::*;
use std::collections::HashSet;
use windows::Win32::Foundation::GlobalFree;
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

static SUMMON_TARGET: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub fn remember_target() {
    SUMMON_TARGET.store(paste_target(), std::sync::atomic::Ordering::Relaxed);
}
pub fn summon_target() -> isize {
    SUMMON_TARGET.load(std::sync::atomic::Ordering::Relaxed)
}

fn foreground() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

pub fn paste_target() -> isize {
    let target = foreground();
    let hwnd = HWND(target as _);
    if target == 0 {
        return 0;
    }
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0
        || pid == std::process::id()
        || unsafe { hwnd == GetDesktopWindow() || hwnd == GetShellWindow() }
    {
        0
    } else {
        target
    }
}

fn inject(target: isize) -> bool {
    if target == 0 || paste_target() != target {
        return false;
    }
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let up = KEYEVENTF_KEYUP;
    let mut input = Vec::with_capacity(10);
    for vk in [
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LMENU,
        VK_RMENU,
    ] {
        if unsafe { GetAsyncKeyState(vk.0 as i32) } < 0 {
            input.push(key(vk, up));
        }
    }
    input.extend([
        key(VK_LCONTROL, Default::default()),
        key(VK_V, Default::default()),
        key(VK_V, up),
        key(VK_LCONTROL, up),
    ]);
    unsafe { SendInput(&input, std::mem::size_of::<INPUT>() as i32) as usize == input.len() }
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = GlobalFree(Some(self.0));
            }
        }
    }
}
impl Block {
    fn new(bytes: &[u8]) -> Result<Self, String> {
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?);
            let ptr = GlobalLock(block.0).cast::<u8>();
            if ptr.is_null() {
                return Err("锁定剪贴板内存失败".into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            let _ = GlobalUnlock(block.0);
            Ok(block)
        }
    }
}

pub(super) fn write_formats(formats: &[(u32, &[u8])], signature: String) -> Result<(), String> {
    let mut blocks = formats
        .iter()
        .map(|(_, bytes)| Block::new(bytes))
        .collect::<Result<Vec<_>, _>>()?;
    let raw = crate::hotkey::line_hwnd();
    unsafe {
        OpenClipboard((raw != 0).then_some(HWND(raw as _))).map_err(|e| e.to_string())?;
        let _guard = ClipboardGuard;
        EmptyClipboard().map_err(|e| e.to_string())?;
        for ((format, _), block) in formats.iter().zip(&mut blocks) {
            SetClipboardData(*format, Some(HANDLE(block.0.0))).map_err(|e| e.to_string())?;
            block.0 = HGLOBAL::default();
        }
        mark_suppressed(signature);
    }
    Ok(())
}

fn text_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

pub(super) fn write_text(text: &str) -> Result<(), String> {
    write_formats(
        &[(CF_UNICODETEXT.0 as u32, &text_bytes(text))],
        format!("txt:{text}"),
    )
}

pub(super) fn write_paths(paths: &[PathBuf], text: Option<&str>) -> Result<(), String> {
    if paths.is_empty() {
        return Err("文件列表为空".into());
    }
    // DROPFILES: 20 字节头，pFiles=20，fWide=1。
    let mut drop = vec![0; 20];
    drop[0] = 20;
    drop[16] = 1;
    for path in paths {
        drop.extend(
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .flat_map(u16::to_le_bytes),
        );
    }
    drop.extend([0, 0]);
    let text = text.map(text_bytes);
    let mut formats = vec![(CF_HDROP.0 as u32, drop.as_slice())];
    if let Some(text) = &text {
        formats.push((CF_UNICODETEXT.0 as u32, text.as_slice()));
    }
    let signature = paths
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("|");
    write_formats(&formats, format!("file:{signature}"))
}

struct Payload {
    paths: Vec<PathBuf>,
    text: String,
    used: Vec<u64>,
    truncated: bool,
}
impl Payload {
    fn build(items: &[ClipItem], lookup: impl Fn(u64) -> Option<String>) -> Self {
        let mut result = Self {
            paths: vec![],
            text: String::new(),
            used: vec![],
            truncated: false,
        };
        let mut seen_paths = HashSet::new();
        let mut seen_text = HashSet::new();
        let mut remaining = 200_000;
        for item in items {
            let mut used = false;
            match item.kind {
                Kind::File if item.pending_files > 0 => continue,
                Kind::File | Kind::Image => {
                    let paths = if item.kind == Kind::Image {
                        item.image_path.iter().collect::<Vec<_>>()
                    } else {
                        item.files.iter().collect()
                    };
                    for path in paths {
                        if !path.exists() || seen_paths.contains(path) {
                            continue;
                        }
                        if result.paths.len() == 1000 {
                            result.truncated = true;
                            break;
                        }
                        seen_paths.insert(path.clone());
                        result.paths.push(path.clone());
                        used = true;
                    }
                }
                _ => {
                    if let Some(text) = lookup(item.id) {
                        if text.is_empty() || !seen_text.insert(text.clone()) {
                            continue;
                        }
                        let sep = if result.text.is_empty() { "" } else { "\n\n" };
                        if remaining <= sep.len() {
                            result.truncated = true;
                            continue;
                        }
                        let limit = remaining - sep.len();
                        let end = text
                            .char_indices()
                            .nth(limit)
                            .map_or(text.len(), |(index, _)| index);
                        result.truncated |= end < text.len();
                        let slice = &text[..end];
                        result.text.push_str(sep);
                        result.text.push_str(slice);
                        remaining -= slice.chars().count() + sep.len();
                        used = true;
                    }
                }
            }
            if used {
                result.used.push(item.id);
            }
        }
        result
    }
}

fn write_selection(items: &[ClipItem]) -> Result<(Vec<u64>, bool), String> {
    if let [item] = items {
        if item.kind == Kind::Image {
            let path = item.image_path.as_deref().ok_or("图片不存在")?;
            copy_image(path)?;
            return Ok((vec![item.id], false));
        }
    }
    let payload = Payload::build(items, full_text);
    if !payload.paths.is_empty() {
        write_paths(
            &payload.paths,
            (!payload.text.is_empty()).then_some(payload.text.as_str()),
        )?;
    } else if !payload.text.is_empty() {
        write_text(&payload.text)?;
    } else {
        return Err("没有可复制的内容".into());
    }
    Ok((payload.used, payload.truncated))
}

type Request = (Vec<u64>, bool, isize);

pub fn submit_selection(ids: Vec<u64>, paste: bool, target: isize) {
    static QUEUE: OnceLock<std::sync::mpsc::SyncSender<Request>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, recv) = std::sync::mpsc::sync_channel::<Request>(4);
        std::thread::spawn(move || {
            while let Ok((ids, paste, target)) = recv.recv() {
                apply_selection(&ids, paste, target);
            }
        });
        send
    });
    if queue.try_send((ids, paste, target)).is_err() {
        crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "merge_busy", "");
    }
}

fn apply_selection(ids: &[u64], paste: bool, target: isize) {
    let items = {
        let list = store().lock().unwrap();
        ids.iter()
            .filter_map(|id| list.iter().find(|item| item.id == *id).cloned())
            .collect::<Vec<_>>()
    };
    if items.is_empty() {
        return;
    }
    match write_selection(&items) {
        Ok((used, truncated)) => {
            let pasted = paste && inject(target);
            record_copy(&used, false);
            let label = if pasted {
                "merge_pasted"
            } else if paste {
                "merge_copy_only"
            } else {
                "merge_copied"
            };
            if truncated {
                crate::hooks::notify::notice(
                    crate::hooks::notify::Class::Copy,
                    label,
                    "内容达到上限，已截断 / Truncated",
                );
            } else {
                crate::hooks::notify::count(crate::hooks::notify::Class::Copy, label, used.len());
            }
        }
        Err(err) => crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "save_failed", err),
    }
}

#[cfg(test)]
mod tests {
    use super::Payload;
    use clip_core::model::{ClipItem, Kind};
    use std::path::PathBuf;

    fn item(id: u64, kind: Kind, files: Vec<PathBuf>) -> ClipItem {
        ClipItem::fresh(id, kind, String::new(), None, files, 0, None, None)
    }

    #[test]
    fn merge_keeps_order_and_counts_only_contributors() {
        let path = std::env::current_dir().unwrap();
        let items = [
            item(4, Kind::File, vec![path.clone(), path.clone()]),
            item(2, Kind::Text, vec![]),
            item(3, Kind::File, vec![path.clone()]),
            item(6, Kind::Text, vec![]),
            item(1, Kind::Text, vec![]),
        ];
        let payload = Payload::build(&items, |id| Some(if id == 1 { "乙" } else { "甲" }.into()));
        assert_eq!(payload.paths, vec![path]);
        assert_eq!(payload.text, "甲\n\n乙");
        assert_eq!(payload.used, [4, 2, 1]);
        assert!(!payload.truncated);
    }

    #[test]
    fn merge_truncates_at_character_boundary() {
        let payload = Payload::build(&[item(1, Kind::Text, vec![])], |_| {
            Some("甲".repeat(200_001))
        });
        assert_eq!(payload.text.chars().count(), 200_000);
        assert!(payload.truncated);
    }
}
