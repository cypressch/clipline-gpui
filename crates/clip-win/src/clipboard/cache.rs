//! 剪贴板签名与历史快照的更新。

use std::path::PathBuf;
use std::sync::Mutex;

use clip_core::model::{ClipItem, Kind};
use clip_core::sort::{item_order, sort_items};
use clip_store::db;
use clip_store::history::{cache_text, preview_text, reload_from_disk, store};

/// 生成 id 用的递增序号。
static SEQ: Mutex<u64> = Mutex::new(0);

/// 本程序自己写剪贴板时记录的签名，监听线程看到同样的内容会跳过，避免自我循环。
static SUPPRESSED: Mutex<Option<String>> = Mutex::new(None);

/// 记录一次「自己写的剪贴板」签名。
pub(super) fn mark_suppressed(key: String) {
    *SUPPRESSED.lock().unwrap() = Some(key);
}

/// 如果给定签名正是自己刚写的，消费掉并返回 true。
pub(super) fn consume_suppressed(key: &str) -> bool {
    let mut guard = SUPPRESSED.lock().unwrap();
    if guard.as_deref() == Some(key) {
        *guard = None;
        true
    } else {
        false
    }
}

/// 生成一个唯一 id。
pub(crate) fn next_id() -> u64 {
    let mut seq = SEQ.lock().unwrap();
    *seq += 1;
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    millis * 1000 + (*seq % 1000)
}

/// 当前 Unix 毫秒时间戳。
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 把一条记录插入列表：同类型同内容去重并置顶，上限按设置。
pub(super) fn push_item(mut item: ClipItem, from_copy: bool, image_size: Option<(u32, u32)>) {
    let mut list = store().lock().unwrap();
    // 与最前面一条完全相同：什么都不做，避免重启后把同一内容重新插一遍。
    // 比指纹而不是比摘要：两条长文本可能前 160 字相同。
    let incoming_hash = clip_core::model::content_hash(item.kind, &item.text);
    // 图片名称不能代表内容，
    // 这里再按指纹比一次会直接把「连续复制的第二张图」整条丢掉。
    if item.kind != Kind::Image {
        if let Some(front) = list.iter().find(|item| item.topped_at.is_none()) {
            if front.kind == item.kind && front.content_hash == incoming_hash {
                return;
            }
        }
    }
    // 文本类按内容指纹去重；旧行和侧表随新行一起提交。
    // 资源 UID 随设备变化，跨历史只比较原图摘要。保留既有卡片和全部侧字段。
    if item.kind == Kind::Image && !item.image_uid.is_empty()
        && db::with(|db| db.has_image_copy(&item.image_uid)).flatten()==Some(true) {
        return;
    }
    let mut duplicate = None;
    if item.kind != Kind::Image {
        if let Some((old_id, pinned, topped_at)) =
            db::with(|db| db.find_duplicate(item.kind, &item.text)).flatten()
        {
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
    let saved = matches!(
        db::with(|db| match duplicate {
            Some(old) => db.replace_duplicate(old, &mut item, &full_text),
            None => db.insert_item(&mut item, &full_text),
        }),
        Some(Ok(()))
    );
    if saved {
        if let Some(old) = duplicate {
            list.retain(|existing| existing.id != old);
        }
        cache_text(item.id, &full_text);
        if from_copy {
            crate::hooks::notify::copied(&item, image_size);
        }
    } else {
        eprintln!("卡片入库失败，仅保留在内存：{}", item.id);
        crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "nt_write_error", "");
        if duplicate.is_some() {
            return;
        }
    }
    let at = list.partition_point(|other| item_order(other) <= item_order(&item));
    list.insert(at, item);
    // 保留期清理 + 上限淘汰：库与内存同步减（0 = 不限制，两种情况都不删）。
    let settings = clip_store::settings::load_settings().0;
    let mut removed = db::with(|db| db.prune(settings.retention_days)).unwrap_or_default();
    if let Some(limit) = settings.max_items() {
        removed.extend(db::with(|db| db.trim(limit)).unwrap_or_default());
    }
    if !removed.is_empty() {
        list.retain(|existing| !removed.contains(&existing.id));
    }
    // 历史快照更新并解锁后再唤醒，前台收到消息即可读取新卡。
    drop(list);
    if saved {
        crate::input_wake::post(crate::hotkey::line_hwnd());
    }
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
    if promote {
        sort_items(&mut list);
    }
}

/// 库提交成功后再更新绳上的同一份快照。
pub fn set_topped_many(ids: &[u64], topped: bool) -> Option<usize> {
    let mut list = store().lock().unwrap();
    let ids: Vec<_> = list
        .iter()
        .filter(|item| {
            ids.contains(&item.id) && item.topped_at.is_some() != topped && !item.uid.is_empty()
        })
        .map(|item| item.id)
        .collect();
    if ids.is_empty() {
        return Some(0);
    }
    let at = match db::with(|db| db.set_topped(&ids, topped)) {
        Some(Ok(at)) => at,
        Some(Err(err)) => {
            eprintln!("保存置顶失败：{err}");
            return None;
        }
        None => return None,
    };
    for item in list.iter_mut().filter(|item| ids.contains(&item.id)) {
        item.topped_at = at;
    }
    sort_items(&mut list);
    Some(ids.len())
}

/// 拖入上绳：把一批已存在的文件直接记成文件卡；没有有效路径时返回 false。
pub fn add_files(paths: &[PathBuf]) -> bool {
    let files: Vec<PathBuf> = paths.iter().filter(|path| path.exists()).cloned().collect();
    if files.is_empty() {
        return false;
    }
    let text = files
        .iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    push_item(
        ClipItem::fresh(
            next_id(),
            Kind::File,
            text,
            None,
            files,
            now_ms(),
            None,
            None,
        ),
        false,
        None,
    );
    true
}

/// 数据管理与保留规则走原清理路径。
pub fn remove_items(ids: &[u64]) {
    let mut list = store().lock().unwrap();
    db::with(|db| db.delete_ids(ids));
    list.retain(|item| !ids.contains(&item.id));
}

/// 绳窗删除先移入收纳袋，只移除成功落库的卡片。
pub fn move_items_to_trash(ids: &[u64]) -> Vec<u64> {
    let mut list = store().lock().unwrap();
    let moved = match db::with(|db| db.trash_items(ids)) {
        Some(Ok(moved)) => moved,
        _ => {
            crate::hooks::notify::notice(crate::hooks::notify::Class::Error, "nt_write_error", "");
            return Vec::new();
        }
    };
    list.retain(|item| !moved.contains(&item.id));
    if !moved.is_empty() {
        clip_store::history::clear_text_cache();
    }
    moved
}

/// 从列表中移除一条记录并落库（悬停 ✕）。
pub fn remove_item(id: u64) -> bool {
    let moved = !move_items_to_trash(&[id]).is_empty();
    if moved {
        crate::hooks::notify::count(crate::hooks::notify::Class::Result, "nt_deleted", 1);
    }
    moved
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
    reload_from_disk();
    if pinned {
        crate::hooks::notify::count(crate::hooks::notify::Class::Result, "nt_pinned", 1);
    } else {
        crate::hooks::notify::notice(crate::hooks::notify::Class::Result, "nt_unpinned", "");
    }
    pinned
}
/// 双击编辑后更新某条记录的文本内容并落库（摘要与去重指纹一起刷新）。
///
/// 库里与缓存里存全文，内存列表只更新摘要（P2：内存不留全文）。
pub fn update_text(id: u64, text: &str) -> Option<ClipItem> {
    update_text_checked(id,text,None)
}
pub fn update_text_checked(id:u64,text:&str,original:Option<&str>)->Option<ClipItem>{
    let mut list = store().lock().unwrap();
    let item = list.iter_mut().find(|item| item.id == id)?;
    let changed = db::with(|db| db.update_text_checked(id,text,original))?
        .map_err(|err| eprintln!("保存正文失败：{err}"))
        .ok()?;
    if changed==0 && original.is_some(){return None}
    if changed != 0 {
        item.dav_synced = false;
        item.dav_state = Default::default();
    }
    cache_text(id, text);
    item.text = preview_text(text);
    item.sensitive = clip_store::privacy::policy().matches(text);
    item.json = clip_core::model::recognize_json(item.kind, text).is_some();
    item.content_hash = clip_core::model::content_hash(item.kind, text);
    item.code_language = db::with(|db| db.code_language(id).ok()).flatten().flatten();
    Some(item.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_wake::tests::TestWindow;

    #[test]
    fn clipboard_insert_posts_one_wake() {
        const CHILD: &str = "CLIPLINE_CLIPBOARD_WAKE_TEST_CHILD";
        let Some(data_dir) = std::env::var_os(CHILD) else {
            // 独立进程隔离全局数据库、历史和窗口句柄。
            let data = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "clipboard::cache::tests::clipboard_insert_posts_one_wake"])
                .env(CHILD, data.path())
                .env("CLIPLINE_DATA_DIR", data.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        };
        assert_eq!(clip_store::paths::data_dir(), PathBuf::from(data_dir));

        let (window, wake) = TestWindow::new();
        crate::hotkey::set_line_hwnd(window.raw());
        let text = "剪贴板写入唤醒回归";
        let card = || {
            ClipItem::fresh(next_id(), Kind::Text, text.into(), None, Vec::new(), now_ms(), None, None)
        };
        push_item(card(), true, None);
        assert!(db::with(|db| db.find_duplicate(Kind::Text, text)).flatten().is_some());
        assert_eq!(store().lock().unwrap()[0].text, text);
        assert_eq!(window.dispatch_wakes(), 1, "新卡写入后应立即投递一次");
        assert_eq!(wake.try_recv(), Ok(()));

        push_item(card(), true, None);
        assert_eq!(window.dispatch_wakes(), 0, "重复剪贴板内容不应唤醒");
        crate::hotkey::set_line_hwnd(0);
    }
}
