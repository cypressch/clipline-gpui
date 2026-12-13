use super::super::invalid;
use crate::sync_lan::FrameCodec;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io, net::TcpStream};

pub const BLOCK: usize = 1024 * 1024;
pub const MANIFEST: usize = 3_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub digest: String,
    pub card: String,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action { Poll, Pause, Cancel }

#[derive(Debug, Serialize, Deserialize)]
pub enum Decision { Pending, Accepted(Vec<u64>), Declined }

#[derive(Debug)]
pub enum Frame {
    Caps,
    Offer(Offer, Vec<u8>),
    Decision(Decision),
    Resume(Offer),
    Data(u32, u64, Vec<u8>),
    Ack(u32, u64),
    Control(Action, bool),
    Finish,
    Result(bool),
    /// 已认证接收端请求发送方续传，或一端请求撤销对端的原任务。
    Request(Offer, Option<bool>),
}

fn json<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|_| invalid())
}

fn append(out: &mut Vec<u8>, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(out, value).map_err(io::Error::other)
}

impl Frame {
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut out = vec![match self {
            Self::Caps => 1, Self::Offer(..) => 2, Self::Decision(..) => 3,
            Self::Resume(..) => 4, Self::Data(..) => 5, Self::Ack(..) => 6,
            Self::Control(..) => 7, Self::Finish => 8, Self::Result(..) => 9, Self::Request(..) => 10,
        }];
        match self {
            Self::Caps => out.extend(b"\x01"),
            Self::Offer(offer, bytes) if bytes.len() <= MANIFEST => {
                append(&mut out, offer)?;
                if out.len() > 1025 { return Err(invalid()); }
                out.push(b'\n');
                out.extend(bytes);
            }
            Self::Decision(water) => append(&mut out, water)?,
            Self::Resume(offer) => append(&mut out, offer)?,
            Self::Data(idx, offset, bytes) if (1..=BLOCK).contains(&bytes.len()) => {
                out.extend(idx.to_be_bytes());
                out.extend(offset.to_be_bytes());
                out.extend(bytes);
            }
            Self::Ack(idx, offset) => append(&mut out, &(*idx, *offset))?,
            Self::Control(action, reply) => append(&mut out, &(*action, *reply))?,
            Self::Finish => (),
            Self::Result(ok) => append(&mut out, ok)?,
            Self::Request(offer, cancel_send) => append(&mut out, &(offer, cancel_send))?,
            _ => return Err(invalid()),
        }
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (&kind, body) = bytes.split_first().ok_or_else(invalid)?;
        Ok(match kind {
            1 if body == [1] => Self::Caps,
            2 => {
                let split = body.iter().take(1025).position(|&b| b == b'\n').ok_or_else(invalid)?;
                let manifest = &body[split + 1..];
                if manifest.len() > MANIFEST { return Err(invalid()); }
                Self::Offer(json(&body[..split])?, manifest.to_vec())
            }
            3 if body.len() <= 48_001 => Self::Decision(json(body)?),
            4 if body.len() <= 1024 => Self::Resume(json(body)?),
            5 if (13..=12 + BLOCK).contains(&body.len()) => Self::Data(
                u32::from_be_bytes(body[..4].try_into().unwrap()),
                u64::from_be_bytes(body[4..12].try_into().unwrap()), body[12..].to_vec()),
            6 if body.len() <= 64 => { let (i, n) = json(body)?; Self::Ack(i, n) }
            7 if body.len() <= 32 => { let (action, reply) = json(body)?; Self::Control(action, reply) }
            8 if body.is_empty() => Self::Finish,
            9 if body.len() <= 5 => Self::Result(json(body)?),
            10 if body.len() <= 1024 => { let (offer, cancel_send) = json(body)?; Self::Request(offer, cancel_send) },
            _ => return Err(invalid()),
        })
    }
}

pub struct Channel<'a> {
    pub wire: &'a mut TcpStream,
    pub out: FrameCodec,
    pub input: FrameCodec,
}

impl Channel<'_> {
    pub fn send(&mut self, frame: Frame) -> io::Result<()> {
        self.out.send(&mut *self.wire, &frame.encode()?)
    }

    pub fn recv(&mut self) -> io::Result<Frame> {
        Frame::decode(&self.input.receive(&mut *self.wire)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_frame_and_oversize_manifest() {
        assert_eq!(Frame::decode(&[10]).unwrap_err().kind(), io::ErrorKind::InvalidData);
        let offer = Offer { id: "id".into(), digest: "digest".into(), card: "card".into(), total: 0 };
        let mut bytes = Frame::Offer(offer, vec![b' '; MANIFEST]).encode().unwrap();
        assert!(matches!(Frame::decode(&bytes).unwrap(), Frame::Offer(_, manifest) if manifest.len() == MANIFEST));
        bytes.push(b' ');
        assert_eq!(Frame::decode(&bytes).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
