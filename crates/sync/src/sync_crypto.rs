//! 同步密文格式 v1。等待传输层接入，不在启动路径派生密钥。
#![allow(dead_code)]

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

use clip_store::settings::SyncChunkSize;
use zeroize::Zeroizing;

pub(super) const OVERHEAD: usize = 24 + 16;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Password,
    Derive,
    Random,
    Limit,
    Authentication,
    Io,
}

/// 仅包含公开派生参数和校验值，不含同步口令或密钥。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeyFile {
    v: u8,
    kdf: String,
    salt: [u8; 32],
    verifier: [u8; 8],
    params: KdfParams,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KdfParams {
    m_kib: u32,
    t: u32,
    p: u32,
}

const KDF_V1: KdfParams = KdfParams {
    m_kib: 65_536,
    t: 3,
    p: 1,
};

impl KeyFile {
    pub fn create(password: &str) -> Result<(Self, Keys), Error> {
        let salt = new_salt()?;
        let keys = Keys::derive(password, &salt)?;
        Ok((
            Self {
                v: 1,
                kdf: "argon2id".into(),
                salt,
                verifier: keys.verifier(),
                params: KDF_V1,
            },
            keys,
        ))
    }

    pub fn unlock(&self, password: &str) -> Result<Keys, Error> {
        // 不按服务端任意参数分配内存；v1 只接受固定配置。
        if self.v != 1 || self.kdf != "argon2id" || self.params != KDF_V1 {
            return Err(Error::Derive);
        }
        let keys = Keys::derive(password, &self.salt)?;
        let mut mac =
            <Hmac<Sha256> as Mac>::new_from_slice(&*keys.manifest).map_err(|_| Error::Derive)?;
        mac.update(b"clipline-sync-v1");
        mac.verify_truncated_left(&self.verifier)
            .map_err(|_| Error::Authentication)?;
        Ok(keys)
    }
}

#[derive(Clone)]
pub struct Keys {
    manifest: Zeroizing<[u8; 32]>,
    object: Zeroizing<[u8; 32]>,
    name: Zeroizing<[u8; 32]>,
}

pub fn new_salt() -> Result<[u8; 32], Error> {
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|_| Error::Random)?;
    Ok(salt)
}

impl Keys {
    pub fn derive(password: &str, salt: &[u8; 32]) -> Result<Self, Error> {
        if password.len() > 4096 || password.chars().count() < 8 {
            return Err(Error::Password);
        }
        let mut master = Zeroizing::new([0; 32]);
        let params =
            Params::new(KDF_V1.m_kib, KDF_V1.t, KDF_V1.p, Some(32)).map_err(|_| Error::Derive)?;
        let mut scratch = Zeroizing::new(vec![Block::new(); params.block_count()]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(password.as_bytes(), salt, &mut *master, &mut *scratch)
            .map_err(|_| Error::Derive)?;
        Self::expand(&master)
    }

    pub(super) fn expand(master: &[u8; 32]) -> Result<Self, Error> {
        let hk = Hkdf::<Sha256>::new(None, master);
        let key = |label: &[u8]| {
            let mut out = Zeroizing::new([0; 32]);
            hk.expand(label, &mut *out).map_err(|_| Error::Derive)?;
            Ok(out)
        };
        Ok(Self {
            manifest: key(b"clipline/manifest")?,
            object: key(b"clipline/object")?,
            name: key(b"clipline/name")?,
        })
    }

    pub fn verifier(&self) -> [u8; 8] {
        mac(&self.manifest, b"clipline-sync-v1")[..8]
            .try_into()
            .unwrap()
    }

    pub(super) fn dav_namespace(&self, endpoint: &str, account: &str) -> [u8; 32] {
        let mut tag = <Hmac<Sha256> as Mac>::new_from_slice(&*self.name)
            .expect("HMAC accepts any key length");
        tag.update(b"clipline/dav-namespace/v1\0");
        tag.update(&(endpoint.len() as u64).to_be_bytes());
        tag.update(endpoint.as_bytes());
        tag.update(account.as_bytes());
        tag.finalize().into_bytes().into()
    }

    pub fn object_id(&self, sha256: &[u8; 32]) -> [u8; 16] {
        mac(&self.name, sha256)[..16].try_into().unwrap()
    }

    /// `context` 必须绑定版本、远端对象 ID 和块序号（清单则绑定清单路径）。
    /// `limit` 是完整请求体上限，包含 nonce 与认证标签。
    pub fn seal(
        &self,
        kind: Kind,
        context: &[u8],
        data: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        if data.len().checked_add(OVERHEAD).is_none_or(|n| n > limit) {
            return Err(Error::Limit);
        }
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(|_| Error::Random)?;
        let cipher = self.cipher(kind);
        let encrypted = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: data,
                    aad: context,
                },
            )
            .map_err(|_| Error::Authentication)?;
        let mut out = Vec::with_capacity(24 + encrypted.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&encrypted);
        Ok(out)
    }

    pub fn open(
        &self,
        kind: Kind,
        context: &[u8],
        data: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        if !(OVERHEAD..=limit).contains(&data.len()) {
            return Err(Error::Limit);
        }
        let (nonce, payload) = data.split_at(24);
        self.cipher(kind)
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: payload,
                    aad: context,
                },
            )
            .map_err(|_| Error::Authentication)
    }

    fn cipher(&self, kind: Kind) -> XChaCha20Poly1305 {
        let key = match kind {
            Kind::Manifest => &*self.manifest,
            Kind::Object => &*self.object,
        };
        XChaCha20Poly1305::new(key.into())
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Manifest,
    Object,
}

/// 加密块与对象 ID、档位、序号绑定。同一对象在多个档位下的路径也须区分。
pub(super) fn chunk_context(id: &[u8; 16], size: SyncChunkSize, index: u32) -> [u8; 22] {
    let mut context = [0; 22];
    let layout = match size {
        // 32768 KiB 映射到 0x8000；0 KiB 不是有效档位。
        SyncChunkSize::Kib(kib) => 0x8000 | kib,
        _ => 0x0100 | (size.wire_bytes() / 1_000_000) as u16,
    };
    context[..2].copy_from_slice(&layout.to_be_bytes());
    context[2..18].copy_from_slice(id);
    context[18..].copy_from_slice(&index.to_be_bytes());
    context
}

pub(super) fn fits_object(length: u64, size: SyncChunkSize) -> bool {
    length <= object_limit(size)
}

pub(super) fn object_limit(size: SyncChunkSize) -> u64 {
    match size {
        SyncChunkSize::Kib(_) => object_limit(SyncChunkSize::Mb50),
        _ => 8 * chunk_payload(size),
    }
}

pub(super) fn chunk_payload(size: SyncChunkSize) -> u64 {
    (size.wire_bytes() - OVERHEAD) as u64
}

pub(super) fn chunk_count(length: u64, size: SyncChunkSize) -> u64 {
    length.div_ceil(chunk_payload(size)).max(1)
}

/// 从已知字节长度的文件流生成块。回调只能暂存块；本函数验证完整哈希后才能发布清单。
pub fn split_object(
    keys: &Keys,
    mut input: impl Read,
    length: u64,
    sha: &[u8; 32],
    size: SyncChunkSize,
    mut stage: impl FnMut(u32, &[u8]) -> Result<(), Error>,
) -> Result<u32, Error> {
    let limit = size.wire_bytes();
    let capacity = chunk_payload(size);
    let count = chunk_count(length, size);
    if !fits_object(length, size) {
        return Err(Error::Limit);
    }
    let mut buf = Zeroizing::new(Vec::with_capacity(length.min(capacity) as usize));
    let mut hasher = Sha256::new();
    let id = keys.object_id(sha);
    let mut remaining = length;
    for index in 0..count as u32 {
        buf.resize(remaining.min(capacity) as usize, 0);
        input.read_exact(&mut buf).map_err(|_| Error::Io)?;
        hasher.update(&*buf);
        let payload = keys.seal(Kind::Object, &chunk_context(&id, size, index), &buf, limit)?;
        stage(index, &payload)?;
        remaining -= buf.len() as u64;
    }
    let mut extra = [0];
    if input.read(&mut extra).map_err(|_| Error::Io)? != 0 || hasher.finalize().as_slice() != sha {
        return Err(Error::Authentication);
    }
    Ok(count as u32)
}

/// 只能写入临时文件；完整长度与哈希通过后，调用方才能原子落盘。
pub fn join_object(
    keys: &Keys,
    mut staging: impl Write,
    length: u64,
    sha: &[u8; 32],
    size: SyncChunkSize,
    mut fetch: impl FnMut(u32, usize) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    let limit = size.wire_bytes();
    let capacity = chunk_payload(size);
    let count = chunk_count(length, size);
    if !fits_object(length, size) {
        return Err(Error::Limit);
    }
    let mut hasher = Sha256::new();
    let id = keys.object_id(sha);
    let mut remaining = length;
    for index in 0..count as u32 {
        let bytes = remaining.min(capacity) as usize;
        let payload = fetch(index, bytes + OVERHEAD)?;
        if payload.len() != bytes + OVERHEAD {
            return Err(Error::Limit);
        }
        let plaintext = Zeroizing::new(keys.open(
            Kind::Object,
            &chunk_context(&id, size, index),
            &payload,
            limit,
        )?);
        hasher.update(&*plaintext);
        staging.write_all(&plaintext).map_err(|_| Error::Io)?;
        remaining -= bytes as u64;
    }
    if hasher.finalize().as_slice() != sha {
        return Err(Error::Authentication);
    }
    Ok(())
}

fn mac(key: &[u8; 32], bytes: &[u8]) -> [u8; 32] {
    let mut h = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC supports 32-byte keys");
    h.update(bytes);
    h.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciphertext_size_and_authentication() {
        let keys = Keys::expand(&[9; 32]).unwrap();
        let data = b"card";
        let limit = data.len() + OVERHEAD;
        let mut wire = keys.seal(Kind::Object, b"object/1", data, limit).unwrap();
        assert_eq!(wire.len(), limit);
        assert_eq!(
            keys.open(Kind::Object, b"object/1", &wire, limit).unwrap(),
            data
        );
        assert_eq!(
            keys.seal(Kind::Object, b"object/1", data, limit - 1),
            Err(Error::Limit)
        );
        assert_eq!(
            keys.open(Kind::Object, b"object/2", &wire, limit),
            Err(Error::Authentication)
        );
        assert_eq!(
            keys.open(Kind::Manifest, b"object/1", &wire, limit),
            Err(Error::Authentication)
        );
        wire[limit - 1] ^= 1;
        assert_eq!(
            keys.open(Kind::Object, b"object/1", &wire, limit),
            Err(Error::Authentication)
        );
    }

    #[test]
    fn object_roundtrip_rejects_swapped_blocks_and_oversize_requests() {
        let keys = Keys::expand(&[8; 32]).unwrap();
        let data = vec![0x6a; 8_000_000 - OVERHEAD + 2];
        let sha = Sha256::digest(&data).into();
        let mut blocks = Vec::new();
        let count = split_object(
            &keys,
            &data[..],
            data.len() as u64,
            &sha,
            SyncChunkSize::Mb8,
            |index, wire| {
                assert_eq!(index as usize, blocks.len());
                blocks.push(wire.to_vec());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(blocks[0].len(), 8_000_000);
        assert_eq!(blocks[1].len(), 2 + OVERHEAD);
        let mut restored = Vec::new();
        join_object(
            &keys,
            &mut restored,
            data.len() as u64,
            &sha,
            SyncChunkSize::Mb8,
            |i, max| {
                let wire = blocks[i as usize].clone();
                assert!(wire.len() <= max);
                Ok(wire)
            },
        )
        .unwrap();
        assert_eq!(restored, data);
        assert_eq!(
            join_object(
                &keys,
                std::io::sink(),
                data.len() as u64,
                &sha,
                SyncChunkSize::Mb8,
                |i, _| { Ok(blocks[1 - i as usize].clone()) }
            ),
            Err(Error::Limit)
        );
        assert_eq!(
            split_object(
                &keys,
                std::io::empty(),
                64_000_001,
                &sha,
                SyncChunkSize::Mb8,
                |_, _| { panic!("oversized object staged a block") }
            ),
            Err(Error::Limit)
        );
    }

    #[test]
    fn refuses_unknown_versions_and_unbounded_kdf_parameters_before_derivation() {
        let mut file = KeyFile {
            v: 2,
            kdf: "argon2id".into(),
            salt: [0; 32],
            verifier: [0; 8],
            params: KDF_V1,
        };
        assert!(matches!(file.unlock("short"), Err(Error::Derive)));
        file.v = 1;
        file.params.m_kib = u32::MAX;
        assert!(matches!(file.unlock("short"), Err(Error::Derive)));
        let mut value = serde_json::to_value(file).unwrap();
        value.as_object_mut().unwrap().remove("params");
        assert!(serde_json::from_value::<KeyFile>(value).is_err());
    }

    #[test]
    fn derives_matching_keys_and_rejects_short_password() {
        let salt = [3; 32];
        assert!(matches!(Keys::derive("short", &salt), Err(Error::Password)));
        let (file, a) = KeyFile::create("test passphrase").unwrap();
        let encoded = serde_json::to_vec(&file).unwrap();
        let decoded: KeyFile = serde_json::from_slice(&encoded).unwrap();
        let b = decoded.unlock("test passphrase").unwrap();
        assert!(matches!(
            decoded.unlock("wrong passphrase"),
            Err(Error::Authentication)
        ));
        assert_eq!(a.verifier(), b.verifier());
        assert_eq!(a.object_id(&[2; 32]), b.object_id(&[2; 32]));
        assert_ne!(a.object_id(&[2; 32]), a.object_id(&[4; 32]));
    }
}
