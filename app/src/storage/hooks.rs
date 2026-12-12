//! 应用启动时注册平台与同步回调。

use clip_store::hooks::Hooks;

/// 在首次打开数据库前接入平台、同步和剪贴板。
pub(super) fn register() {
    ::sync::register_secret_transform(super::sync_dpapi::transform);
    clip_store::hooks::register(Hooks {
        reload_from_disk: Some(clip_store::history::reload_from_disk),
        manual_cards_received: Some(notify_received_cards),
        remove_items: Some(clip_win::remove_items),
        refresh_asset_paths: Some(clip_store::history::refresh_asset_paths),
        cache_bytes: Some(ui_card::peekimg::cached_bytes),
        process_memory: Some(process_memory),
        backup_stamp: Some(clip_win::timefmt::day_and_time),
        save_settings: Some(super::save_sync_settings),
        settings_saved: Some(super::start_sync_workers),
        recover: Some(::sync::db::sync::recover),
        choose_media_folder: Some(choose_media_folder),
        recover_manual_media: Some(clip_win::manual_media::recover_cancellations),
    });
}

type FolderReply = std::sync::mpsc::Sender<Option<std::path::PathBuf>>;
static MEDIA_PICKER: std::sync::OnceLock<async_channel::Sender<(u64, FolderReply)>> = std::sync::OnceLock::new();

fn choose_media_folder(bytes: u64) -> std::sync::mpsc::Receiver<Option<std::path::PathBuf>> {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(picker) = MEDIA_PICKER.get() {
        let _ = picker.try_send((bytes, tx));
    }
    rx
}

pub(crate) fn install_media_picker(cx: &mut gpui_kit::App) {
    let (tx, rx) = async_channel::bounded(1);
    if MEDIA_PICKER.set(tx).is_err() { return; }
    cx.spawn(async move |cx| {
        while let Ok((bytes, reply)) = rx.recv().await {
            let prompt = format!("选择接收目录 · {bytes} 字节");
            let picker = cx.update(|app| app.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: false, directories: true, multiple: false, prompt: Some(prompt.into()),
            }));
            let path = picker.await.ok().and_then(Result::ok).flatten().and_then(|paths| paths.into_iter().next());
            let _ = reply.send(path);
        }
    }).detach();
}

/// 从已刷新的存储快照取摘要，按收卡顺序交给现有复制票队列。
fn notify_received_cards(uids: &[String]) {
    use clip_core::model::Kind;
    use std::collections::{HashMap, HashSet};

    let wanted: HashSet<&str> = uids.iter().map(String::as_str).collect();
    let items: HashMap<_, _> = clip_store::history::store()
        .lock()
        .unwrap()
        .iter()
        .filter(|item| wanted.contains(item.uid.as_str()))
        .map(|item| (item.uid.clone(), item.clone()))
        .collect();
    for uid in uids {
        let Some(mut item) = items.get(uid).cloned() else {
            continue;
        };
        let size = if item.kind == Kind::Image {
            // 纸票只用入库缩略图，缺图时也不回退到原图路径。
            item.image_path = None;
            clip_store::db::with(|db| db.thumbnail_dimensions(&item.thumb_uid)).flatten()
        } else {
            None
        };
        ui_overlay::notify::copied(&item, size);
    }
}

/// 进程内存：`(工作集, 私用)` 字节；读不到返回 `(0, 0)`。
fn process_memory() -> (u64, u64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: 计数器结构由本函数持有，句柄是当前进程的伪句柄，不涉及所有权转移。
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.is_ok();
    if !ok {
        return (0, 0);
    }
    (
        counters.WorkingSetSize as u64,
        counters.PagefileUsage as u64,
    )
}
