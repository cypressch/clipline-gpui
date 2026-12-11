//! Windows 当前用户绑定的同步秘密文件；仅接受固定名称，不把远端路径用于读写。
#![allow(dead_code)]

use std::{
    io::{self, Read, Write},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};
use zeroize::{Zeroize, Zeroizing};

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

struct Blob(CRYPT_INTEGER_BLOB);
impl Drop for Blob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            unsafe {
                std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                let _ = LocalFree(Some(HLOCAL(self.0.pbData.cast())));
            }
        }
    }
}

fn transform(input: &[u8], protect: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let max = if protect { MAX_SECRET } else { MAX_PROTECTED };
    if input.is_empty() || input.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid sync secret size",
        ));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = Blob(CRYPT_INTEGER_BLOB::default());
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        }
        .map_err(io::Error::other)?;
        let size = output.0.cbData as usize;
        let max = if protect { MAX_PROTECTED } else { MAX_SECRET };
        if output.0.pbData.is_null() || !(1..=max).contains(&size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid DPAPI output size",
            ));
        }
        Ok(Zeroizing::new(
            std::slice::from_raw_parts(output.0.pbData, size).to_vec(),
        ))
    }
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
    fn reloads_windows_protected_secret_and_refuses_corruption() {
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
