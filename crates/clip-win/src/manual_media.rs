//! 手动媒体的 Windows 文件边界及取消恢复。

mod manifest;
mod tree;

pub use manifest::{Entry, IMAGE_TAG, Manifest, enumerate, image_name, validate_manifest, validate_relative};
pub use tree::{Directory, Identity, PublishedItem, display_path};

use clip_store::db::{Db, manual_media as store};
use std::{io, path::Path};

/// 调用前停止该任务的写入并释放打开的暂存句柄。
pub fn cancel(db: &Db, key: &store::Key) -> io::Result<bool> {
    if !store::start_cancel(db.connection(), key).map_err(io::Error::other)? {
        return Ok(false);
    }
    cleanup(db, key)?;
    Ok(true)
}

fn cleanup(db: &Db, key: &store::Key) -> io::Result<()> {
    let conn = db.connection();
    if let Some(dest) = store::destination(conn, key).map_err(io::Error::other)? {
        let root = Directory::open(Path::new(&dest.root))?;
        if root.identity()?.as_slice() != dest.identity {
            return Err(io::Error::other("接收根身份已变化"));
        }
        for part in store::cancel_publications(conn, key).map_err(io::Error::other)? {
            root.remove_owned(&part.name, &part.identity)?;
        }
        remove_staging(&root, &dest)?;
    }
    store::finish_cancel(conn, key).map_err(io::Error::other)
}

/// 撤走终态列表项前收拾暂存：只碰本任务自己的临时目录。
pub fn discard_staging(db: &Db, key: &store::Key) -> io::Result<()> {
    let conn = db.connection();
    if let Some(dest) = store::destination(conn, key).map_err(io::Error::other)? {
        let root = Directory::open(Path::new(&dest.root))?;
        if root.identity()?.as_slice() == dest.identity {
            let _ = remove_staging(&root, &dest);
        }
    }
    Ok(())
}

fn remove_staging(root: &Directory, dest: &store::Destination) -> io::Result<()> {
    root.remove_owned(&dest.staging, &dest.staging_identity)
}

/// 完成事务提交后清理暂存，清理失败不撤销已提交的卡。
pub fn finish_and_link(
    db: &Db,
    key: &store::Key,
    card: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<i64>,
) -> rusqlite::Result<i64> {
    let id = store::finish_and_link(db.connection(), key, card)?;
    if let Err(err) = cleanup_completed(db, key) {
        eprintln!("手动媒体完成清理待重试: {err}");
    }
    Ok(id)
}

fn cleanup_completed(db: &Db, key: &store::Key) -> io::Result<()> {
    let conn = db.connection();
    if store::state(conn, key).map_err(io::Error::other)?.as_deref() == Some("complete")
        && let Some(dest) = store::destination(conn, key).map_err(io::Error::other)? {
        let root = Directory::open(Path::new(&dest.root))?;
        if root.identity()?.as_slice() != dest.identity {
            return Err(io::Error::other("接收根身份已变化"));
        }
        remove_staging(&root, &dest)?;
        store::clear_completed_staging(conn, key).map_err(io::Error::other)?;
    }
    Ok(())
}

/// 恢复旧版已发布任务时同样核对目标身份，不能把同名替换项挂上卡。
pub fn link_published(db: &Db, key: &store::Key) -> io::Result<i64> {
    use clip_core::model::{ClipItem, Kind};
    let conn = db.connection();
    let dest = store::destination(conn, key).map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("缺少接收目录"))?;
    let root = Directory::open(Path::new(&dest.root))?;
    if root.identity()?.as_slice() != dest.identity {
        return Err(io::Error::other("接收根身份已变化"));
    }
    let mut files = Vec::new();
    for part in store::published_roots(conn, key).map_err(io::Error::other)? {
        if root.file_identity(&part.name)?.as_slice() != part.identity {
            return Err(io::Error::other("发布项身份已变化"));
        }
        files.push(display_path(&Path::new(&dest.root).join(&part.name)));
    }
    if files.is_empty() { return Err(io::Error::other("尚无已发布条目")); }
    let text = files.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("|");
    finish_and_link(db, key, |tx| {
        if let Some(id) = store::linked_identity(tx, key)? {
            return Ok(id);
        }
        if let Some(id) = store::matching_file(tx, key)? {
            return Ok(id);
        }
        let id = crate::clipboard::next_id();
        let mut item = ClipItem::fresh(id, Kind::File, String::new(), None, files,
            crate::clipboard::now_ms(), None, None);
        db.insert_received_file(tx, &mut item, &text)?;
        Ok(id as i64)
    }).map_err(io::Error::other)
}

pub fn recover_cancellations(db: &Db) {
    match store::cleanup_tasks(db.connection(), "publishing") {
        Ok(keys) => for key in keys.into_iter().filter(|key| key.direction == "receive") {
            if let Err(err) = link_published(db, &key) {
                eprintln!("手动媒体发布待续传: {err}");
            }
        },
        Err(err) => eprintln!("读取发布任务失败: {err}"),
    }
    match store::cleanup_tasks(db.connection(), "complete") {
        Ok(keys) => for key in keys {
            if let Err(err) = cleanup_completed(db, &key) {
                eprintln!("手动媒体完成清理待重试: {err}");
            }
        },
        Err(err) => eprintln!("读取手动媒体完成清理任务失败: {err}"),
    }
    match store::cleanup_tasks(db.connection(), "cancelling") {
        Ok(keys) => {
            for key in keys {
                if let Err(err) = cleanup(db, &key) {
                    eprintln!("手动媒体取消清理待重试: {err}");
                }
            }
        }
        Err(err) => eprintln!("读取待取消手动媒体任务失败: {err}"),
    }
}

#[cfg(test)]
mod tests;

/// 手动媒体收到的图片：整文件校验通过后按图片口径入库，再在同一个事务里建 `kind = 3` 卡。
///
/// `root` 是数据根目录（`data/images` 就在它下面）。落盘与引用全部走 `clip-store` 的
/// 现有资源接口，不自己拼 SQL。图片卡与文件卡一样不进自动变更日志。
pub fn import_image(db: &Db, key: &store::Key, name: &str, bytes: &[u8], root: &Path) -> io::Result<i64> {
    use clip_core::model::{ClipItem, Kind};
    use clip_store::db::asset::{AssetKind, NewAsset};
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| io::Error::new(err.kind(), format!("识别接收图片格式失败: {err}")))?
        .into_dimensions()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("读取接收图片尺寸失败: {err}")))?;
    finish_and_link(db, key, |tx| {
        if let Some(id) = store::linked_identity(tx, key)? {
            return Ok(id);
        }
        let sha = clip_store::db::asset::sha256_hex(bytes);
        if let Some(id) = store::matching_image(tx, &sha, width)? {
            return Ok(id);
        }
        let asset = Db::store_asset_at(tx, root, NewAsset {
            kind: AssetKind::Image,
            bucket: "data/images",
            bytes,
            width,
            height,
            ext: "webp",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "",
        }).ok_or_else(|| rusqlite::Error::ToSqlConversionFailure(
            Box::new(io::Error::other("登记接收图片失败")),
        ))?;
        let thumb = clip_store::db::asset::make_thumbnail_at(tx, root, &asset.uid);
        let mut item = ClipItem::fresh(crate::clipboard::next_id(), Kind::Image, name.to_owned(),
            None, Vec::new(), crate::clipboard::now_ms(), Some("manual-media".into()), None);
        item.image_path = Some(root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR)));
        item.image_uid = asset.uid;
        if let Some((thumb_uid, thumb_rel)) = thumb {
            item.thumb_uid = thumb_uid;
            item.thumb_path = Some(root.join(thumb_rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
        }
        db.insert_received_image(tx, &mut item, name)?;
        Ok(item.id as i64)
    }).map_err(io::Error::other)
}
