//! 同步秘密文件；仅接受固定名称，不把远端路径用于读写。
#![allow(dead_code)]

use std::{
    io::{self, Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

const MAX_SECRET: usize = 16 * 1024;
const MAX_PROTECTED: usize = 64 * 1024;

pub enum Slot {
    Identity,
    Credentials,
    DavDraft,
    SyncDraft,
    LanPassphrase,
}

impl Slot {
    fn path(&self, root: &Path) -> std::path::PathBuf {
        root.join("sync").join(match self {
            Self::Identity => "identity.bin",
            Self::Credentials => "sync_secret.bin",
            Self::DavDraft => "dav_draft.bin",
            Self::SyncDraft => "sync_draft.bin",
            Self::LanPassphrase => "lan_passphrase.bin",
        })
    }
}

type SecretTransform = fn(&[u8], bool) -> io::Result<Zeroizing<Vec<u8>>>;
static SECRET_TRANSFORM: std::sync::OnceLock<SecretTransform> = std::sync::OnceLock::new();

/// 注册平台凭据加解密，供同步秘密文件读写使用。
pub fn register_secret_transform(transform: SecretTransform) {
    let _ = SECRET_TRANSFORM.set(transform);
}

fn transform(input: &[u8], protect: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let max = if protect { MAX_SECRET } else { MAX_PROTECTED };
    if input.is_empty() || input.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid sync secret size",
        ));
    }
    #[cfg(test)]
    let backend = SECRET_TRANSFORM.get_or_init(|| fixture_transform);
    #[cfg(not(test))]
    let backend = SECRET_TRANSFORM.get().ok_or_else(|| {
        io::Error::new(io::ErrorKind::Unsupported, "Sync secret protection unavailable")
    })?;
    backend(input, protect)
}

// 测试只用合成数据验证存盘流程，平台加解密单独在 app 测试。
#[cfg(test)]
fn fixture_transform(input: &[u8], protect: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    use sha2::{Digest as _, Sha256};
    if protect {
        let mut wire = Zeroizing::new(Sha256::digest(input).to_vec());
        wire.extend(input.iter().map(|byte| !byte));
        return Ok(wire);
    }
    if let Some((checksum, data)) = input.split_at_checked(32) {
        let plain = Zeroizing::new(data.iter().map(|byte| !byte).collect::<Vec<_>>());
        if !plain.is_empty() && checksum == &Sha256::digest(&*plain)[..] {
            return Ok(plain);
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid test fixture"))
}

fn stage(path: &Path, contents: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let encrypted = transform(contents, true)?;
    let parent = path.parent().expect("sync slot has parent");
    std::fs::create_dir_all(parent)?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    staging.write_all(&encrypted)?;
    staging.as_file().sync_all()?;
    Ok(staging)
}

pub fn save(root: &Path, slot: Slot, contents: &[u8]) -> io::Result<()> {
    let path = slot.path(root);
    stage(&path, contents)?
        .persist(path)
        .map_err(|err| err.error)?;
    Ok(())
}

pub(super) fn create_identity(root: &Path, contents: &[u8; 32]) -> io::Result<()> {
    let path = Slot::Identity.path(root);
    stage(&path, contents)?
        .persist_noclobber(path)
        .map_err(|err| err.error)?;
    Ok(())
}

pub fn load(root: &Path, slot: Slot) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut input = Vec::new();
    std::fs::File::open(slot.path(root))?
        .take(MAX_PROTECTED as u64 + 1)
        .read_to_end(&mut input)?;
    transform(&input, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloads_protected_secret_and_refuses_corruption() {
        let root = tempfile::tempdir().unwrap();
        let data = b"synthetic credential fixture";
        save(root.path(), Slot::Credentials, data).unwrap();
        let path = Slot::Credentials.path(root.path());
        let mut wire = std::fs::read(&path).unwrap();
        assert!(!wire.windows(data.len()).any(|window| window == data));
        assert_eq!(&*load(root.path(), Slot::Credentials).unwrap(), data);
        wire.truncate(wire.len() / 2);
        std::fs::write(&path, wire).unwrap();
        assert!(load(root.path(), Slot::Credentials).is_err());
    }
}
