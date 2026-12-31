//! 本地密文对象暂存。块逐个落盘，元数据发布前必须验证整份对象。
#![allow(dead_code)]

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

use clip_store::settings::SyncChunkSize;
use super::sync_crypto;
use super::sync_crypto::Error;
use super::sync_crypto::Keys;

/// 日志只携带内容地址；接收端不接受远端指定的本机文件路径。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ImageObject {
    pub sha: [u8; 32],
    pub bytes: u64,
    ext: &'static str,
}

impl ImageObject {
    pub(super) fn new(sha: &str, bytes: u64, mime: &str) -> Option<Self> {
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/avif" => "avif",
            "image/tiff" => "tiff",
            _ => return None,
        };
        if sha.len() != 64 || bytes == 0 || bytes > 400_000_000 {
            return None;
        }
        let mut digest = [0; 32];
        for (pair, out) in sha.as_bytes().chunks_exact(2).zip(&mut digest) {
            let digit = |b| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            };
            *out = digit(pair[0])? * 16 + digit(pair[1])?;
        }
        Some(Self {
            sha: digest,
            bytes,
            ext,
        })
    }

    pub(super) fn hex(&self) -> String {
        self.sha.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(super) fn descriptor(&self) -> (String, u64, String) {
        (self.hex(), self.bytes, format!("image/{}", self.ext))
    }

    pub(super) fn relative_path(&self) -> String {
        let sha = self.hex();
        format!("sync/images-v1/{}/{sha}.{}", &sha[..2], self.ext)
    }

    /// 旧版资源可能已不在 asset 表中；从本机内容桶找原版字节。
    pub(super) fn open_source(&self, root: &Path) -> Result<std::fs::File, Error> {
        let sha = self.hex();
        if let Ok(file) = std::fs::File::open(root.join(self.relative_path())) {
            return Ok(file);
        }
        for bucket in ["data/images", "data/images/thumb"] {
            let path = root.join(bucket).join(&sha[..2]);
            for ext in [Some(self.ext), (self.ext == "jpg").then_some("jpeg")]
                .into_iter()
                .flatten()
            {
                if let Ok(file) = std::fs::File::open(path.join(format!("{sha}.{ext}"))) {
                    return Ok(file);
                }
            }
        }
        Err(Error::Io)
    }

    /// 复用本机内容桶中的同一份已校验字节，不改变任何资源 UID。
    pub(super) fn reuse_local(&self, root: &Path) -> bool {
        use std::io::Seek;
        let target = root.join(self.relative_path());
        if target.exists() {
            return false;
        }
        let sha = self.hex();
        for bucket in ["data/images", "data/images/thumb"] {
            for ext in [Some(self.ext), (self.ext == "jpg").then_some("jpeg")]
                .into_iter()
                .flatten()
            {
                let source = root
                    .join(bucket)
                    .join(&sha[..2])
                    .join(format!("{sha}.{ext}"));
                let Ok(mut file) = std::fs::File::open(&source) else {
                    continue;
                };
                if self.verify_format(&mut file).is_ok()
                    && file.rewind().is_ok()
                    && self.verify(file).is_ok()
                    && target
                        .parent()
                        .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                    && std::fs::hard_link(source, &target).is_ok()
                {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn verify_format(&self, mut input: impl Read) -> Result<(), Error> {
        let mut header = [0; 16];
        let mut n = 0;
        while n < header.len() {
            let read = input.read(&mut header[n..]).map_err(|_| Error::Io)?;
            if read == 0 {
                break;
            }
            n += read;
        }
        let expected = match self.ext {
            "png" => image::ImageFormat::Png,
            "jpg" => image::ImageFormat::Jpeg,
            "gif" => image::ImageFormat::Gif,
            "webp" => image::ImageFormat::WebP,
            "bmp" => image::ImageFormat::Bmp,
            "avif" => image::ImageFormat::Avif,
            "tiff" => image::ImageFormat::Tiff,
            _ => return Err(Error::Authentication),
        };
        if image::guess_format(&header[..n]).ok() != Some(expected) {
            return Err(Error::Authentication);
        }
        Ok(())
    }

    pub(super) fn verify(&self, input: impl Read) -> Result<(), Error> {
        use sha2::{Digest, Sha256};
        let mut input = input.take(self.bytes + 1);
        let mut hash = Sha256::new();
        let mut buffer = [0; 8192];
        let mut length = 0;
        loop {
            let size = input.read(&mut buffer).map_err(|_| Error::Io)?;
            if size == 0 {
                break;
            }
            hash.update(&buffer[..size]);
            length += size as u64;
        }
        if length == self.bytes && hash.finalize().as_slice() == self.sha {
            Ok(())
        } else {
            Err(Error::Authentication)
        }
    }
}

pub struct ObjectStore<'a> {
    root: &'a Path,
    keys: &'a Keys,
    size: SyncChunkSize,
}

impl<'a> ObjectStore<'a> {
    pub fn new(root: &'a Path, keys: &'a Keys, size: SyncChunkSize) -> Self {
        Self { root, keys, size }
    }

    fn directory(&self, sha: &[u8; 32]) -> PathBuf {
        let id = object_name(self.keys, sha);
        self.root
            .join("sync")
            .join("objects-v1")
            .join(self.size.layout())
            .join(id)
    }

    pub(super) fn has_object(&self, sha: &[u8; 32]) -> bool {
        self.directory(sha).is_dir()
    }

    /// 整份对象校验通过才发布，不让中断或错误输入覆盖已有密文。
    pub fn stage(&self, input: impl Read, length: u64, sha: &[u8; 32]) -> Result<u32, Error> {
        let directory = self.directory(sha);
        let parent = directory.parent().ok_or(Error::Io)?;
        std::fs::create_dir_all(parent).map_err(|_| Error::Io)?;
        let tmp = tempfile::tempdir_in(parent).map_err(|_| Error::Io)?;
        let count =
            sync_crypto::split_object(self.keys, input, length, sha, self.size, |index, wire| {
                let mut file = std::fs::File::create_new(tmp.path().join(format!("{index}.blk")))
                    .map_err(|_| Error::Io)?;
                file.write_all(wire)
                    .and_then(|()| file.sync_all())
                    .map_err(|_| Error::Io)
            })?;
        if directory.is_dir() {
            self.read_into(std::io::sink(), length, sha)?;
        } else {
            std::fs::rename(tmp.path(), &directory).map_err(|_| Error::Io)?;
        }
        Ok(count)
    }

    /// 通过认证和完整哈希校验后才允许写入目的地，既有文件不覆盖。
    pub fn restore(&self, path: &Path, length: u64, sha: &[u8; 32]) -> Result<(), Error> {
        let parent = path.parent().ok_or(Error::Io)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| Error::Io)?;
        self.read_into(&mut tmp, length, sha)?;
        tmp.as_file().sync_all().map_err(|_| Error::Io)?;
        tmp.persist_noclobber(path).map_err(|_| Error::Io)?;
        Ok(())
    }

    pub(super) fn read_into(
        &self,
        output: impl Write,
        length: u64,
        sha: &[u8; 32],
    ) -> Result<(), Error> {
        sync_crypto::join_object(self.keys, output, length, sha, self.size, |index, limit| {
            self.read_chunk(sha, index, limit)
        })
    }

    pub(super) fn read_chunk(
        &self,
        sha: &[u8; 32],
        index: u32,
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        let mut wire = Vec::new();
        std::fs::File::open(self.directory(sha).join(format!("{index}.blk")))
            .map_err(|_| Error::Io)?
            .take(limit as u64 + 1)
            .read_to_end(&mut wire)
            .map_err(|_| Error::Io)?;
        if wire.len() > limit {
            return Err(Error::Limit);
        }
        Ok(wire)
    }
}

pub(super) fn object_name(keys: &Keys, sha: &[u8; 32]) -> String {
    keys.object_id(sha)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn object_can_be_restored_after_reopening_only_if_authenticated() {
        let root = tempfile::tempdir().unwrap();
        let keys = Keys::expand(&[88; 32]).unwrap();
        let data = b"private clipboard fixture";
        let sha = Sha256::digest(data).into();
        let size = SyncChunkSize::Mb8;
        let length = data.len() as u64;
        ObjectStore::new(root.path(), &keys, size)
            .stage(&data[..], length, &sha)
            .unwrap();
        let store = ObjectStore::new(root.path(), &keys, size);
        assert_eq!(
            store.stage(&vec![0; data.len()][..], length, &sha),
            Err(Error::Authentication)
        );
        let path = root.path().join("restored");
        store.restore(&path, length, &sha).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert_eq!(store.restore(&path, length, &sha), Err(Error::Io));
        let chunk = store.directory(&sha).join("0.blk");
        let mut wire = std::fs::read(&chunk).unwrap();
        wire[0] ^= 1;
        std::fs::write(chunk, wire).unwrap();
        let corrupt = root.path().join("corrupt");
        assert_eq!(
            store.restore(&corrupt, length, &sha),
            Err(Error::Authentication)
        );
        assert!(!corrupt.exists());
    }
}
