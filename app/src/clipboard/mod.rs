//! 剪贴板监听：文本 / 图片 / 文件三类。
//!
//! 默认用 AddClipboardFormatListener 事件驱动（失败回退 400ms 轮询），优先级为「文件列表 → 图片 → 文本」：
//! - 文件：CF_HDROP 读路径列表；只有一张图片文件时按图片处理（解码文件，见 read_image_file）；
//! - 图片：CF_DIB 解码成 RGBA 后按内容指纹落盘到 ClipLineData/data/images/；
//! - 文本：CF_UNICODETEXT。
//!
//! 落库：每次变化只往 SQLite 写一行（去重靠内容指纹索引），不再全量重写 JSON。
#![allow(unsafe_op_in_unsafe_fn)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, GetDIBits, GetObjectW, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage,
    HWND_MESSAGE, MSG, WNDCLASSW,
};
use std::os::windows::ffi::OsStrExt;

use crate::storage;
use crate::storage::db;
use crate::storage::db::asset::{AssetKind, NewAsset};

mod organize;
mod source;
mod text;
use source::clipboard_source;
// 全文按需读取与搜索放到 text.rs，这里继续对外 re-export，调用方路径不变。
pub use organize::{
    assign_category, categories, category_counts, create_category, delete_category, note_of,
    reorder_categories, set_note, update_category,
};
pub use text::{backfill_thumbs, full_text, preview_text, search_ids};
use text::cache_text;

// 数据模型已下沉到 storage 层；这里继续对外 re-export，其他模块路径不变。
pub use crate::storage::model::{ClipItem, Kind};

/// 全局内存列表；界面线程读，监听线程写。
static STORE: OnceLock<Arc<Mutex<Vec<ClipItem>>>> = OnceLock::new();
/// 生成 id 用的递增序号。
static SEQ: Mutex<u64> = Mutex::new(0);
/// 本程序自己写剪贴板时记录的签名，监听线程看到同样的内容会跳过，避免自我循环。
static SUPPRESSED: Mutex<Option<String>> = Mutex::new(None);

/// 记录一次「自己写的剪贴板」签名。
fn mark_suppressed(key: String) {
    *SUPPRESSED.lock().unwrap() = Some(key);
}

/// 如果给定签名正是自己刚写的，消费掉并返回 true。
fn consume_suppressed(key: &str) -> bool {
    let mut guard = SUPPRESSED.lock().unwrap();
    if guard.as_deref() == Some(key) {
        *guard = None;
        true
    } else {
        false
    }
}

/// 取出全局列表。
pub fn store() -> &'static Arc<Mutex<Vec<ClipItem>>> {
    STORE.get_or_init(|| Arc::new(Mutex::new(Vec::new())))
}

/// 图片路径代数：重压换过落盘文件后 +1，绳子窗口靠它发现「路径得重解」。
static ASSET_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 当前路径代数。
pub fn asset_epoch() -> u64 {
    ASSET_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

/// 按 `asset` 表把内存里的图片路径重解一遍（重压换文件后调）。
///
/// 重压在后台改的是 `asset.rel_path`，内存里还挂着旧路径：不重解的话卡片会指向
/// 刚被删掉的文件（显示失效、预览也打不开），得重启才对得上。
pub fn refresh_asset_paths() {
    let root = storage::data_dir();
    let Some(map) = db::with(|db| db.asset_paths()) else {
        return;
    };
    let mut list = store().lock().unwrap();
    for item in list.iter_mut() {
        if !item.image_uid.is_empty() {
            item.image_path = map
                .get(&item.image_uid)
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
        if !item.thumb_uid.is_empty() {
            item.thumb_path = map
                .get(&item.thumb_uid)
                .map(|rel| root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
    }
    drop(list);
    ASSET_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// 生成一个唯一 id。
fn next_id() -> u64 {
    let mut seq = SEQ.lock().unwrap();
    *seq += 1;
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    millis * 1000 + (*seq % 1000)
}

/// 把字符串转成以 NUL 结尾的 UTF-16，供 Win32 宽字符接口使用。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 剪贴板内容变化的消息号（WM_CLIPBOARDUPDATE）。
const WM_CLIPBOARDUPDATE: u32 = 0x031D;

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
                    let (source, source_icon, icon_uid) = source_for_item();
                    if let (1, Some((payload, width, height, sig))) = (files.len(), first_image.clone()) {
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
                            crate::notify::notice(crate::notify::Class::Error, "nt_image_error", "");
                        }
                    }
                }
            } else if let Some(text) = read_text() {
                if !text.trim().is_empty() {
                    if consume_suppressed(&format!("txt:{text}")) {
                        self.last_text = text;
                    } else if text != self.last_text {
                        self.last_text = text.clone();
                        let (source, source_icon, icon_uid) = source_for_item();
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
                        attach_source(&mut item, source, source_icon, icon_uid);
                        push_item(item, true, None);
                    }
                }
            }
        }

    /// 把一张图落盘并挂成图片卡；剪贴板位图与图片文件两个入口共用。
    ///
    /// `payload` 里带着**原文件字节**与名字：`item.text` 就写名字（如 `xxx.jpg`），
    /// 这样它能参与现有的 `instr(lower(text))` 搜索。图片去重只看像素哈希，
    /// 不看 text（见 `push_item` 里的 `kind != Kind::Image` 分支），所以改 text 不影响去重。
    fn hang_image(&mut self, payload: RawImage, width: u32, height: u32, sig: u64) {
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
                        storage::data_dir()
                            .join(thumb_rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
                    );
                }
            }
            Err(err) => {
                eprintln!("保存图片失败：{err}");
                crate::notify::notice(crate::notify::Class::Error, "nt_image_error", "");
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
    // 老库里的图片还没有缩略图：后台补一批（不挡首帧），补完让界面重取一次列表。
    std::thread::spawn(|| {
        let filled = backfill_thumbs(200);
        if filled > 0 {
            eprintln!("已补 {filled} 张缩略图");
            reload_from_disk();
        }
    });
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

/// 打开剪贴板并独占；被其它程序短暂占用时重试几次，避免读取失败。
fn open_clipboard_retry() -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}


/// 把一条记录插入列表：同类型同内容去重并置顶，上限按设置。
fn push_item(mut item: ClipItem, from_copy: bool, image_size: Option<(u32, u32)>) {
    let mut list = store().lock().unwrap();
    // 与最前面一条完全相同：什么都不做，避免重启后把同一内容重新插一遍。
    // 比指纹而不是比摘要：两条长文本可能前 160 字相同。
    let incoming_hash = crate::storage::model::content_hash(item.kind, &item.text);
    // 图片卡的 text 恒为空，指纹全相同；图片去重只看像素哈希（poll_once 里已比过），
    // 这里再按指纹比一次会直接把「连续复制的第二张图」整条丢掉。
    if item.kind != Kind::Image {
        if let Some(front) = list.iter().find(|item| item.topped_at.is_none()) {
            if front.kind == item.kind && front.content_hash == incoming_hash {
                return;
            }
        }
    }
    // 文本类按内容指纹去重；旧行和侧表随新行一起提交。
    let mut duplicate = None;
    if item.kind != Kind::Image {
        if let Some((old_id, pinned, topped_at)) = db::with(|db| db.find_duplicate(item.kind, &item.text)).flatten() {
            // 去重时保留原来的收藏状态与粘贴次数。
            item.pinned = pinned;
            item.topped_at = topped_at;
            if let Some(previous) = list.iter().find(|existing| existing.id == old_id) {
                item.paste_count = previous.paste_count;
                item.last_pasted_at = previous.last_pasted_at;
            }
            duplicate = Some(old_id);
        }
    }
    // 日志只记录类型与规模，不落剪贴板原文。
    let size = match item.kind {
        Kind::Image => "1 张".to_string(),
        Kind::File => format!("{} 个", item.files.len()),
        _ => format!("{} 字", item.text.chars().count()),
    };
    println!("CLIP+ {:?} {}", item.kind, size);
    // 先入库（id/uid 以库为准），再更新内存；入库失败就只用内存，别把卡片弄丢。
    // 全文只进库与缓存，内存列表拿摘要（P2 内存瘦身）。
    let full_text = item.text.clone();
    let saved = matches!(db::with(|db| match duplicate {
        Some(old) => db.replace_duplicate(old, &mut item, &full_text),
        None => db.insert_item(&mut item, &full_text),
    }), Some(Ok(())));
    if saved {
        if let Some(old) = duplicate { list.retain(|existing| existing.id != old); }
        cache_text(item.id, &full_text);
        if from_copy { crate::notify::copied(&item, image_size); }
    } else {
        eprintln!("卡片入库失败，仅保留在内存：{}", item.id);
        crate::notify::notice(crate::notify::Class::Error, "nt_write_error", "");
        if duplicate.is_some() { return; }
    }
    let at = list.partition_point(|other| item_order(other) <= item_order(&item));
    list.insert(at, item);
    // 保留期清理 + 上限淘汰：库与内存同步减（0 = 不限制，两种情况都不删）。
    let settings = storage::load_settings().0;
    let mut removed = db::with(|db| db.prune(settings.retention_days)).unwrap_or_default();
    if let Some(limit) = settings.max_items() {
        removed.extend(db::with(|db| db.trim(limit)).unwrap_or_default());
    }
    if !removed.is_empty() {
        list.retain(|existing| !removed.contains(&existing.id));
    }
}

/// 当前 Unix 毫秒时间戳。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 从库里读出全部卡片（新的在前）；库打不开时返回空列表。
///
/// 只装索引层（摘要）：1w 条进驻约 3MB，全文留在库里按需取。
pub fn load_items() -> Vec<ClipItem> {
    let items = db::with(|db| db.load_items()).unwrap_or_default();
    eprintln!(
        "内存列表 {} 条，摘要与字段估算 {} KB",
        items.len(),
        items_footprint(&items) / 1024
    );
    items
}

/// 估算列表在内存里的占用（结构体 + 各字段容量），给「内存瘦身」验收用。
fn items_footprint(items: &[ClipItem]) -> usize {
    items
        .iter()
        .map(|item| {
            std::mem::size_of::<ClipItem>()
                + item.text.capacity()
                + item.uid.capacity()
                + item.thumb_uid.capacity()
                + item.image_uid.capacity()
                + item.source.as_ref().map(String::capacity).unwrap_or(0)
                + item.note.as_ref().map(String::capacity).unwrap_or(0)
                + item
                    .source_icon
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .image_path
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .thumb_path
                    .as_ref()
                    .map(|path| path.as_os_str().len())
                    .unwrap_or(0)
                + item
                    .files
                    .iter()
                    .map(|path| path.as_os_str().len() + std::mem::size_of::<std::path::PathBuf>())
                    .sum::<usize>()
        })
        .sum()
}


/// 迁移导入 / 外部改动后重新从库装载内存列表；界面线程调用即可。
pub fn reload_from_disk() {
    let loaded = load_items();
    *store().lock().unwrap() = loaded;
}

/// 读取文件列表（CF_HDROP）；没有文件时返回 None。
fn read_files() -> Option<Vec<PathBuf>> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_HDROP.0 as u32) {
            Ok(handle) => {
                let drop = HDROP(handle.0);
                // 0xFFFFFFFF 表示查询文件数量。
                let count = DragQueryFileW(drop, 0xFFFF_FFFF, None);
                let mut files = Vec::new();
                for index in 0..count {
                    let len = DragQueryFileW(drop, index, None) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buffer = vec![0u16; len + 1];
                    let written = DragQueryFileW(drop, index, Some(&mut buffer));
                    if written > 0 {
                        files.push(PathBuf::from(String::from_utf16_lossy(
                            &buffer[..written as usize],
                        )));
                    }
                }
                if files.is_empty() { None } else { Some(files) }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result
    }
}

/// 一张要落盘的图片：**字节** + 扩展名 + 给搜索用的名字。
///
/// 为什么留字节：主人要求「图片落盘保留原格式」。
/// - 剪贴板里是文件（CF_HDROP）→ 读原文件字节，jpg 还是 jpg；
/// - 剪贴板里只有位图（CF_DIB / CF_BITMAP，截图、复制像素）→ **没有原格式可留**，
///   编码成 PNG，名字叫「剪贴板图片.png」。
///
/// 落盘前会按设置里的档位重编码（见 `storage::compress`）：能压小的换 WebP，
/// 压不动的保留原字节。`name` 始终是用户看到的名字，跟实际落盘格式无关。
#[derive(Clone)]
pub struct RawImage {
    /// 落盘用的字节。
    pub bytes: Vec<u8>,
    /// 扩展名（小写、不带点）。
    pub ext: String,
    /// 卡片正文（`item.text` / `preview`）：文件名带扩展名，例如 `xxx.jpg`。
    pub name: String,
    /// 压缩态：kept / lossless / lossy。
    pub codec: String,
    /// 压缩前的字节数（没压 org 0）。
    pub orig_bytes: u64,
    /// 压缩前的扩展名（没压为空）。
    pub orig_ext: String,
}

impl RawImage {
    /// 用法：剪贴板给了一个图片文件——保留原字节，扩展名跟文件名走。
    ///
    /// 扩展名不认（或没有）时用 `image::guess_format` 嗅一下，再不行当 png 处理。
    pub fn from_file(path: &std::path::Path, bytes: Vec<u8>) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "剪贴板图片.png".to_string());
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .filter(|ext| crate::clipboard::is_image_ext(ext))
            .or_else(|| {
                image::guess_format(&bytes).ok().and_then(|format| {
                    format.extensions_str().first().map(|ext| ext.to_string())
                })
            })
            .unwrap_or_else(|| "png".to_string());
        Self {
            bytes,
            ext,
            name,
            codec: storage::compress::Codec::Kept.key().to_string(),
            orig_bytes: 0,
            orig_ext: String::new(),
        }
    }

    /// 用法：剪贴板只给了位图（截图 / 复制像素）——编成 PNG，名字固定为「剪贴板图片.png」。
    pub fn from_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Self, String> {
        let bytes = encode_png(rgba, width, height)?;
        Ok(Self {
            bytes,
            ext: "png".to_string(),
            name: "剪贴板图片.png".to_string(),
            codec: storage::compress::Codec::Kept.key().to_string(),
            orig_bytes: 0,
            orig_ext: String::new(),
        })
    }

    /// 按当前档位就地重编码；用不上就保持原样（只把压缩态记成 kept）。
    ///
    /// `rgba` 是已解码像素，`animated` 只对 GIF 有意义。名字不改——卡片上还是用户
    /// 原来看见的那串文件名，格式行另按实际落盘格式显示。
    fn compress(&mut self, rgba: &[u8], width: u32, height: u32, sixteen_bit: bool, animated: bool) {
        const KNOWN: [&str; 7] = ["png", "bmp", "gif", "jpg", "jpeg", "jfif", "webp"];
        let Some(ext) = KNOWN.iter().copied().find(|known| *known == self.ext) else {
            return;
        };
        let tier = storage::image_compress();
        let Some(out) = storage::compress::compress(
            rgba,
            width,
            height,
            ext,
            &self.bytes,
            tier,
            sixteen_bit,
            animated,
        ) else {
            self.codec = storage::compress::Codec::Kept.key().to_string();
            self.orig_bytes = 0;
            self.orig_ext.clear();
            return;
        };
        self.orig_bytes = self.bytes.len() as u64;
        self.orig_ext = std::mem::take(&mut self.ext);
        self.bytes = out.bytes;
        self.ext = out.ext.to_string();
        self.codec = out.codec.key().to_string();
    }
}

/// 读取「图片文件」（资源管理器里复制的图片、截图工具导出的临时 png）。
///
/// 这类内容在剪贴板里只有 CF_HDROP、没有 CF_DIB，必须自己读文件，
/// 否则一张图会被当成文件卡，绳上只剩文件名。
/// 返回（要落盘的图片、宽、高、像素哈希）——像素哈希给去重用。
fn read_image_file(files: &[PathBuf]) -> Option<(RawImage, u32, u32, u64)> {
    if files.len() != 1 || !is_image_path(&files[0]) {
        return None;
    }
    let bytes = std::fs::read(&files[0]).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?;
    let sixteen_bit = is_sixteen_bit(decoded.color());
    let decoded = decoded.to_rgba8();
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let rgba = decoded.into_raw();
    let signature = hash_image(&rgba);
    // 去重照旧按像素哈希；落盘字节按档位压过（JPEG 在无损档仍然原样存）。
    let mut payload = RawImage::from_file(&files[0], bytes);
    let animated = payload.ext == "gif" && storage::compress::gif_is_animated(&payload.bytes);
    payload.compress(&rgba, width, height, sixteen_bit, animated);
    Some((payload, width, height, signature))
}

/// 这个颜色类型是不是超过 8bit（转 WebP 会掉色深）。
fn is_sixteen_bit(color: image::ColorType) -> bool {
    matches!(
        color,
        image::ColorType::L16
            | image::ColorType::La16
            | image::ColorType::Rgb16
            | image::ColorType::Rgba16
    )
}

/// 按扩展名先筛一遍，免得把几百 MB 的视频当图片读进内存。
fn is_image_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| is_image_ext(&ext))
}

/// 这个扩展名是不是当图片处理（前后两处共用一份清单）。
fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "jfif" | "avif"
    )
}

/// 读取剪贴板图片（CF_DIB，仅支持 BI_RGB 的 24/32 位），返回 RGBA 像素与尺寸。
fn read_image() -> Option<(Vec<u8>, u32, u32, u64)> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_DIB.0 as u32) {
            Ok(handle) => {
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                let pointer = GlobalLock(hglobal) as *const u8;
                let parsed = if pointer.is_null() || size < 40 {
                    None
                } else {
                    let bytes = std::slice::from_raw_parts(pointer, size);
                    decode_dib(bytes)
                };
                let _ = GlobalUnlock(hglobal);
                parsed
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result.map(|(rgba, w, h)| {
            let signature = hash_image(&rgba);
            (rgba, w, h, signature)
        })
    }
}

/// 读取 CF_BITMAP（不提供 CF_DIB 的程序，例如 .NET 的 Clipboard.SetImage）。
/// 用 GetDIBits 转成 32 位自上而下的 RGBA。
fn read_bitmap() -> Option<(Vec<u8>, u32, u32, u64)> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let result = match GetClipboardData(CF_BITMAP.0 as u32) {
            Ok(handle) => {
                let bitmap_handle = HBITMAP(handle.0);
                let mut bitmap = BITMAP::default();
                let read = GetObjectW(
                    HGDIOBJ(bitmap_handle.0),
                    std::mem::size_of::<BITMAP>() as i32,
                    Some(&mut bitmap as *mut _ as *mut core::ffi::c_void),
                );
                if read == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
                    None
                } else {
                    let width = bitmap.bmWidth;
                    let height = bitmap.bmHeight;
                    let dc = CreateCompatibleDC(None);
                    if dc.is_invalid() {
                        None
                    } else {
                        let old = SelectObject(dc, HGDIOBJ(bitmap_handle.0));
                        // 负高度表示自上而下，直接得到 BGRA 顺序。
                        let mut info = BITMAPINFO::default();
                        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        info.bmiHeader.biWidth = width;
                        info.bmiHeader.biHeight = -height;
                        info.bmiHeader.biPlanes = 1;
                        info.bmiHeader.biBitCount = 32;
                        info.bmiHeader.biCompression = BI_RGB.0;
                        let mut buffer = vec![0u8; (width * height * 4) as usize];
                        let lines = GetDIBits(
                            dc,
                            bitmap_handle,
                            0,
                            height as u32,
                            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                            &mut info,
                            DIB_RGB_COLORS,
                        );
                        SelectObject(dc, old);
                        let _ = DeleteDC(dc);
                        if lines == 0 {
                            None
                        } else {
                            // BGRA 转 RGBA；位图通常没有 alpha，统一置为不透明。
                            let mut rgba = vec![0u8; buffer.len()];
                            for index in (0..buffer.len()).step_by(4) {
                                rgba[index] = buffer[index + 2];
                                rgba[index + 1] = buffer[index + 1];
                                rgba[index + 2] = buffer[index];
                                rgba[index + 3] = 255;
                            }
                            Some((rgba, width as u32, height as u32))
                        }
                    }
                }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        result.map(|(rgba, width, height)| {
            let signature = hash_image(&rgba);
            (rgba, width, height, signature)
        })
    }
}

/// 对像素做一次简单哈希，用于连续复制同一张图时去重。
fn hash_image(rgba: &[u8]) -> u64 {
    let mut hash = 1469598103934665603u64;
    for byte in rgba.iter().step_by(97) {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

/// 解析 BITMAPINFOHEADER + 像素，返回 RGBA（只支持 24/32 位 BI_RGB）。
fn decode_dib(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let read_u32 = |offset: usize| -> Option<u32> {
        bytes.get(offset..offset + 4)
            .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
    };
    let read_i32 = |offset: usize| -> Option<i32> {
        bytes.get(offset..offset + 4)
            .map(|slice| i32::from_le_bytes(slice.try_into().unwrap()))
    };
    let read_u16 = |offset: usize| -> Option<u16> {
        bytes.get(offset..offset + 2)
            .map(|slice| u16::from_le_bytes(slice.try_into().unwrap()))
    };
    let header_size = read_u32(0)? as usize;
    if header_size < 40 {
        return None;
    }
    let width = read_i32(4)?;
    let height = read_i32(8)?;
    let bit_count = read_u16(14)?;
    let compression = read_u32(16)?;
    if width <= 0 || height == 0 || (bit_count != 24 && bit_count != 32) || compression != 0 {
        return None;
    }
    let w = width as usize;
    let h = height.unsigned_abs() as usize;
    let top_down = height < 0;
    let stride = ((w * bit_count as usize + 31) / 32) * 4;
    let offset = header_size;
    if bytes.len() < offset + stride * h {
        return None;
    }
    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let src = &bytes[offset + src_row * stride..offset + src_row * stride + w * (bit_count as usize / 8)];
        let dst = &mut rgba[row * w * 4..(row + 1) * w * 4];
        for column in 0..w {
            let base = column * (bit_count as usize / 8);
            dst[column * 4] = src[base + 2];
            dst[column * 4 + 1] = src[base + 1];
            dst[column * 4 + 2] = src[base];
            dst[column * 4 + 3] = if bit_count == 32 { src[base + 3] } else { 255 };
            // 有些程序给的 32 位 DIB 全 0 alpha，这里兜底成不透明。
            if dst[column * 4 + 3] == 0 {
                dst[column * 4 + 3] = 255;
            }
        }
    }
    Some((rgba, width as u32, height.unsigned_abs()))
}

/// 把 RGBA 编码成 PNG 字节（按内容指纹落盘前先拿到字节）。
///
/// 实际实现在 `storage::compress`：压缩器与摄取两处共用一份编码参数。
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    storage::compress::encode_png(rgba, width, height)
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
    let root = storage::data_dir();
    let tier = storage::image_compress().key();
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
        let thumb = crate::storage::db::asset::make_thumbnail(db, &root, &asset.uid);
        Some((asset, thumb))
    })
    .flatten()
    .ok_or_else(|| "登记图片资源失败".to_string())?;
    let (asset, thumb) = registered;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    Ok((path, asset.uid, thumb))
}

/// 读取剪贴板文本；没有文本或打不开剪贴板时返回 None。
fn read_text() -> Option<String> {
    if !open_clipboard_retry() {
        return None;
    }
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT.0 as u32);
        let text = match handle {
            Ok(handle) => {
                let hglobal = HGLOBAL(handle.0);
                let pointer = GlobalLock(hglobal) as *const u16;
                if pointer.is_null() {
                    None
                } else {
                    let mut len = 0usize;
                    while *pointer.add(len) != 0 && len < 1_000_000 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(pointer, len);
                    let value = String::from_utf16_lossy(slice);
                    let _ = GlobalUnlock(hglobal);
                    Some(value)
                }
            }
            Err(_) => None,
        };
        let _ = CloseClipboard();
        text
    }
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
/// 把文本写回剪贴板（点击文字 / 链接 / 颜色卡）。
pub fn copy_text(text: &str) -> Result<(), String> {
    unsafe {
        OpenClipboard(None).map_err(|err| format!("打开剪贴板失败：{err}"))?;
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)
            .map_err(|err| format!("分配剪贴板内存失败：{err}"))?;
        let pointer = GlobalLock(handle) as *mut u16;
        if pointer.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len());
        let _ = GlobalUnlock(handle);
        SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(handle.0)))
            .map_err(|err| format!("写入剪贴板失败：{err}"))?;
        let _ = CloseClipboard();
    }
    // 自己写的内容不让监听线程再挂一张卡。
    mark_suppressed(format!("txt:{text}"));
    Ok(())
}

/// 把文件列表写回剪贴板（点击文件卡），使用 CF_HDROP。
pub fn copy_files(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    // 拼成「路径\0路径\0\0」的宽字符序列。
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let header = std::mem::size_of::<DROPFILES>();
    unsafe {
        OpenClipboard(None).map_err(|err| format!("打开剪贴板失败：{err}"))?;
        let _ = EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, header + wide.len() * 2)
            .map_err(|err| format!("分配剪贴板内存失败：{err}"))?;
        let base = GlobalLock(handle) as *mut u8;
        if base.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }
        let drop = DROPFILES {
            pFiles: header as u32,
            pt: POINT::default(),
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::write(base as *mut DROPFILES, drop);
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, base.add(header), wide.len() * 2);
        let _ = GlobalUnlock(handle);
        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(handle.0)))
            .map_err(|err| format!("写入文件列表失败：{err}"))?;
        let _ = CloseClipboard();
    }
    let signature = paths
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("|");
    mark_suppressed(format!("file:{signature}"));
    Ok(())
}

/// 把图片写回剪贴板（点击图片卡）：从落盘文件读回（PNG / JPEG / WebP 都认），编码成 CF_DIB。
pub fn copy_image(path: &std::path::Path) -> Result<(), String> {
    let image = image::open(path)
        .map_err(|err| format!("读取图片失败：{err}"))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("图片尺寸为 0".to_string());
    }
    // 先拼 40 字节的 BITMAPINFOHEADER，再按 BGRA、自下而上排列像素。
    let mut dib = Vec::with_capacity(40 + (width * height * 4) as usize);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(width * height * 4).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for y in (0..height).rev() {
        for x in 0..width {
            let pixel = image.get_pixel(x, y);
            dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    unsafe {
        OpenClipboard(None).map_err(|err| format!("打开剪贴板失败：{err}"))?;
        let _ = EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, dib.len())
            .map_err(|err| format!("分配剪贴板内存失败：{err}"))?;
        let pointer = GlobalLock(handle) as *mut u8;
        if pointer.is_null() {
            let _ = CloseClipboard();
            return Err("锁定剪贴板内存失败".to_string());
        }
        std::ptr::copy_nonoverlapping(dib.as_ptr(), pointer, dib.len());
        let _ = GlobalUnlock(handle);
        SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(handle.0)))
            .map_err(|err| format!("写入图片失败：{err}"))?;
        let _ = CloseClipboard();
    }
    let signature = hash_image(image.as_raw());
    mark_suppressed(format!("img:{signature}"));
    Ok(())
}
/// 记一次粘贴（卡片被复制回剪贴板）：库里 +1，内存同步。
pub fn record_copy(ids: &[u64], promote: bool) {
    let mut list = store().lock().unwrap();
    let now = db::now_ms();
    db::with(|db| {
        for &id in ids.iter().rev() {
            if let Some(item) = list.iter_mut().find(|item| item.id == id) {
                match db.bump_paste(id, promote, now) {
                    Ok(affected) => {
                        item.paste_count += 1;
                        item.last_pasted_at = Some(now);
                        if promote && affected != 0 {
                            item.ts = db.item_ts(id).unwrap_or(item.ts);
                        }
                    }
                    Err(err) => eprintln!("保存复制记录失败：{err}"),
                }
            }
        }
    });
    if promote { sort_items(&mut list); }
}

fn item_order(item: &ClipItem) -> (bool, Option<i64>, std::cmp::Reverse<i64>, std::cmp::Reverse<u64>) {
    (item.topped_at.is_none(), item.topped_at, std::cmp::Reverse(item.ts), std::cmp::Reverse(item.id))
}

pub(crate) fn sort_items(items: &mut [ClipItem]) {
    items.sort_unstable_by_key(item_order);
}

/// 库提交成功后再更新绳上的同一份快照。
pub fn set_topped_many(ids: &[u64], topped: bool) -> Option<usize> {
    let mut list = store().lock().unwrap();
    let ids: Vec<_> = list.iter().filter(|item| ids.contains(&item.id)
        && item.topped_at.is_some() != topped && !item.uid.is_empty()).map(|item| item.id).collect();
    if ids.is_empty() { return Some(0); }
    let at = match db::with(|db| db.set_topped(&ids, topped)) {
        Some(Ok(at)) => at,
        Some(Err(err)) => { eprintln!("保存置顶失败：{err}"); return None; }
        None => return None,
    };
    for item in list.iter_mut().filter(|item| ids.contains(&item.id)) {
        item.topped_at = at;
    }
    sort_items(&mut list);
    Some(ids.len())
}

/// 来源应用：关掉「显示来源信息」时直接不采集（不取进程、不抽图标、不落盘）。
///
/// 打开时把名字 upsert 进 `source_app`，卡片只存代理键。
fn attach_source(item: &mut ClipItem, source: Option<String>, source_icon: Option<PathBuf>, icon_uid: String) {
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
    if !storage::show_source() {
        return (None, None, String::new());
    }
    clipboard_source()
}

/// 拖入上绳：把一批已存在的文件直接记成文件卡；没有有效路径时返回 false。
pub fn add_files(paths: &[PathBuf]) -> bool {
    let files: Vec<PathBuf> = paths
        .iter()
        .filter(|path| path.exists())
        .cloned()
        .collect();
    if files.is_empty() {
        return false;
    }
    let text = files
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("
");
    push_item(ClipItem::fresh(
        next_id(),
        Kind::File,
        text,
        None,
        files,
        now_ms(),
        None,
        None,
    ), false, None);
    true
}

/// 批量删除若干条记录并持久化（多选删除）。
pub fn remove_items(ids: &[u64]) {
    db::with(|db| db.delete_ids(ids));
    let mut list = store().lock().unwrap();
    list.retain(|item| !ids.contains(&item.id));
}

/// 批量设置收藏状态并落库（多选收藏）。
pub fn set_pinned_many(ids: &[u64], pinned: bool) {
    db::with(|db| db.set_pinned(ids, pinned));
    let mut list = store().lock().unwrap();
    for item in list.iter_mut() {
        if ids.contains(&item.id) {
            item.pinned = pinned;
        }
    }
}

/// 用给定列表整体替换内存列表并落库（整理 / 撤销）。
pub fn replace_items(mut items: Vec<ClipItem>) {
    sort_items(&mut items);
    db::with(|db| db.replace_all(&items));
    *store().lock().unwrap() = items;
}

/// 从列表中移除一条记录并落库（悬停 ✕）。
pub fn remove_item(id: u64) {
    db::with(|db| db.delete_ids(&[id]));
    let mut list = store().lock().unwrap();
    let before = list.len();
    list.retain(|item| item.id != id);
    if list.len() != before { crate::notify::count(crate::notify::Class::Result, "nt_deleted", 1); }
}

/// 切换某条记录的收藏状态并落库（悬停 ☆），返回切换后的状态。
pub fn toggle_pin(id: u64) -> bool {
    let mut pinned = false;
    {
        let mut list = store().lock().unwrap();
        if let Some(item) = list.iter_mut().find(|item| item.id == id) {
            item.pinned = !item.pinned;
            pinned = item.pinned;
        }
    }
    db::with(|db| db.set_pinned(&[id], pinned));
    if pinned { crate::notify::count(crate::notify::Class::Result, "nt_pinned", 1); }
    else { crate::notify::notice(crate::notify::Class::Result, "nt_unpinned", ""); }
    pinned
}
/// 读取剪贴板当前所有者窗口的进程名（去掉扩展名）和它的应用图标。
/// 双击编辑后更新某条记录的文本内容并落库（摘要与去重指纹一起刷新）。
///
/// 库里与缓存里存全文，内存列表只更新摘要（P2：内存不留全文）。
pub fn update_text(id: u64, text: String) {
    db::with(|db| db.update_text(id, &text));
    cache_text(id, &text);
    let short = preview_text(&text);
    let hash = crate::storage::model::content_hash(
        // 类型不变，取列表里的类型算指纹。
        store()
            .lock()
            .ok()
            .and_then(|list| list.iter().find(|item| item.id == id).map(|item| item.kind))
            .unwrap_or(Kind::Text),
        &text,
    );
    let mut list = store().lock().unwrap();
    if let Some(item) = list.iter_mut().find(|item| item.id == id) {
        item.text = short;
        item.content_hash = hash;
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 临时目录里的测试文件，进程结束不强求清理（系统盘 TMP 会自己回收）。
    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clipline-image-file-{}", next_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// 复制一张图片文件（资源管理器 / 截图工具）：应该解出像素，按图片上绳；
    /// 落盘字节是**原文件**（不再统一转 PNG），名字带扩展名给搜索用。
    #[test]
    fn reads_single_image_file() {
        storage::set_image_compress_for_test(storage::compress::Tier::Lossless);
        let rgba = vec![10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255];
        let png = encode_png(&rgba, 2, 2).unwrap();
        let path = temp_file("shot.png", &png);
        let (payload, width, height, _sig) = read_image_file(&[path]).expect("图片文件应能解码");
        assert_eq!((width, height), (2, 2));
        // 默认无损档：PNG 会被压成 WebP，像素一点不差，名字还是用户那个。
        assert_eq!(payload.ext, "webp", "无损档 PNG 转 WebP");
        assert_eq!(payload.codec, "lossless");
        assert_eq!(payload.orig_ext, "png");
        assert_eq!(payload.name, "shot.png");
        let back = image::load_from_memory(&payload.bytes)
            .expect("落盘字节应能解码")
            .to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
    }

    /// jpg 文件落盘还是 jpg：扩展名/名字/字节都跟原文件走（这是「保留原格式」的关键一条）。
    #[test]
    fn keeps_jpeg_bytes_and_extension() {
        storage::set_image_compress_for_test(storage::compress::Tier::Lossless);
        // 一张 1×1 的 jpeg（手写最小字节，避开编码器差异）。
        let jpeg: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06,
            0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D,
            0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D,
            0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28,
            0x37, 0x29, 0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32,
            0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01,
            0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01,
            0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02,
            0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xDA, 0x00, 0x08, 0x01,
            0x01, 0x00, 0x00, 0x3F, 0x00, 0x37, 0xFF, 0xD9,
        ];
        let path = temp_file("wallpaper.JPG", &jpeg);
        // 内容坏了解不出像素时按文件卡走（这里只验扩展名/字节的保留不被重编码）。
        if let Some((payload, _, _, _)) = read_image_file(&[path.clone()]) {
            assert_eq!(payload.bytes, jpeg, "jpg 落盘必须原字节");
            assert_eq!(payload.ext, "jpg", "扩展名小写化但保留 jpg");
            assert_eq!(payload.name, "wallpaper.JPG", "名字用原文件名");
        } else {
            // 手写 jpeg 解不出来也能验名字/扩展名两件事。
            let payload = RawImage::from_file(&path, jpeg.clone());
            assert_eq!(payload.ext, "jpg");
            assert_eq!(payload.name, "wallpaper.JPG");
        }
    }

    /// 位图（CF_DIB / 截图）没有原格式：编成 PNG，名字叫「剪贴板图片.png」。
    #[test]
    fn bitmap_becomes_png_named_clipboard_image() {
        let payload = RawImage::from_rgba(&[1u8, 2, 3, 255], 1, 1).expect("应能编成 PNG");
        assert_eq!(payload.ext, "png");
        assert_eq!(payload.name, "剪贴板图片.png");
        assert_eq!(&payload.bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    }

    /// 非图片文件、多选文件都按文件卡走，别把文件列表也去解码。
    #[test]
    fn skips_non_image_or_multi_file() {
        let txt = temp_file("note.txt", b"hello");
        assert!(read_image_file(&[txt.clone()]).is_none());
        let png = temp_file("a.png", &encode_png(&[0u8, 0, 0, 255], 1, 1).unwrap());
        assert!(read_image_file(&[png.clone(), txt]).is_none());
    }

    /// 扩展名像图片但内容坏了：回退成文件卡，不能整张卡丢掉。
    #[test]
    fn broken_image_file_falls_back() {
        let path = temp_file("broken.png", b"not a png");
        assert!(read_image_file(&[path]).is_none());
    }

    /// 壁纸级大图（2000×1300，报告里那张就是这尺寸）也要能一次解出来。
    #[test]
    fn reads_wallpaper_sized_png() {
        storage::set_image_compress_for_test(storage::compress::Tier::Lossless);
        let (width, height) = (2000u32, 1300u32);
        let rgba = vec![200u8; (width * height * 4) as usize];
        let png = encode_png(&rgba, width, height).unwrap();
        let path = temp_file("wallpaper.png", &png);
        let (payload, w, h, _sig) = read_image_file(&[path]).expect("大图应能解码");
        assert_eq!((w, h), (width, height));
        // 纯色大图压得很狠，但像素得对得上（无损档的硬条件）。
        assert!(payload.bytes.len() < png.len(), "纯色大图应该压小");
        let back = image::load_from_memory(&payload.bytes).unwrap().to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
    }
}
