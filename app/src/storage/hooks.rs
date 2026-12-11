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
    });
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
