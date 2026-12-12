use super::{Entry, Key, check, invalid, store};
use clip_win::manual_media::Directory;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{fs::File, io::{self, Read, Seek, SeekFrom, Write}, path::Path};

pub fn found<T>(result: rusqlite::Result<Option<T>>) -> io::Result<T> {
    result.map_err(io::Error::other)?.ok_or_else(invalid)
}

pub fn accept_image(conn: &Connection, key: &Key, assets: &Path) -> io::Result<()> {
    let data = Directory::open(assets)?;
    let root = match data.open_directory("manual-media") {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            match data.create_directory("manual-media") {
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => data.open_directory("manual-media"),
                result => result,
            }
        }
        result => result,
    }.map_err(|err| io::Error::new(err.kind(), format!("图片暂存目录 manual-media: {err}")))?;
    accept_root(conn, key, root)
}

pub fn accept(conn: &Connection, key: &Key, path: &Path) -> io::Result<()> {
    accept_root(conn, key, Directory::open(path)?)
}

fn accept_root(conn: &Connection, key: &Key, root: Directory) -> io::Result<()> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| invalid())?;
    let name = format!(".clipline-{}", super::super::hex(&random));
    // 库里存普通盘符路径，界面才不会显示 \\?\ 前缀；重新打开时 Directory 自己补前缀。
    let root_path = clip_win::manual_media::display_path(root.path()).to_str().ok_or_else(invalid)?.to_owned();
    let identity = root.identity()?.to_vec();
    let staging = root.create_directory(&name)?;
    let staging_identity = staging.identity()?.to_vec();
    drop(staging);
    let result = check(store::accept(conn, key, &store::Destination {
        root: root_path, identity, staging: name.clone(), staging_identity: staging_identity.clone(),
    }));
    if result.is_err() {
        root.remove_owned(&name, &staging_identity)?;
    }
    result
}

pub fn open(conn: &Connection, key: &Key) -> io::Result<(Directory, Directory)> {
    let dest = found(store::destination(conn, key))?;
    let root = Directory::open(Path::new(&dest.root))?;
    if root.identity()?.as_slice() != dest.identity { return Err(invalid()); }
    let stage = root.open_directory(&dest.staging)?;
    if stage.identity()?.as_slice() != dest.staging_identity { return Err(invalid()); }
    Ok((root, stage))
}

fn parent<'a>(root: &Directory, path: &'a str, create: bool) -> io::Result<(Directory, &'a str)> {
    let (parents, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut current = root.try_clone()?;
    for component in parents.split('/').filter(|s| !s.is_empty()) {
        current = match current.open_directory(component) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => current.create_directory(component)?,
            result => result?,
        };
    }
    Ok((current, name))
}

fn staged_file(stage: &Directory, entry: &Entry, create: bool) -> io::Result<File> {
    let (parent, name) = parent(stage, &entry.relative_path, create)?;
    match parent.open_file(name, create) {
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => parent.create_file(name),
        result => result,
    }
}

pub fn write(conn: &Connection, key: &Key, stage: &Directory, entry: &Entry, offset: u64, bytes: &[u8]) -> io::Result<u64> {
    let idx = entry.entry_idx as i64;
    let water = found(store::watermark(conn, key, idx))? as u64;
    if offset != water { return Ok(water); }
    if entry.sha256.is_none() || offset >= entry.bytes
        || bytes.len() as u64 != (entry.bytes - offset).min(key.chunk_bytes as u64) {
        return Err(invalid());
    }
    let (parent, name) = parent(stage, &entry.relative_path, offset == 0)?;
    let mut file = match parent.open_file(name, true) {
        Err(e) if offset == 0 && e.kind() == io::ErrorKind::NotFound => parent.create_file(name)?,
        result => result?,
    };
    if file.metadata()?.len() < offset { return Err(invalid()); }
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)?;
    let end = offset + bytes.len() as u64;
    file.set_len(end)?;
    file.sync_all()?;
    check(store::advance(conn, key, idx, offset as i64, end as i64))?;
    Ok(end)
}

pub fn verify_and_publish(conn: &Connection, key: &Key, entries: &[Entry]) -> io::Result<()> {
    let (root, stage) = open(conn, key)?;
    let state = found(store::state(conn, key))?;
    if state != "publishing" {
        if state != "verifying" { check(store::transition(conn, key, "running", "verifying"))?; }
        for entry in entries {
            let idx = entry.entry_idx as i64;
            if let Some(expected) = &entry.sha256 {
                let mut file = staged_file(&stage, entry, entry.bytes == 0)?;
                let mut hash = Sha256::new();
                if io::copy(&mut file, &mut hash)? != entry.bytes || format!("{:x}", hash.finalize()) != *expected {
                    return Err(invalid());
                }
            } else {
                let (parent, name) = parent(&stage, &entry.relative_path, true)?;
                match parent.open_directory(name) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => { parent.create_directory(name)?; }
                    result => { result?; }
                }
            }
            if store::part_state(conn, key, idx).map_err(io::Error::other)?.0 != "verified" {
                check(store::verify_part(conn, key, idx))?;
            }
        }
        check(store::transition(conn, key, "verifying", "publishing"))?;
    }
    for entry in entries.iter().filter(|e| !e.relative_path.contains('/')) {
        let idx = entry.entry_idx as i64;
        let (state, intent) = store::part_state(conn, key, idx).map_err(io::Error::other)?;
        if state == "published" { continue; }
        if let Some(item) = intent {
            match root.file_identity(&item.name) {
                Ok(identity) if identity.as_slice() == item.identity => {
                    check(store::mark_published(conn, key, idx))?;
                    continue;
                }
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        root.publish(&stage, &entry.relative_path, |item| {
            check(store::publish_intent(conn, key, idx, &item.name, &item.identity))
        })?;
        check(store::mark_published(conn, key, idx))?;
    }
    Ok(())
}

/// 图片条目：读出暂存里的整文件并核对字节数与 SHA-256，通过后把条目记为已校验、
/// 任务推到 `publishing`，供同一个建卡事务使用。图片条目不发布到用户目录。
pub fn verify_entry(conn: &Connection, key: &Key, entry: &Entry) -> io::Result<Vec<u8>> {
    let expected = entry.sha256.as_deref().ok_or_else(invalid)?;
    let (_root, stage) = open(conn, key)?;
    let mut file = staged_file(&stage, entry, false)?;
    let mut bytes = Vec::with_capacity(entry.bytes as usize);
    file.read_to_end(&mut bytes)?;
    if bytes.len() as u64 != entry.bytes { return Err(invalid()); }
    if format!("{:x}", Sha256::digest(&bytes)) != expected { return Err(invalid()); }
    let state = found(store::state(conn, key))?;
    if state != "publishing" {
        if state != "verifying" { check(store::transition(conn, key, "running", "verifying"))?; }
        check(store::verify_part(conn, key, entry.entry_idx as i64))?;
        check(store::transition(conn, key, "verifying", "publishing"))?;
    }
    Ok(bytes)
}
