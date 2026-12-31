//! LAN 配对与加密收发。发现结果只作为地址提示，不建立信任。

mod media;
mod pairing;

pub use media::{MediaControl, SendFailure, classify_send_failure, dismiss_media, request_media_accept,
    control_media, restore_media, send_image, send_media};
mod peers;
mod service;
mod transfer;

use clip_store::db;
use std::{
    io,
    net::TcpStream,
    time::Duration,
};

pub use pairing::{PairFailure, PairJob, PairState, address, start, valid_pairing_code};
pub use peers::{CustomScope, Groups, Peer, Presence, disconnect, peers, reconnect, remove, save_scope};
pub use service::{card_queue_revision, cards_queued, queue_cards, wake};
pub use transfer::{TRANSFER, paused, transfer};
pub(crate) use service::nudge;

const IO_TIMEOUT: Duration = Duration::from_secs(4);

const LAN_SALT: &[u8; 32] = b"ClipLine LAN passphrase v1......";

fn prepare(wire: &TcpStream) -> io::Result<()> {
    // Windows 的连接会继承监听器的非阻塞模式，握手读写需要等待对端。
    wire.set_nonblocking(false)?;
    wire.set_read_timeout(Some(IO_TIMEOUT))?;
    wire.set_write_timeout(Some(IO_TIMEOUT))?;
    wire.set_nodelay(true)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid LAN sync state or message",
    )
}

fn database<T>(f: impl FnOnce(&mut db::Db) -> rusqlite::Result<T>) -> io::Result<T> {
    db::with(f).ok_or_else(invalid)?.map_err(io::Error::other)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
