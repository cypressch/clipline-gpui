//! 局域网握手、一次性配对码校验与加密帧。
#![allow(dead_code)]

use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead, aead::Payload};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::io::{self, Read, Write};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
pub enum Role {
    Client,
    Server,
}

impl Role {
    fn label(self) -> &'static [u8] {
        match self {
            Self::Client => b"clipline/hello/client",
            Self::Server => b"clipline/hello/server",
        }
    }
}

/// 握手字段定宽；设备身份取自已登记绑定，不信任网络自报名字。
pub struct Hello {
    pub device: [u8; 16],
    pub ephemeral: [u8; 32],
    pub nonce: [u8; 32],
}

fn transcript(client: &Hello, server: &Hello) -> [u8; 161] {
    let mut bytes = [0; 161];
    bytes[0] = 1;
    for (dst, src) in bytes[1..].chunks_exact_mut(16).zip([
        &client.device[..],
        &server.device,
        &client.ephemeral[..16],
        &client.ephemeral[16..],
        &server.ephemeral[..16],
        &server.ephemeral[16..],
        &client.nonce[..16],
        &client.nonce[16..],
        &server.nonce[..16],
        &server.nonce[16..],
    ]) {
        dst.copy_from_slice(src);
    }
    bytes
}

pub fn new_secret() -> Result<StaticSecret, getrandom::Error> {
    let mut bytes = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *bytes)?;
    Ok(StaticSecret::from(*bytes))
}

/// 仅在身份文件不存在时创建；损坏不换身份，避免旧配对被静默废弃。
pub fn load_identity(root: &std::path::Path) -> std::io::Result<StaticSecret> {
    use super::sync_secret::{Slot, create_identity, load};
    use std::io::ErrorKind;
    let bytes = match load(root, Slot::Identity) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let key =
                new_secret().map_err(|_| std::io::Error::other("Identity entropy unavailable"))?;
            let bytes = Zeroizing::new(key.to_bytes());
            match create_identity(root, &bytes) {
                Ok(()) => return Ok(key),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => load(root, Slot::Identity)?,
                Err(err) => return Err(err),
            }
        }
        Err(err) => return Err(err),
    };
    let key = Zeroizing::new(<[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| invalid_frame())?);
    Ok(StaticSecret::from(*key))
}

fn proof_mac(
    key: &StaticSecret,
    peer: [u8; 32],
    role: Role,
    client: &Hello,
    server: &Hello,
) -> Option<Hmac<Sha256>> {
    let shared = key.diffie_hellman(&PublicKey::from(peer));
    if !shared.was_contributory() {
        return None;
    }
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(shared.as_bytes()).ok()?;
    mac.update(role.label());
    mac.update(&transcript(client, server));
    Some(mac)
}

pub fn prove(
    key: &StaticSecret,
    peer: [u8; 32],
    role: Role,
    client: &Hello,
    server: &Hello,
) -> Option<[u8; 32]> {
    Some(
        proof_mac(key, peer, role, client, server)?
            .finalize()
            .into_bytes()
            .into(),
    )
}

pub fn verify(
    key: &StaticSecret,
    peer: [u8; 32],
    role: Role,
    client: &Hello,
    server: &Hello,
    proof: &[u8; 32],
) -> bool {
    proof_mac(key, peer, role, client, server).is_some_and(|mac| mac.verify_slice(proof).is_ok())
}

/// 每方向单独派生密钥，不能把一端的帧反射回该端。
pub fn session_keys(
    secret: StaticSecret,
    role: Role,
    client: &Hello,
    server: &Hello,
) -> Option<Zeroizing<[u8; 64]>> {
    let (local, peer) = match role {
        Role::Client => (&client.ephemeral, server.ephemeral),
        Role::Server => (&server.ephemeral, client.ephemeral),
    };
    if &PublicKey::from(&secret).to_bytes() != local {
        return None;
    }
    let shared = secret.diffie_hellman(&PublicKey::from(peer));
    if !shared.was_contributory() {
        return None;
    }
    let bytes = transcript(client, server);
    let mut keys = Zeroizing::new([0; 64]);
    Hkdf::<Sha256>::new(Some(&bytes), shared.as_bytes())
        .expand(b"clipline/lan/frame-keys", &mut *keys)
        .ok()?;
    Some(keys)
}

/// 先交换承诺，再揭示临时公钥、随机数与长期公钥。
fn pair_commitment(role: Role, hello: &Hello, identity: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"clipline/lan/pair-commit/v1");
    hash.update(role.label());
    hash.update(hello.device);
    hash.update(hello.ephemeral);
    hash.update(hello.nonce);
    hash.update(identity);
    hash.finalize().into()
}

fn valid_commitments(
    client: (&Hello, &[u8; 32], &[u8; 32]),
    server: (&Hello, &[u8; 32], &[u8; 32]),
) -> bool {
    let (c, c_key, c_commit) = client;
    let (s, s_key, s_commit) = server;
    c.device != s.device
        && c_key != s_key
        && c_key != &[0; 32]
        && s_key != &[0; 32]
        && pair_commitment(Role::Client, c, c_key) == *c_commit
        && pair_commitment(Role::Server, s, s_key) == *s_commit
}

pub(super) fn new_pairing_code() -> io::Result<Zeroizing<String>> {
    loop {
        let mut bytes = [0; 4];
        getrandom::fill(&mut bytes).map_err(|_| invalid_frame())?;
        let value = u32::from_le_bytes(bytes);
        // 拒绝超出的尾段，保证一百万种组合等概率。
        if value < 4_294_000_000 {
            return Ok(Zeroizing::new(format!("{:06}", value % 1_000_000)));
        }
    }
}

pub fn valid_pairing_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|digit| digit.is_ascii_digit())
}

/// 未校验配对码前不可用来登记。已配对的传输还会另行核对已登记公钥。
pub struct PendingPairing {
    role: Role,
    client: [u8; 32],
    server: [u8; 32],
    device: [u8; 16],
    identity: [u8; 32],
    out: FrameCodec,
    input: FrameCodec,
}

impl PendingPairing {
    pub(super) fn into_verified_session(self) -> (FrameCodec, FrameCodec) {
        (self.out, self.input)
    }

    pub(super) fn identity(&self) -> ([u8; 16], [u8; 32]) {
        (self.device, self.identity)
    }

    pub(super) fn authenticate<W: Read + Write>(
        mut self,
        wire: &mut W,
        code: &str,
    ) -> io::Result<(FrameCodec, FrameCodec)> {
        let rejected = || io::Error::new(io::ErrorKind::PermissionDenied, "Pairing code rejected");
        if !valid_pairing_code(code) {
            return Err(rejected());
        }
        // 将密码认证绑定到当前连接和双方身份。不传输六位码，也不发送可离线试码的摘要。
        let client = Identity::new(&self.client);
        let server = Identity::new(&self.server);
        let password = Password::new(code.as_bytes());
        let (pake, message) = match self.role {
            Role::Client => Spake2::<Ed25519Group>::start_a(&password, &client, &server),
            Role::Server => Spake2::<Ed25519Group>::start_b(&password, &client, &server),
        };
        self.out.send(&mut *wire, &message)?;
        wire.flush()?;
        let remote = self.input.receive(&mut *wire)?;
        let secret = Zeroizing::new(pake.finish(&remote).map_err(|_| rejected())?);
        let proof = |role: Role| {
            let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&secret).expect("HMAC key");
            mac.update(b"clipline/lan/pair-code/v2");
            mac.update(role.label());
            mac.update(&self.client);
            mac.update(&self.server);
            mac
        };
        let send_proof = |out: &mut FrameCodec, wire: &mut W| -> io::Result<()> {
            out.send(&mut *wire, &proof(self.role).finalize().into_bytes())?;
            wire.flush()
        };
        match self.role {
            Role::Client => {
                send_proof(&mut self.out, wire)?;
                let remote = self.input.receive(&mut *wire)?;
                proof(Role::Server).verify_slice(&remote).map_err(|_| rejected())?;
            }
            Role::Server => {
                let remote = self.input.receive(&mut *wire)?;
                let accepted = proof(Role::Client).verify_slice(&remote).is_ok();
                if !accepted {
                    self.out.send(&mut *wire, &[])?;
                    wire.flush()?;
                    return Err(rejected());
                }
                send_proof(&mut self.out, wire)?;
            }
        }
        Ok((self.out, self.input))
    }
}

pub(super) fn device_id(public: &[u8; 32]) -> [u8; 16] {
    let mut id = [0; 16];
    Hkdf::<Sha256>::new(None, public)
        .expand(b"clipline/lan/device-id/v1", &mut id)
        .expect("fixed HKDF output length");
    id
}

/// 在已限时的双工连接上交换绑定身份的配对握手；登记前必须双向确认。
pub fn exchange_pairing(
    wire: &mut (impl Read + Write),
    role: Role,
    identity: &StaticSecret,
) -> std::io::Result<PendingPairing> {
    let ephemeral = new_secret().map_err(|_| invalid_frame())?;
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| invalid_frame())?;
    let public = PublicKey::from(identity).to_bytes();
    let local = Hello {
        device: device_id(&public),
        ephemeral: PublicKey::from(&ephemeral).to_bytes(),
        nonce,
    };
    let local_commit = pair_commitment(role, &local, &public);
    let mut remote_commit = [0; 32];
    wire.write_all(&local_commit)?;
    wire.flush()?;
    wire.read_exact(&mut remote_commit)?;
    wire.write_all(&local.device)?;
    wire.write_all(&local.ephemeral)?;
    wire.write_all(&local.nonce)?;
    wire.write_all(&public)?;
    wire.flush()?;
    let mut remote = Hello {
        device: [0; 16],
        ephemeral: [0; 32],
        nonce: [0; 32],
    };
    let mut remote_public = [0; 32];
    wire.read_exact(&mut remote.device)?;
    wire.read_exact(&mut remote.ephemeral)?;
    wire.read_exact(&mut remote.nonce)?;
    wire.read_exact(&mut remote_public)?;
    if remote.device != device_id(&remote_public) {
        return Err(invalid_frame());
    }
    let other = match role {
        Role::Client => Role::Server,
        Role::Server => Role::Client,
    };
    let local_parts = (&local, &public, &local_commit);
    let remote_parts = (&remote, &remote_public, &remote_commit);
    let (c, s) = match role {
        Role::Client => (local_parts, remote_parts),
        Role::Server => (remote_parts, local_parts),
    };
    if !valid_commitments(c, s) {
        return Err(invalid_frame());
    }
    let keys = session_keys(ephemeral, role, c.0, s.0).ok_or_else(invalid_frame)?;
    let (mut out, mut input) = FrameCodec::pair(&keys, role);
    let proof = prove(identity, remote_public, role, c.0, s.0).ok_or_else(invalid_frame)?;
    out.send(&mut *wire, &proof)?;
    wire.flush()?;
    let proof = input.receive(&mut *wire)?;
    let proof = proof.as_slice().try_into().map_err(|_| invalid_frame())?;
    if !verify(identity, remote_public, other, c.0, s.0, proof) {
        return Err(invalid_frame());
    }
    Ok(PendingPairing {
        role,
        client: *c.2,
        server: *s.2,
        device: remote.device,
        identity: remote_public,
        out,
        input,
    })
}

const FRAME_OVERHEAD: usize = 8 + 24 + 16;
const MAX_FRAME: usize = 4_000_000;

/// 独立维护发送和接收序号。遇到任何读写或认证失败，调用者必须丢弃连接。
pub struct FrameCodec {
    key: Zeroizing<[u8; 32]>,
    sequence: u64,
}

impl FrameCodec {
    pub fn pair(keys: &Zeroizing<[u8; 64]>, role: Role) -> (Self, Self) {
        let (out, input) = match role {
            Role::Client => (&keys[..32], &keys[32..]),
            Role::Server => (&keys[32..], &keys[..32]),
        };
        let codec = |bytes: &[u8]| Self {
            key: Zeroizing::new(bytes.try_into().expect("32-byte key")),
            sequence: 0,
        };
        (codec(out), codec(input))
    }

    pub fn send(&mut self, wire: impl Write, bytes: &[u8]) -> io::Result<()> {
        self.send_observed(wire, bytes, |_, _| {})
    }

    pub(super) fn send_observed(
        &mut self,
        mut wire: impl Write,
        bytes: &[u8],
        mut progress: impl FnMut(u64, u64),
    ) -> io::Result<()> {
        if bytes.len() > MAX_FRAME - FRAME_OVERHEAD {
            return Err(invalid_frame());
        }
        let next = self.sequence.checked_add(1).ok_or_else(invalid_frame)?;
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce)
            .map_err(|_| std::io::Error::other("Frame nonce unavailable"))?;
        let mut header = [0; 12];
        header[..4].copy_from_slice(&((bytes.len() + FRAME_OVERHEAD) as u32).to_be_bytes());
        header[4..].copy_from_slice(&self.sequence.to_be_bytes());
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let sealed = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: bytes,
                    aad: &header,
                },
            )
            .map_err(|_| invalid_frame())?;
        wire.write_all(&header)?;
        wire.write_all(&nonce)?;
        // 同一个加密帧，按实际已写字节更新进度，不改帧与分块格式。
        let total = sealed.len() as u64;
        progress(0, total);
        let mut written = 0;
        let mut reported = 0;
        while written < sealed.len() {
            match wire.write(&sealed[written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    written += n;
                    if written == sealed.len() || written - reported >= 64 * 1024 {
                        progress(written as u64, total);
                        reported = written;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        self.sequence = next;
        Ok(())
    }

    pub fn receive(&mut self, wire: impl Read) -> std::io::Result<Zeroizing<Vec<u8>>> {
        self.receive_limited(wire, MAX_FRAME - FRAME_OVERHEAD)
    }

    pub(super) fn receive_limited(&mut self, mut wire: impl Read, max_payload: usize) -> std::io::Result<Zeroizing<Vec<u8>>> {
        let mut header = [0; 12];
        wire.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let seq = u64::from_be_bytes(header[4..].try_into().unwrap());
        if !(FRAME_OVERHEAD..=MAX_FRAME).contains(&length)
            || length - FRAME_OVERHEAD > max_payload || seq != self.sequence {

            return Err(invalid_frame());
        }
        let next = self.sequence.checked_add(1).ok_or_else(invalid_frame)?;
        let mut nonce = [0; 24];
        wire.read_exact(&mut nonce)?;
        let mut bytes = vec![0; length - 8 - nonce.len()];
        wire.read_exact(&mut bytes)?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let opened = cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &bytes,
                    aad: &header,
                },
            )
            .map_err(|_| invalid_frame())?;
        self.sequence = next;
        Ok(Zeroizing::new(opened))
    }
}

fn invalid_frame() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "Invalid encrypted sync frame",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_survives_reopen_and_is_not_replaced_when_corrupt() {
        let root = tempfile::tempdir().unwrap();
        let key = load_identity(root.path()).unwrap();
        assert_eq!(
            PublicKey::from(&key),
            PublicKey::from(&load_identity(root.path()).unwrap())
        );
        let path = root.path().join("sync/identity.bin");
        std::fs::write(&path, b"invalid DPAPI envelope").unwrap();
        assert!(load_identity(root.path()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"invalid DPAPI envelope");
    }

    #[test]
    fn correct_receiver_code_authenticates_both_identities_over_tcp() {
        use std::{
            net::{TcpListener, TcpStream},
            time::Duration,
        };
        fn configure(stream: &TcpStream) {
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut wire, _) = listener.accept().unwrap();
            configure(&wire);
            let pending =
                exchange_pairing(&mut wire, Role::Server, &StaticSecret::from([12; 32])).unwrap();
            let (device, key) = pending.identity();
            let (mut tx, mut rx) = pending.authenticate(&mut wire, "002147").unwrap();
            assert_eq!(device, device_id(&key));
            assert_eq!(
                key,
                PublicKey::from(&StaticSecret::from([11; 32])).to_bytes()
            );
            assert_eq!(&*rx.receive(&mut wire).unwrap(), b"client");
            tx.send(&mut wire, b"server").unwrap();
        });
        let mut wire = TcpStream::connect(address).unwrap();
        configure(&wire);
        let pending =
            exchange_pairing(&mut wire, Role::Client, &StaticSecret::from([11; 32])).unwrap();
        let (device, key) = pending.identity();
        let (mut tx, mut rx) = pending.authenticate(&mut wire, "002147").unwrap();
        assert_eq!(device, device_id(&key));
        assert_eq!(
            key,
            PublicKey::from(&StaticSecret::from([12; 32])).to_bytes()
        );
        tx.send(&mut wire, b"client").unwrap();
        assert_eq!(&*rx.receive(&mut wire).unwrap(), b"server");
        server.join().unwrap();
    }

    #[test]
    fn wrong_receiver_code_gives_neither_end_a_verified_session() {
        use std::{
            net::{TcpListener, TcpStream},
            time::Duration,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        for wire in [&client, &server] {
            wire.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            wire.set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
        }
        let server = std::thread::spawn(move || {
            let pending =
                exchange_pairing(&mut server, Role::Server, &StaticSecret::from([12; 32])).unwrap();
            assert!(
                matches!(pending.authenticate(&mut server, "654321"), Err(err) if err.kind() == io::ErrorKind::PermissionDenied)
            );
        });
        let pending =
            exchange_pairing(&mut client, Role::Client, &StaticSecret::from([11; 32])).unwrap();
        assert!(
            matches!(pending.authenticate(&mut client, "654320"), Err(err) if err.kind() == io::ErrorKind::PermissionDenied)
        );
        server.join().unwrap();
    }

    #[test]
    fn observed_frame_reports_short_writes_and_still_decodes() {
        struct ShortWriter(Vec<u8>);
        impl Write for ShortWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.write(&bytes[..bytes.len().min(32 * 1024)])
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let keys = Zeroizing::new([4; 64]);
        let (mut tx, _) = FrameCodec::pair(&keys, Role::Client);
        let (_, mut rx) = FrameCodec::pair(&keys, Role::Server);
        let mut wire = ShortWriter(Vec::new());
        let plaintext = vec![9; 160 * 1024];
        let mut progress = Vec::new();
        tx.send_observed(&mut wire, &plaintext, |done, total| progress.push((done, total)))
            .unwrap();
        let total = (plaintext.len() + 16) as u64;
        assert_eq!(progress, [(0, total), (65536, total), (131072, total), (total, total)]);
        assert_eq!(&*rx.receive(&wire.0[..]).unwrap(), &plaintext);
    }

    #[test]
    fn frames_reject_reflection_replay_tampering_and_oversized_lengths() {
        let mut raw = [4; 64];
        raw[32..].fill(5);
        let keys = Zeroizing::new(raw);
        let (mut tx, mut reflection) = FrameCodec::pair(&keys, Role::Client);
        let (_, mut rx) = FrameCodec::pair(&keys, Role::Server);
        let mut first = Vec::new();
        tx.send(&mut first, b"first").unwrap();
        assert!(reflection.receive(&first[..]).is_err());
        assert_eq!(&*rx.receive(&first[..]).unwrap(), b"first");
        assert!(rx.receive(&first[..]).is_err());
        let mut second = Vec::new();
        tx.send(&mut second, b"second").unwrap();
        let end = second.len() - 1;
        second[end] ^= 1;
        assert!(rx.receive(&second[..]).is_err());
        second[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(rx.receive(&second[..12]).is_err());
    }

    #[test]
    fn proof_binds_role_nonce_and_stored_identity() {
        let a = StaticSecret::from([1; 32]);
        let b = StaticSecret::from([2; 32]);
        let pa = PublicKey::from(&a).to_bytes();
        let pb = PublicKey::from(&b).to_bytes();
        let ea = StaticSecret::from([3; 32]);
        let eb = StaticSecret::from([4; 32]);
        let client = Hello {
            device: [7; 16],
            ephemeral: PublicKey::from(&ea).to_bytes(),
            nonce: [8; 32],
        };
        let mut server = Hello {
            device: [9; 16],
            ephemeral: PublicKey::from(&eb).to_bytes(),
            nonce: [10; 32],
        };
        let proof = prove(&a, pb, Role::Client, &client, &server).unwrap();
        assert!(verify(&b, pa, Role::Client, &client, &server, &proof));
        assert!(!verify(&b, pa, Role::Server, &client, &server, &proof));
        assert!(!verify(&b, pb, Role::Client, &client, &server, &proof));
        assert!(prove(&a, [0; 32], Role::Client, &client, &server).is_none());
        let keys = session_keys(ea, Role::Client, &client, &server).unwrap();
        let peer_keys = session_keys(eb, Role::Server, &client, &server).unwrap();
        assert_eq!(&*keys, &*peer_keys);
        assert_ne!(keys[..32], keys[32..]);
        let a_commit = pair_commitment(Role::Client, &client, &pa);
        let b_commit = pair_commitment(Role::Server, &server, &pb);
        let c = (&client, &pa, &a_commit);
        let s = (&server, &pb, &b_commit);
        assert!(valid_commitments(c, s));
        assert!(!valid_commitments(c, (&server, &pa, &b_commit)));
        server.nonce[0] ^= 1;
        assert!(!valid_commitments(c, (&server, &pb, &b_commit)));
        assert!(!verify(&b, pa, Role::Client, &client, &server, &proof));
    }
}
