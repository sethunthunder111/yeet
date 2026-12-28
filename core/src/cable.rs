//! File data over a plain cable, as sealed packs left in a folder both sides can reach.
//!
//! The laptop reaches the phone's folder through the phone's own file access, so no driver,
//! no network and no developer setting is involved. Everything else stays on the session,
//! which also carries the key of each batch. A pack without its key is noise.

use crate::proto::{hex, random};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use std::{io, path::PathBuf};

/// The shared folder, seen from one side.
pub trait Shelf: Send + Sync {
    fn put(&self, name: &str, data: &[u8]) -> io::Result<()>;
    fn get(&self, name: &str) -> io::Result<Vec<u8>>;
    /// The phone tidies up. For the laptop this does nothing.
    fn remove(&self, _name: &str) {}
    /// One long file, written bit by bit. None: this side can't. A phone may take one long file at full speed
    /// and still need seconds for every new one, so this is far better than many short ones.
    fn begin(&self, _name: &str, _total: u64) -> Option<io::Result<Box<dyn Long>>> {
        None
    }
    /// A part of a file that may still be growing. An error can mean: not there yet.
    fn part(&self, _name: &str, _at: u64, _len: u64) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// The cable is off. Leave nothing behind, half-arrived files least of all.
    fn sweep(&self) {}
    /// Counts up while a `put` gets somewhere.
    fn moved(&self) -> u64 {
        0
    }
    /// Where the time went, for the log.
    fn note(&self) -> String {
        String::new()
    }
}

/// A long file being written. Dropped before `end`: given up.
pub trait Long {
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
    fn end(self: Box<Self>) -> io::Result<()>;
}
/// The longest of them, since the phone needs that much space on top of the file itself.
pub const LONGEST: u64 = 256 << 20;

/// Anything this small is there sooner over the network.
pub const WORTH: u64 = 200_000;

/// Pieces per pack, at most. The sender starts small and goes by how long they take.
pub const PACK: usize = 16;
pub const PACK_LIMIT: usize = (PACK + 1) * (crate::transfer::PIECE as usize + 40);
const PREFIX: &str = "pack-";

/// The phone's side: an ordinary folder.
pub struct Folder(pub PathBuf);

impl Folder {
    /// Ready for use, without leftovers of an earlier run.
    pub fn open(dir: PathBuf) -> io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let me = Self(dir);
        me.sweep();
        Ok(me)
    }
}
impl Shelf for Folder {
    fn sweep(&self) {
        for e in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(PREFIX) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    fn put(&self, name: &str, data: &[u8]) -> io::Result<()> {
        std::fs::write(self.0.join(name), data)
    }
    fn get(&self, name: &str) -> io::Result<Vec<u8>> {
        let p = self.0.join(name);
        if std::fs::metadata(&p)?.len() > PACK_LIMIT as u64 {
            return Err(io::Error::other("pack too big"));
        }
        std::fs::read(p)
    }
    fn part(&self, name: &str, at: u64, len: u64) -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek};
        if len > PACK_LIMIT as u64 {
            return Err(io::Error::other("pack too big"));
        }
        let mut f = std::fs::File::open(self.0.join(name))?;
        let has = f.metadata()?.len();
        if has < at + len {
            return Err(io::Error::other(format!("only {} KB of it are there, not {}", has / 1000, (at + len) / 1000)));
        }
        f.seek(io::SeekFrom::Start(at))?;
        let mut b = vec![0; len as usize];
        f.read_exact(&mut b)?;
        Ok(b)
    }
    fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.0.join(name));
    }
}

pub fn new_name() -> String {
    format!("{PREFIX}{}", hex(&random::<8>()))
}
/// Names come from the other side. Only ever our own kind.
pub fn good_name(n: &str) -> bool {
    n.strip_prefix(PREFIX).is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn sealer(key: &[u8]) -> io::Result<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key).map(LessSafeKey::new).map_err(|_| io::Error::other("bad key"))
}
/// Every key is used for one batch only, so the counter never repeats under it.
fn nonce(n: u32) -> Nonce {
    let mut b = [0u8; 12];
    b[8..].copy_from_slice(&n.to_be_bytes());
    Nonce::assume_unique_for_key(b)
}
/// How much sealing adds.
pub const SEAL: usize = 16;
pub fn seal(key: &[u8], n: u32, mut data: Vec<u8>) -> io::Result<Vec<u8>> {
    sealer(key)?.seal_in_place_append_tag(nonce(n), Aad::empty(), &mut data).map_err(|_| io::Error::other("couldn't seal"))?;
    Ok(data)
}
pub fn unseal(key: &[u8], n: u32, mut data: Vec<u8>) -> io::Result<Vec<u8>> {
    let l = sealer(key)?.open_in_place(nonce(n), Aad::empty(), &mut data).map_err(|_| io::Error::other("a pack arrived damaged"))?.len();
    data.truncate(l);
    Ok(data)
}
