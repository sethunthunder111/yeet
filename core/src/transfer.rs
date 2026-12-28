//! Moving files.
//!
//! A batch is cut into 1 MiB pieces. Several connections pull pieces from one
//! shared list, so one slow piece never holds up the rest. Each piece carries
//! its own BLAKE3 hash, checked before it touches the disk. If the connection
//! drops, the receiver says which pieces it has and only the rest are sent.

use crate::{
    paths,
    proto::{FileMeta, Msg},
    tls::Stream,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};

pub const PIECE: u64 = 1024 * 1024;
pub const STREAMS: u32 = 4;
const MAX_FILES: usize = 200_000;
const END: u32 = u32::MAX;

/// Something to send: a path, or an already open file (Android hands us those).
pub enum Source {
    Path(PathBuf),
    Open { file: File, name: String },
}

pub struct SendFile {
    pub meta: FileMeta,
    path: Option<PathBuf>,
    open: Mutex<Option<Arc<File>>>,
}

fn mtime_of(m: &fs::Metadata) -> Option<u64> {
    m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Turn dropped files and folders into a flat list with relative names.
pub fn expand(sources: Vec<Source>) -> io::Result<Vec<SendFile>> {
    fn walk(p: &Path, rel: String, out: &mut Vec<SendFile>, depth: u32) -> io::Result<()> {
        if out.len() >= MAX_FILES || depth > 30 {
            return Err(io::Error::other("too many files in one go"));
        }
        let m = fs::metadata(p)?;
        if m.is_dir() {
            let mut e: Vec<_> = fs::read_dir(p)?.collect::<Result<_, _>>()?;
            e.sort_by_key(|x| x.file_name());
            for x in e {
                // Links inside a folder are skipped: they can loop or lead elsewhere.
                if x.file_type()?.is_symlink() {
                    continue;
                }
                let n = x.file_name().to_string_lossy().replace('/', "_");
                walk(&x.path(), format!("{rel}/{n}"), out, depth + 1)?;
            }
        } else if m.is_file() {
            out.push(SendFile {
                meta: FileMeta { path: rel, size: m.len(), mtime: mtime_of(&m) },
                path: Some(p.into()),
                open: Mutex::new(None),
            });
        }
        Ok(())
    }
    let mut out = Vec::new();
    for s in sources {
        match s {
            Source::Path(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Drive".into());
                walk(&p, name, &mut out, 0)?;
            }
            Source::Open { file, name } => {
                let m = file.metadata()?;
                out.push(SendFile {
                    meta: FileMeta { path: name.replace('/', "_"), size: m.len(), mtime: mtime_of(&m) },
                    path: None,
                    open: Mutex::new(Some(Arc::new(file))),
                });
            }
        }
    }
    if out.is_empty() {
        return Err(io::Error::other("nothing to send"));
    }
    Ok(out)
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(f, buf, off)
}
#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, buf, off)
}
#[cfg(windows)]
fn read_at(f: &File, mut buf: &mut [u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match f.seek_read(buf, off)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                buf = &mut buf[n..];
                off += n as u64;
            }
        }
    }
    Ok(())
}
#[cfg(windows)]
fn write_at(f: &File, mut buf: &[u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, off)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

/// Which file and byte range a piece number stands for.
struct Plan {
    first: Vec<u32>,
    sizes: Vec<u64>,
    count: u32,
    total: u64,
}

impl Plan {
    fn new(files: &[FileMeta]) -> io::Result<Self> {
        let (mut first, mut n, mut total) = (Vec::with_capacity(files.len()), 0u64, 0u64);
        for f in files {
            first.push(n as u32);
            total = total.checked_add(f.size).ok_or_else(|| io::Error::other("bad sizes"))?;
            n += f.size.div_ceil(PIECE);
            if n >= END as u64 {
                return Err(io::Error::other("too big for one go"));
            }
        }
        Ok(Self { first, sizes: files.iter().map(|f| f.size).collect(), count: n as u32, total })
    }
    fn locate(&self, piece: u32) -> Option<(usize, u64, usize)> {
        if piece >= self.count {
            return None;
        }
        // The last file that starts at or before this piece and is not empty.
        let i = self.first.partition_point(|&x| x <= piece) - 1;
        let off = (piece - self.first[i]) as u64 * PIECE;
        Some((i, off, (self.sizes[i] - off).min(PIECE) as usize))
    }
    fn pieces_of(&self, file: usize) -> u32 {
        self.sizes[file].div_ceil(PIECE) as u32
    }
}

/// Progress both directions share.
pub struct Progress {
    pub bytes: AtomicU64,
    pub total: u64,
    pub started: Instant,
    pub touched: Mutex<Instant>,
    pub net: Mutex<String>,
    pub finished: AtomicBool,
    pub wake: Notify,
}

impl Progress {
    fn new(total: u64) -> Self {
        Self {
            bytes: AtomicU64::new(0),
            net: Default::default(),
            total,
            started: Instant::now(),
            touched: Mutex::new(Instant::now()),
            finished: AtomicBool::new(false),
            wake: Notify::new(),
        }
    }
    /// How the connection is doing, in the system's own numbers.
    fn see(&self, s: &Stream) {
        if let Some(t) = crate::net::tcp(s) {
            *self.net.lock().unwrap() = t;
        }
    }
    fn touch(&self) {
        *self.touched.lock().unwrap() = Instant::now();
    }
    pub fn idle(&self) -> Duration {
        self.touched.lock().unwrap().elapsed()
    }
}

// ---- sending ----

pub struct Outgoing {
    pub id: String,
    pub tag: String,
    pub files: Vec<SendFile>,
    plan: Plan,
    queue: Mutex<(u32, VecDeque<u32>)>,
    /// Room in the cable folder, per attempt.
    pub room: Mutex<(u32, Arc<tokio::sync::Semaphore>)>,
    /// Packs in the cable folder that nobody has confirmed yet.
    pub left: Mutex<Vec<(u32, String)>>,
    pub prog: Progress,
    pub failed: Mutex<Option<String>>,
}

impl Outgoing {
    pub fn new(id: String, tag: String, files: Vec<SendFile>) -> io::Result<Self> {
        let plan = Plan::new(&files.iter().map(|f| f.meta.clone()).collect::<Vec<_>>())?;
        let total = plan.total;
        Ok(Self {
            id,
            tag,
            files,
            plan,
            queue: Mutex::new((0, VecDeque::new())),
            left: Default::default(),
            room: Mutex::new((0, Arc::new(tokio::sync::Semaphore::new(0)))),
            prog: Progress::new(total),
            failed: Mutex::new(None),
        })
    }

    pub fn offer(&self) -> Msg {
        Msg::Offer {
            id: self.id.clone(),
            tag: self.tag.clone(),
            files: self.files.iter().map(|f| f.meta.clone()).collect(),
        }
    }

    /// The receiver told us what it already has. Queue the rest.
    pub fn accepted(&self, attempt: u32, have: &[u8]) {
        let mut q = self.queue.lock().unwrap();
        if attempt <= q.0 {
            return;
        }
        let mut done = 0u64;
        let mut todo = VecDeque::new();
        for p in 0..self.plan.count {
            if have.get(p as usize / 8).is_some_and(|b| b >> (p % 8) & 1 == 1) {
                done += self.plan.locate(p).map_or(0, |x| x.2 as u64);
            } else {
                todo.push_back(p);
            }
        }
        *q = (attempt, todo);
        self.prog.bytes.store(done, Relaxed);
        self.prog.touch();
    }

    fn next(&self, attempt: u32) -> Option<u32> {
        let mut q = self.queue.lock().unwrap();
        (q.0 == attempt).then(|| q.1.pop_front()).flatten()
    }

    fn read_piece(&self, piece: u32) -> io::Result<Vec<u8>> {
        let (i, off, len) = self.plan.locate(piece).ok_or_else(|| io::Error::other("bad piece"))?;
        let sf = &self.files[i];
        let f = {
            let mut o = sf.open.lock().unwrap();
            match (&*o, &sf.path) {
                (Some(f), _) => f.clone(),
                (None, Some(p)) => {
                    let f = Arc::new(File::open(p)?);
                    let m = f.metadata()?;
                    if m.len() != sf.meta.size || mtime_of(&m) != sf.meta.mtime {
                        return Err(io::Error::other(format!("{} changed while sending", sf.meta.path)));
                    }
                    *o = Some(f.clone());
                    f
                }
                _ => return Err(io::Error::other("file is closed")),
            }
        };
        let mut b = vec![0u8; 40 + len];
        read_at(&f, &mut b[40..], off)
            .map_err(|e| io::Error::new(e.kind(), format!("can't read {}: {e}", sf.meta.path)))?;
        b[..4].copy_from_slice(&piece.to_be_bytes());
        b[4..8].copy_from_slice(&(len as u32).to_be_bytes());
        let h = blake3::hash(&b[40..]);
        b[8..40].copy_from_slice(h.as_bytes());
        // Last piece of this file: let go of it, or thousands of small files stay open.
        if sf.path.is_some() && off + len as u64 == sf.meta.size {
            *sf.open.lock().unwrap() = None;
        }
        Ok(b)
    }

    /// Pieces for one long file, already divided into packs, and its size.
    pub fn portion(&self, attempt: u32) -> (Vec<Vec<u32>>, u64) {
        let (mut packs, mut size) = (vec![], 0u64);
        while size < crate::cable::LONGEST {
            let v: Vec<u32> = (0..4).map_while(|_| self.next(attempt)).collect();
            if v.is_empty() {
                break;
            }
            size += v.iter().filter_map(|p| self.plan.locate(*p)).map(|x| x.2 as u64 + 40).sum::<u64>() + crate::cable::SEAL as u64;
            packs.push(v);
        }
        (packs, size)
    }
    pub fn read_pack(&self, pieces: &[u32]) -> io::Result<Vec<u8>> {
        let mut v = Vec::with_capacity(pieces.len() * (PIECE as usize + 40) + crate::cable::SEAL);
        for p in pieces {
            v.extend(self.read_piece(*p).inspect_err(|e| {
                *self.failed.lock().unwrap() = Some(e.to_string());
                self.prog.wake.notify_one();
            })?);
        }
        Ok(v)
    }
    pub fn put_back(&self, attempt: u32, packs: Vec<Vec<u32>>) {
        let mut q = self.queue.lock().unwrap();
        if q.0 == attempt {
            packs.into_iter().flatten().rev().for_each(|p| q.1.push_front(p));
        }
    }
    /// Still wanted, by this attempt.
    pub fn wants(&self, attempt: u32) -> bool {
        self.queue.lock().unwrap().0 == attempt && !self.prog.finished.load(Relaxed)
    }

    /// The next few pieces in one block. Empty when nothing is left for this attempt.
    pub fn pack(&self, attempt: u32, most: usize) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        for _ in 0..most.min(crate::cable::PACK) {
            let Some(p) = self.next(attempt) else { break };
            v.extend(self.read_piece(p).inspect_err(|e| {
                *self.failed.lock().unwrap() = Some(e.to_string());
                self.prog.wake.notify_one();
            })?);
        }
        Ok(v)
    }
    pub fn packed(&self, data: usize) {
        self.prog.bytes.fetch_add(data as u64, Relaxed);
        self.prog.touch();
    }

    /// Feed one connection until the list is empty.
    pub async fn feed(self: Arc<Self>, mut s: Stream, attempt: u32) -> io::Result<()> {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(2);
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            while let Some(p) = me.next(attempt) {
                match me.read_piece(p) {
                    Ok(b) => {
                        if tx.blocking_send(b).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        *me.failed.lock().unwrap() = Some(e.to_string());
                        me.prog.wake.notify_one();
                        return;
                    }
                }
            }
        });
        while let Some(b) = rx.recv().await {
            s.write_all(&b).await?;
            self.prog.see(&s);
            self.prog.bytes.fetch_add(b.len() as u64 - 40, Relaxed);
            self.prog.touch();
        }
        if self.failed.lock().unwrap().is_some() {
            return Ok(());
        }
        s.write_all(&END.to_be_bytes()).await?;
        s.flush().await?;
        // Wait for the other side to hang up, so the tail is not cut off.
        let mut b = [0u8; 1];
        let _ = tokio::time::timeout(Duration::from_secs(20), s.read(&mut b)).await;
        let _ = s.shutdown().await;
        Ok(())
    }
}

// ---- receiving ----

const MARK: &str = ".nomedia";

/// Give every file its own place under `tmp`, even when names clash
/// (or only differ in case, which is a clash on Windows and Android).
fn stage(clean: &[Vec<String>], tmp: &Path) -> Vec<PathBuf> {
    let mut used: HashSet<String> = [MARK.to_string()].into();
    // Folder names keep the spelling they first arrived with.
    let mut dirs: HashMap<String, String> = HashMap::new();
    clean
        .iter()
        .map(|parts| {
            let (name, folders) = parts.split_last().unwrap();
            let mut at = String::new();
            for f in folders {
                let want = format!("{at}{f}/");
                at = dirs
                    .entry(want.to_lowercase())
                    .or_insert_with(|| {
                        // A file may already have this folder's name.
                        let mut n = want.clone();
                        while !used.insert(n.trim_end_matches('/').to_lowercase()) {
                            n = format!("{}_/", n.trim_end_matches('/'));
                        }
                        n
                    })
                    .clone();
            }
            let (stem, ext) = match name.rfind('.') {
                Some(i) if i > 0 => (&name[..i], &name[i..]),
                _ => (&name[..], ""),
            };
            let mut full = format!("{at}{name}");
            let mut n = 2;
            while !used.insert(full.to_lowercase()) {
                full = format!("{at}{stem} ({n}){ext}");
                n += 1;
            }
            tmp.join(full)
        })
        .collect()
}

/// Delete an unfinished folder, but only one that carries our name and our mark.
pub fn remove_ours(dir: &Path) {
    let named = dir.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("Unfinished "));
    let ours = named.is_some_and(|x| x.len() == 8 && x.bytes().all(|b| b.is_ascii_hexdigit()));
    let real = dir.symlink_metadata().is_ok_and(|m| m.is_dir());
    if ours && real && dir.join(MARK).is_file() {
        let _ = fs::remove_dir_all(dir);
    }
}

struct RecvState {
    have: Vec<u8>,
    left: u32,
    left_in: Vec<u32>,
    open: HashMap<usize, Arc<File>>,
    /// Given up: pieces still in flight must not bring files back.
    closed: bool,
}

pub struct Incoming {
    pub id: String,
    pub tag: String,
    pub files: Vec<FileMeta>,
    clean: Vec<Vec<String>>,
    /// Where each file sits inside `tmp` until the batch is complete.
    parts: Vec<PathBuf>,
    plan: Plan,
    out: PathBuf,
    tmp: PathBuf,
    st: Mutex<RecvState>,
    pub attempt: AtomicU32,
    pub live: AtomicU32,
    /// Parts of long files couldn't be read here. Ask for short ones.
    pub no_parts: AtomicBool,
    pub again: AtomicBool,
    /// Long files in the cable folder, and how many of their packs are done with.
    pub long: Mutex<HashMap<String, u32>>,
    /// Packs, time spent fetching them, the longest of those, and time spent putting them in place.
    cable: Mutex<(u32, Duration, Duration, Duration)>,
    pub prog: Progress,
    pub failed: Mutex<Option<String>>,
}

impl Incoming {
    pub fn new(id: String, tag: String, files: Vec<FileMeta>, out: &Path) -> io::Result<Self> {
        if files.is_empty() || files.len() > MAX_FILES {
            return Err(io::Error::other("bad file list"));
        }
        let clean = files
            .iter()
            .map(|f| paths::clean(&f.path).ok_or_else(|| io::Error::other("refused an unsafe file name")))
            .collect::<io::Result<Vec<_>>>()?;
        let plan = Plan::new(&files)?;
        fs::create_dir_all(out)?;
        let tmp = out.join(format!("Unfinished {}", crate::proto::hex(&crate::proto::random::<4>())));
        let parts = stage(&clean, &tmp);
        fs::create_dir(&tmp)?;
        // Marks the folder as ours to clean up, and keeps galleries out of it.
        File::create(tmp.join(MARK))?;
        for d in parts.iter().filter_map(|p| p.parent()).collect::<std::collections::BTreeSet<_>>() {
            fs::create_dir_all(d)?;
        }
        let left_in = (0..files.len()).map(|i| plan.pieces_of(i)).collect();
        Ok(Self {
            st: Mutex::new(RecvState {
                have: vec![0; plan.count.div_ceil(8) as usize],
                left: plan.count,
                left_in,
                open: HashMap::new(),
                closed: false,
            }),
            prog: Progress::new(plan.total),
            id,
            tag,
            files,
            clean,
            parts,
            plan,
            out: out.into(),
            tmp,
            attempt: AtomicU32::new(0),
            live: AtomicU32::new(0),
            no_parts: Default::default(),
            again: Default::default(),
            long: Default::default(),
            cable: Default::default(),
            failed: Mutex::new(None),
        })
    }

    pub fn have(&self) -> Vec<u8> {
        self.st.lock().unwrap().have.clone()
    }
    pub fn complete(&self) -> bool {
        self.st.lock().unwrap().left == 0
    }

    fn store(&self, piece: u32, hash: &[u8; 32], data: &[u8]) -> io::Result<()> {
        if blake3::hash(data) != *hash {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a piece arrived damaged"));
        }
        let (i, off, _) = self.plan.locate(piece).unwrap();
        let f = {
            let mut st = self.st.lock().unwrap();
            if st.closed {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "stopped"));
            }
            if st.have[piece as usize / 8] >> (piece % 8) & 1 == 1 {
                return Ok(());
            }
            match st.open.get(&i) {
                Some(f) => f.clone(),
                None => {
                    let f = File::options().write(true).create(true).truncate(false).open(&self.parts[i])?;
                    if self.plan.pieces_of(i) > 1 && f.metadata()?.len() == 0 {
                        // Reserve the space now: a full disk fails early and pieces can land in any order.
                        f.set_len(self.files[i].size)?;
                    }
                    let f = Arc::new(f);
                    st.open.insert(i, f.clone());
                    f
                }
            }
        };
        write_at(&f, data, off)?;
        let mut st = self.st.lock().unwrap();
        let (b, bit) = (piece as usize / 8, 1u8 << (piece % 8));
        if st.have[b] & bit == 0 {
            st.have[b] |= bit;
            st.left -= 1;
            st.left_in[i] -= 1;
            if st.left_in[i] == 0 {
                st.open.remove(&i);
                // While it is still open: on a phone every extra open costs a lot.
                self.stamp(i, &f);
            }
            self.prog.bytes.fetch_add(data.len() as u64, Relaxed);
        }
        Ok(())
    }

    fn stamp(&self, i: usize, f: &File) {
        if let Some(t) = self.files[i].mtime.and_then(|t| UNIX_EPOCH.checked_add(Duration::from_secs(t))) {
            let _ = f.set_modified(t);
        }
    }

    fn fail_if_disk(&self, e: &io::Error) {
        // Damage and drops are retried. Disk trouble is not going to fix itself.
        if !matches!(e.kind(), io::ErrorKind::InvalidData) {
            *self.failed.lock().unwrap() = Some(match e.kind() {
                io::ErrorKind::StorageFull => "not enough space".into(),
                _ => format!("can't save: {e}"),
            });
        }
    }

    /// Take in one block made by `pack`.
    pub fn done_with(&self, long: &str) -> u32 {
        let mut l = self.long.lock().unwrap();
        let n = l.entry(long.into()).or_insert(0);
        *n += 1;
        *n
    }
    pub fn took(&self, get: Duration, rest: Duration, note: String) {
        let mut c = self.cable.lock().unwrap();
        *c = (c.0 + 1, c.1 + get, c.2.max(get), c.3 + rest);
        *self.prog.net.lock().unwrap() = format!("by cable: {} packs, {} ms fetching them ({} at worst{note}), {} ms unpacking", c.0, c.1.as_millis(), c.2.as_millis(), c.3.as_millis());
    }

    /// More is on its way, says the other side.
    pub fn alive(&self) {
        self.prog.touch();
    }

    pub fn unpack(&self, mut b: &[u8]) -> io::Result<()> {
        while !b.is_empty() {
            let bad = || io::Error::other("a pack makes no sense");
            let (head, rest) = b.split_at_checked(40).ok_or_else(bad)?;
            let p = u32::from_be_bytes(head[..4].try_into().unwrap());
            let len = u32::from_be_bytes(head[4..8].try_into().unwrap()) as usize;
            if self.plan.locate(p).map(|x| x.2) != Some(len) {
                return Err(bad());
            }
            let (data, rest) = rest.split_at_checked(len).ok_or_else(bad)?;
            self.store(p, head[8..].try_into().unwrap(), data).inspect_err(|e| self.fail_if_disk(e))?;
            self.prog.touch();
            b = rest;
        }
        Ok(())
    }

    /// Drain one connection.
    pub async fn drain(self: Arc<Self>, mut s: Stream) -> io::Result<()> {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(u32, [u8; 32], Vec<u8>)>(3);
        let me = self.clone();
        let writer = tokio::task::spawn_blocking(move || -> io::Result<()> {
            while let Some((p, h, d)) = rx.blocking_recv() {
                if let Err(e) = me.store(p, &h, &d) {
                    me.fail_if_disk(&e);
                    return Err(e);
                }
                me.prog.touch();
            }
            Ok(())
        });
        let r = async {
            loop {
                let p = s.read_u32().await?;
                if p == END {
                    return Ok(());
                }
                let len = s.read_u32().await? as usize;
                let Some((_, _, want)) = self.plan.locate(p) else {
                    return Err(io::Error::other("piece out of range"));
                };
                if len != want {
                    return Err(io::Error::other("piece has the wrong size"));
                }
                let mut h = [0u8; 32];
                s.read_exact(&mut h).await?;
                let mut d = vec![0u8; len];
                // Every bit counts as a sign of life. On a slow link a whole piece can take half a minute.
                for part in d.chunks_mut(32 << 10) {
                    s.read_exact(part).await?;
                    self.prog.touch();
                }
                if tx.send((p, h, d)).await.is_err() {
                    return Ok(());
                }
            }
        }
        .await;
        drop(tx);
        let w = writer.await.map_err(io::Error::other)?;
        let _ = s.shutdown().await;
        r.and(w)
    }

    /// Everything is here: give the files their real names.
    pub fn finish(&self) -> io::Result<Vec<PathBuf>> {
        self.st.lock().unwrap().open.clear();
        for (i, part) in self.parts.iter().enumerate() {
            if self.files[i].size == 0 {
                self.stamp(i, &File::create(part)?);
            }
        }
        // One rename per top-level item, so a folder of thousands moves in one go.
        let mut done = HashSet::new();
        let mut result = Vec::new();
        for (i, part) in self.parts.iter().enumerate() {
            let top = part.strip_prefix(&self.tmp).unwrap().components().next().unwrap();
            if done.insert(top.as_os_str().to_owned()) {
                let to = paths::free_name(&self.out, &self.clean[i][0]);
                fs::rename(self.tmp.join(top), &to)?;
                result.push(to);
            }
        }
        remove_ours(&self.tmp);
        Ok(result)
    }

    pub fn clean_up(&self) {
        {
            let mut st = self.st.lock().unwrap();
            st.closed = true;
            st.open.clear();
        }
        // A write that had already started can hold a file for a moment longer.
        for _ in 0..30 {
            let _ = fs::remove_dir_all(&self.tmp);
            if !self.tmp.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(size: u64) -> FileMeta {
        FileMeta { path: "x".into(), size, mtime: None }
    }
    #[test]
    fn clashing_names_each_get_a_place() {
        let c = |v: &[&str]| v.iter().map(|p| p.split('/').map(String::from).collect()).collect::<Vec<Vec<String>>>();
        let got = stage(&c(&["a.txt", "A.TXT", "a.txt", "d/x", "D/x", "e", "e/y", ".nomedia"]), Path::new("t"));
        let want = ["a.txt", "A (2).TXT", "a (3).txt", "d/x", "d/x (2)", "e", "e_/y", ".nomedia (2)"].map(|p| Path::new("t").join(p));
        assert_eq!(got, want);
    }
    #[test]
    fn pieces_map_back_to_files() {
        let p = Plan::new(&[m(0), m(1), m(0), m(PIECE * 2 + 5), m(0), m(PIECE), m(0)]).unwrap();
        assert_eq!(p.count, 5);
        assert_eq!(p.locate(0), Some((1, 0, 1)));
        assert_eq!(p.locate(1), Some((3, 0, PIECE as usize)));
        assert_eq!(p.locate(3), Some((3, 2 * PIECE, 5)));
        assert_eq!(p.locate(4), Some((5, 0, PIECE as usize)));
        assert_eq!(p.locate(5), None);
        assert!(Plan::new(&[m(u64::MAX), m(u64::MAX)]).is_err());
    }
}
