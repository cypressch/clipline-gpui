//! 监听 Windows 剪贴板变化，把新增内容写入历史。
#![allow(unsafe_op_in_unsafe_fn)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use clip_core::model::{ClipItem, Kind};
use clip_store::db::{
    self,
    asset::{AssetKind, NewAsset},
};
use clip_store::history::{backfill_thumbs, load_items, reload_from_disk, store};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, GetClipboardSequenceNumber};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    RegisterClassW, TranslateMessage, WNDCLASSW,
};
use windows::core::PCWSTR;

use super::cache::{consume_suppressed, next_id, now_ms, push_item};
use super::read::{RawImage, read_bitmap, read_files, read_image, read_image_file, read_text};
use super::source::{clipboard_source, clipboard_source_path, source_details};

/// 把字符串转成以 NUL 结尾的 UTF-16，供 Win32 宽字符接口使用。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 剪贴板内容变化的消息号（WM_CLIPBOARDUPDATE）。
const WM_CLIPBOARDUPDATE: u32 = 0x031D;

static LISTENING: AtomicBool = AtomicBool::new(true);
static RESUME_SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// 恢复监听后等待下一次变化，跳过暂停期间留在剪贴板的内容。
pub fn set_clipboard_listening(enabled: bool) {
    if enabled == LISTENING.load(Ordering::Acquire) {
        return;
    }
    if enabled {
        RESUME_SEQUENCE.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Relaxed);
    }
    LISTENING.store(enabled, Ordering::Release);
}

/// 监听状态：记录上一次处理过的内容，用于去重。
struct Watcher {
    last_text: String,
    last_files: String,
    last_image_sig: u64,
}

impl Watcher {
    /// 创建空的监听状态。
    fn new() -> Self {
        Self {
            last_text: String::new(),
            last_files: String::new(),
            last_image_sig: 0,
        }
    }

    /// 读一次剪贴板并按需上绳；事件驱动与轮询兜底都调用它。
    fn poll_once(&mut self) {
        if !LISTENING.load(Ordering::Acquire) {
            return;
        }
        let baseline = RESUME_SEQUENCE.load(Ordering::Relaxed);
        if baseline != 0 && unsafe { GetClipboardSequenceNumber() } == baseline {
            return;
        }
        if let Some(files) = read_files() {
            // 文件列表：路径串相同即视为重复。
            let signature = files
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("|");
            // 自己写进剪贴板的文件列表不重复上绳。
            if consume_suppressed(&format!("file:{signature}")) {
                self.last_files = signature;
            } else if signature != self.last_files {
                self.last_files = signature.clone();
                // 复制的是「图片文件」时带上像素：资源管理器 / 截图工具只给 CF_HDROP，
                // 没有 CF_DIB，走文件分支就只剩文件名、看不到图。
                // 单选图片 → 图片卡（老行为不变）；多选时首项是图片就取首张当缩略图，
                // 卡片仍是文件卡（要留全部路径与计数），渲染时「首张铺满 + 堆叠」。
                let first_image = read_image_file(&files[..1]);
                if !LISTENING.load(Ordering::Acquire) { return; }
                let (source, source_icon, icon_uid) = source_for_item();
                if let (1, Some((payload, width, height, sig))) = (files.len(), first_image.clone())
                {
                    // 单选图片文件：老行为不变，就是一张图片卡；落盘保留原格式。
                    self.hang_image(payload, width, height, sig);
                } else {
                    let mut item = ClipItem::fresh(
                        next_id(),
                        Kind::File,
                        signature,
                        None,
                        files,
                        now_ms(),
                        None,
                        None,
                    );
                    // 多选图片：首张解码成缩略图挂到这张文件卡上（失败就退成普通文件卡）。
                    if let Some((payload, width, height, sig)) = first_image {
                        self.attach_image(&mut item, &payload, width, height);
                        self.last_image_sig = sig;
                    }
                    attach_source(&mut item, source, source_icon, icon_uid);
                    push_item(item, true, None);
                }
            }
        } else if let Some((rgba, width, height, sig)) = read_image().or_else(read_bitmap) {
            // 图片：用像素哈希去重（连续复制同一张图不重复上绳）。
            if consume_suppressed(&format!("img:{sig}")) {
                self.last_image_sig = sig;
            } else if sig != self.last_image_sig {
                // 位图没有原格式，先编成 PNG 作为「原件」，再按档位压。
                match RawImage::from_rgba(&rgba, width, height) {
                    Ok(mut payload) => {
                        payload.compress(&rgba, width, height, false, false);
                        self.hang_image(payload, width, height, sig)
                    }
                    Err(err) => {
                        eprintln!("截图编码 PNG 失败：{err}");
                        crate::hooks::notify::notice(
                            crate::hooks::notify::Class::Error,
                            "nt_image_error",
                            "",
                        );
                    }
                }
            }
        } else if let Some(text) = read_text() {
            if !text.trim().is_empty() {
                if consume_suppressed(&format!("txt:{text}")) {
                    self.last_text = text;
                } else if text != self.last_text {
                    if !LISTENING.load(Ordering::Acquire) { return; }
                    self.last_text = text.clone();
                    Self::capture_text(text, clipboard_source_path);
                }
            }
        }
    }

    fn capture_text(text: String, source_path: impl FnOnce() -> Option<PathBuf>) {
        let privacy = clip_store::privacy::policy();
        let sensitive = privacy.matches(&text);
        if privacy.skips(sensitive, None) { return; }
        let show_source = clip_store::settings::show_source();
        let executable = if show_source || (sensitive && privacy.needs_source()) {
            source_path()
        } else { None };
        let stem = executable.as_ref().and_then(|path| path.file_stem())
            .and_then(|stem| stem.to_str());
        if privacy.skips(sensitive, stem) {
            return;
        }
        let (source, source_icon, icon_uid) = if show_source {
            source_details(executable.as_deref())
        } else { (None, None, String::new()) };
        let mut item = ClipItem::fresh(
            next_id(),
            classify(&text),
            text,
            None,
            Vec::new(),
            now_ms(),
            None,
            None,
        );
        item.sensitive = sensitive;
        attach_source(&mut item, source, source_icon, icon_uid);
        push_item(item, true, None);
    }

    /// 把一张图落盘并挂成图片卡；剪贴板位图与图片文件两个入口共用。
    ///
    /// `payload` 里带着**原文件字节**与名字：`item.text` 就写名字（如 `xxx.jpg`），
    /// 这样它能参与现有的 `instr(lower(text))` 搜索。图片去重只看像素哈希，
    /// 不看 text（见 `push_item` 里的 `kind != Kind::Image` 分支），所以改 text 不影响去重。
    fn hang_image(&mut self, payload: RawImage, width: u32, height: u32, sig: u64) {
        if !LISTENING.load(Ordering::Acquire) { return; }
        self.last_image_sig = sig;
        let (source, source_icon, icon_uid) = source_for_item();
        let mut item = ClipItem::fresh(
            next_id(),
            Kind::Image,
            payload.name.clone(),
            None,
            Vec::new(),
            now_ms(),
            None,
            None,
        );
        self.attach_image(&mut item, &payload, width, height);
        attach_source(&mut item, source, source_icon, icon_uid);
        push_item(item, true, Some((width, height)));
    }

    /// 把一帧 RGBA 落盘（原图 + 缩略图），并把引用挂到给定卡片上。
    ///
    /// 图片卡和「多选首张是图片的文件卡」共用这一段：后者虽然 kind 是 File，
    /// 也要有 image_uid / thumb_uid，渲染层才能铺那张缩略图。落盘失败时静默（卡变成无图卡）。
    fn attach_image(&mut self, item: &mut ClipItem, payload: &RawImage, width: u32, height: u32) {
        match save_image(payload, width, height) {
            Ok((path, image_uid, thumb)) => {
                item.image_path = Some(path);
                item.image_uid = image_uid;
                if let Some((thumb_uid, thumb_rel)) = thumb {
                    item.thumb_uid = thumb_uid;
                    item.thumb_path = Some(
                        clip_store::paths::data_dir()
                            .join(thumb_rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
                    );
                }
            }
            Err(err) => {
                eprintln!("保存图片失败：{err}");
                crate::hooks::notify::notice(
                    crate::hooks::notify::Class::Error,
                    "nt_image_error",
                    "",
                );
            }
        }
    }
}

/// 启动监听线程（只启动一次）：优先事件驱动，创建失败时回退 400ms 轮询。
pub fn start() {
    // 启动前先把上次持久化的数据读进内存。
    let loaded = load_items();
    if !loaded.is_empty() {
        *store().lock().unwrap() = loaded;
    }
    std::thread::spawn(|| {
        if run_listener() {
            return;
        }
        eprintln!("剪贴板事件监听不可用，回退 400ms 轮询");
        let mut watcher = Watcher::new();
        loop {
            watcher.poll_once();
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    });
}

/// 老库里缺少缩略图的图片：首次呼出后再后台补，收起时停在当前这一小批。
pub fn start_backfill() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let mut total = 0usize;
        while total < 200 && crate::win_frame::rope_intent_shown() {
            let filled = backfill_thumbs(4);
            if filled == 0 {
                break;
            }
            total += filled;
        }
        if total > 0 {
            eprintln!("已补 {total} 张缩略图");
            reload_from_disk();
        }
        RUNNING.store(false, Ordering::Release);
    });
}

/// 消息窗口过程：只需要默认处理，剪贴板更新由消息循环直接取。
unsafe extern "system" fn listener_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// 创建消息窗口并注册剪贴板监听；成功时在本线程跑消息循环，失败返回 false。
fn run_listener() -> bool {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return false;
        };
        let class_name = wide("ClipLineClipboardListener");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(listener_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // 类名已存在（例如热重载）时忽略注册错误，继续尝试创建窗口。
        let _ = RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(wide("").as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        ) else {
            return false;
        };
        if AddClipboardFormatListener(hwnd).is_err() {
            return false;
        }
        eprintln!("剪贴板事件监听已启动");
        // 先读一次当前内容，避免启动后的第一次变化才被感知。
        let mut watcher = Watcher::new();
        watcher.poll_once();
        let mut msg = MSG::default();
        loop {
            // 0 表示 WM_QUIT，退出循环。
            if GetMessageW(&mut msg, None, 0, 0).0 == 0 {
                break;
            }
            if msg.message == WM_CLIPBOARDUPDATE {
                // 稍等一下再读：写入方往往还没释放剪贴板，太急会互相打架。
                std::thread::sleep(std::time::Duration::from_millis(40));
                watcher.poll_once();
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

/// 按内容判断文本卡类型：链接 / 颜色 / 普通文字。
fn classify(text: &str) -> Kind {
    let trimmed = text.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("www.")
    {
        Kind::Link
    } else if is_color(trimmed) {
        Kind::Color
    } else {
        Kind::Text
    }
}

/// 判断是否是 #RGB / #RRGGBB / #RRGGBBAA 形式的颜色值。
fn is_color(text: &str) -> bool {
    let Some(hex) = text.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// 来源应用：关掉「显示来源信息」时直接不采集（不取进程、不抽图标、不落盘）。
///
/// 打开时把名字 upsert 进 `source_app`，卡片只存代理键。
fn attach_source(
    item: &mut ClipItem,
    source: Option<String>,
    source_icon: Option<PathBuf>,
    icon_uid: String,
) {
    item.source = source.clone();
    item.source_icon = source_icon;
    if let Some(name) = source.as_deref() {
        if let Some(id) = db::with(|db| db.source_app_upsert(name, &icon_uid)).flatten() {
            item.source_app_id = id;
        }
    }
}

/// 取剪贴板来源；开关关着时返回空，省掉 Win32 取进程与抽图标。
fn source_for_item() -> (Option<String>, Option<PathBuf>, String) {
    if !clip_store::settings::show_source() {
        return (None, None, String::new());
    }
    clipboard_source()
}

/// 把一张图片存成内容寻址文件，返回 (绝对路径, asset.uid, 缩略图)。
///
/// 同一张图复制两次落到同一个文件（sha256 命名），表里也只占一条记录。
fn save_image(
    payload: &RawImage,
    width: u32,
    height: u32,
) -> Result<(PathBuf, String, Option<(String, String)>), String> {
    let bytes = &payload.bytes;
    let root = clip_store::paths::data_dir();
    let tier = clip_store::settings::image_compress().key();
    // 原图与缩略图在同一次拿锁里落盘：卡片只读缩略图，4K 截图的纹理内存
    // 从几十 MB 降到几百 KB。
    let registered = db::with(|db| {
        let asset = db.store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes,
                width,
                height,
                ext: &payload.ext,
                codec: &payload.codec,
                orig_bytes: payload.orig_bytes,
                orig_ext: &payload.orig_ext,
                tier,
            },
        )?;
        let thumb = clip_store::db::asset::make_thumbnail(db, &root, &asset.uid);
        Some((asset, thumb))
    })
    .flatten()
    .ok_or_else(|| "登记图片资源失败".to_string())?;
    let (asset, thumb) = registered;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    Ok((path, asset.uid, thumb))
}

#[cfg(test)]
mod privacy_tests {
    use super::*;
    use clip_store::privacy::{self, AppRule, Mode, Preferences};

    #[test]
    fn clipboard_capture_filters_before_history_and_sync_journal() {
        const CHILD: &str = "CLIPLINE_PRIVACY_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "clipboard::listener::privacy_tests::clipboard_capture_filters_before_history_and_sync_journal"])
                .env(CHILD, "1").env("CLIPLINE_DATA_DIR", dir.path()).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
            return;
        }
        let counts = || db::with(|db| {
            let conn = db.connection();
            let journal: i64 = conn.query_row("SELECT COUNT(*) FROM sync_field_change", [], |r| r.get(0)).unwrap();
            (db.count_items(), journal)
        }).unwrap();
        db::with(|db| {
            let tx = db.connection().unchecked_transaction().unwrap();
            db::sync_v2::log::activate_field(&tx, "lan").unwrap();
            tx.commit().unwrap();
        }).unwrap();
        let secret = format!("ghp_{}", "a".repeat(36));
        let mut prefs = Preferences { mode: Mode::Skip, ..Preferences::default() };
        privacy::configure(&prefs);
        Watcher::capture_text(secret.clone(), || None);
        assert_eq!(counts(), (0, 0));

        prefs.mode = Mode::Mask;
        prefs.apps.push(AppRule { executable: "Code.exe".into(), skip: true, path: None });
        privacy::configure(&prefs);
        Watcher::capture_text(secret.clone(), || Some("C:/fixture/Code.exe".into()));
        assert_eq!(counts(), (0, 0));
        Watcher::capture_text(secret.clone(), || None);
        assert_eq!(counts(), (1, 1));
        let items = clip_store::history::store().lock().unwrap();
        assert!(items[0].sensitive);
        assert_eq!(clip_store::history::full_text(items[0].id).as_deref(), Some(secret.as_str()));
    }
}
