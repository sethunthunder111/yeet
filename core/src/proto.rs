//! What goes over the wire: a small JSON header, then an optional binary blob.

use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 47631;
/// Before a device has proved itself it may only send tiny frames.
pub const STRANGER_LIMIT: usize = 4 * 1024;
pub const JSON_LIMIT: usize = 48 * 1024 * 1024;
pub const BLOB_LIMIT: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Desktop,
    Phone,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileMeta {
    /// Relative, `/` separated. Never trusted: see `paths::clean`.
    pub path: String,
    pub size: u64,
    #[serde(default)]
    pub mtime: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // First frame on a connection.
    Session { v: u32, name: String, role: Role },
    Data { transfer: String, attempt: u32 },
    /// A connection for what's only worth something right now: the phone's picture one way, the mouse the other.
    Live,
    /// The device that scanned or typed the code is on the dialing end.
    PairJoin { v: u32 },
    /// The device showing the code is on the dialing end.
    PairInvite { v: u32 },

    // Pairing. `pake` and `proof` are hex.
    PairA { name: String, pake: String },
    PairB { pake: String },
    PairProofA { proof: String },
    PairProofB { proof: String, name: String },
    PairNo { why: String },

    // Session.
    Welcome,
    Busy,
    Ping { n: u64 },
    Pong { n: u64 },
    Unpair,
    Offer { id: String, tag: String, files: Vec<FileMeta> },
    /// The blob is a bitmap of the pieces the receiver already has.
    Accept {
        id: String,
        attempt: u32,
        streams: u32,
        /// This side understands `Packing`.
        #[serde(default)]
        packing: bool,
        /// And packs that are parts of one long file.
        #[serde(default)]
        parts: bool,
    },
    /// The next pack is on its way into the folder. Without this a slow cable looks like a dead one.
    Packing { id: String, attempt: u32 },
    /// A sealed pack lies in the cable folder. `key` belongs to this batch and attempt alone.
    Pack {
        id: String,
        attempt: u32,
        n: u32,
        name: String,
        key: String,
        /// This pack is a part of a long file that's still being written: where it starts, how long it is,
        /// and how many packs the whole file has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<(u64, u64, u32)>,
    },
    /// Taken. There's room for another.
    PackOk {
        id: String,
        attempt: u32,
        #[serde(default)]
        name: String,
    },
    Done { id: String },
    Stop { id: String, why: String },
    /// Clipboard, notifications and the rest. The engine only carries these.
    /// `n` asks for an answer. Without one it is sent again on the next connection.
    App {
        body: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        n: Option<u64>,
    },
    AppOk { n: u64 },
    /// Open that connection to me. Only sent to a device that said it knows about it.
    LiveAsk,
}

pub struct Frame {
    pub msg: Msg,
    pub blob: Vec<u8>,
}

impl From<Msg> for Frame {
    fn from(msg: Msg) -> Self {
        Frame { msg, blob: Vec::new() }
    }
}

pub async fn write<W: AsyncWrite + Unpin>(w: &mut W, f: &Frame) -> io::Result<()> {
    let j = serde_json::to_vec(&f.msg)?;
    if j.len() > JSON_LIMIT || f.blob.len() > BLOB_LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too big"));
    }
    let mut head = Vec::with_capacity(8 + j.len());
    head.extend((j.len() as u32).to_be_bytes());
    head.extend((f.blob.len() as u32).to_be_bytes());
    head.extend(j);
    w.write_all(&head).await?;
    if !f.blob.is_empty() {
        w.write_all(&f.blob).await?;
    }
    w.flush().await
}

pub async fn read<R: AsyncRead + Unpin>(r: &mut R, stranger: bool) -> io::Result<Frame> {
    let jl = r.read_u32().await? as usize;
    let bl = r.read_u32().await? as usize;
    let (jm, bm) = if stranger { (STRANGER_LIMIT, 0) } else { (JSON_LIMIT, BLOB_LIMIT) };
    if jl > jm || bl > bm {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too big"));
    }
    let j = read_exact_grow(r, jl).await?;
    let blob = read_exact_grow(r, bl).await?;
    let msg = serde_json::from_slice(&j).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Frame { msg, blob })
}

/// Memory grows with what really arrives, not with what the header claims.
async fn read_exact_grow<R: AsyncRead + Unpin>(r: &mut R, len: usize) -> io::Result<Vec<u8>> {
    let mut v = Vec::with_capacity(len.min(256 * 1024));
    r.take(len as u64).read_to_end(&mut v).await?;
    if v.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(v)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("system randomness");
    b
}
