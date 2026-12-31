//! Keeps the link to each paired device alive and runs transfers over it.

use crate::{
    cable::{self, Shelf},
    discovery::{self, Beacon},
    identity::{DeviceId, Identity, Peers},
    pairing,
    proto::{self, hex, random, Frame, Msg, Role},
    tls::{Stream, Tls},
    transfer::{self, Incoming, Outgoing, Source, STREAMS},
};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    pin::Pin,
    task::{Context, Poll},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream, UdpSocket},
    runtime::Runtime,
    sync::{mpsc, Notify, Semaphore},
};

pub struct Config {
    pub data_dir: PathBuf,
    /// Where received files go.
    pub out_dir: PathBuf,
    pub name: String,
    pub role: Role,
    /// 0 picks the usual port, or any free one if that is taken.
    pub port: u16,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum Event {
    Online { id: String, name: String },
    Offline { id: String },
    Paired { id: String, name: String },
    PairFailed { why: String },
    PairCode { code: String, uri: String, seconds: u64 },
    PairClosed,
    /// Too many wrong codes. No new one until someone asks for it with `open_pairing`.
    PairStopped,
    Unpaired { id: String },
    /// The faster way for files stopped working. They go over the normal link again.
    RouteLost { id: String },
    /// Clipboard, notifications and so on. Comes with an optional blob.
    App { id: String, body: serde_json::Value },
    Transfer(TransferInfo),
    /// The live connection is there, or moved to another route. What's sent starts afresh.
    LiveOn { id: String },
    LiveOff { id: String },
    Live { id: String, body: serde_json::Value },
}

#[derive(Clone, Debug, Serialize)]
pub struct TransferInfo {
    pub id: String,
    pub peer: String,
    pub tag: String,
    pub sending: bool,
    /// waiting, moving, done, failed or stopped.
    pub state: &'static str,
    pub name: String,
    pub files: usize,
    pub bytes: u64,
    pub total: u64,
    /// Bytes per second.
    pub rate: u64,
    pub ms: u64,
    pub paths: Vec<String>,
    pub error: Option<String>,
    /// How the connection is doing, for the log. Only the sending side knows.
    pub net: String,
}

pub type Sink = Arc<dyn Fn(Event, Vec<u8>) + Send + Sync>;

struct Session {
    n: u64,
    tx: mpsc::Sender<Frame>,
    addr: SocketAddr,
    dialed: bool,
    /// When bytes last came in, and last went out.
    heard: Arc<Mutex<Instant>>,
    wrote: Arc<Mutex<Instant>>,
    /// Something big is going out, so answers to pings have to wait behind it.
    busy: AtomicBool,
    pong: Notify,
    close: Notify,
    closed: AtomicBool,
}

/// A stream that remembers when it last moved.
struct Watched {
    s: Stream,
    heard: Arc<Mutex<Instant>>,
    wrote: Arc<Mutex<Instant>>,
}
impl AsyncRead for Watched {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let was = b.filled().len();
        let r = Pin::new(&mut self.s).poll_read(cx, b);
        if b.filled().len() > was {
            *self.heard.lock().unwrap() = Instant::now();
        }
        r
    }
}
impl AsyncWrite for Watched {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.s).poll_write(cx, b);
        if matches!(r, Poll::Ready(Ok(_))) {
            *self.wrote.lock().unwrap() = Instant::now();
        }
        r
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.s).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.s).poll_shutdown(cx)
    }
}

impl Session {
    /// Slow, but getting somewhere.
    fn pushing(&self) -> bool {
        self.busy.load(Relaxed) && self.wrote.lock().unwrap().elapsed() < Duration::from_secs(12)
    }
    fn end(&self) {
        self.closed.store(true, Relaxed);
        self.close.notify_waiters();
        self.close.notify_one();
    }
}

struct PairWindow {
    code: String,
    tries: u32,
    until: Instant,
}

struct Joining {
    code: String,
    /// How often a device may still check this code against its own.
    checks: u32,
    host: Option<DeviceId>,
    until: Instant,
}

type OutKey = (DeviceId, String);

#[derive(Clone)]
enum Way {
    /// We open connections to this address.
    Dial(SocketAddr),
    /// The other side opens connections to us.
    Wait,
    /// Packs in a folder both can reach over a cable.
    Cable(Arc<dyn Shelf>),
}
impl Way {
    /// A cable that's gone leaves half a file behind, and nobody asks for the rest of it.
    fn sweep(&self) {
        if let Way::Cable(s) = self {
            s.sweep();
        }
    }
}

struct LiveLink {
    n: u64,
    tx: mpsc::Sender<Frame>,
    end: Arc<Notify>,
}

/// Sent, but not yet confirmed.
struct Owed {
    to: DeviceId,
    n: u64,
    at: Instant,
    body: serde_json::Value,
    blob: Vec<u8>,
}
impl Owed {
    fn frame(&self) -> Frame {
        Frame { msg: Msg::App { body: self.body.clone(), n: Some(self.n) }, blob: self.blob.clone() }
    }
}

struct Inner {
    id: Arc<Identity>,
    tls: Tls,
    peers: Peers,
    name: RwLock<String>,
    out_dir: RwLock<PathBuf>,
    role: Role,
    port: u16,
    sink: Sink,
    sessions: Mutex<HashMap<DeviceId, Arc<Session>>>,
    /// Decisions about which connection wins are made one at a time.
    deciding: tokio::sync::Mutex<()>,
    pairing: Mutex<Option<PairWindow>>,
    /// Tries spent since the last time a person asked for a code, over all codes shown since.
    guesses: Mutex<u32>,
    joining: Mutex<Option<Joining>>,
    strangers: Arc<Semaphore>,
    queue: Mutex<HashMap<DeviceId, VecDeque<Arc<Outgoing>>>>,
    outgoing: Mutex<HashMap<OutKey, Arc<Outgoing>>>,
    incoming: Mutex<HashMap<OutKey, Arc<Incoming>>>,
    stopped: Mutex<HashMap<OutKey, String>>,
    /// This phone doesn't show a file from the cable while it still grows. Why, for the log. Asked once, then known.
    no_parts: Mutex<Option<String>>,
    /// Finished lately, in case our "done" got lost and the batch is offered again.
    received: Mutex<VecDeque<OutKey>>,
    owed: Mutex<VecDeque<Owed>>,
    /// Messages that arrived lately, in case one comes twice.
    taken: Mutex<VecDeque<u64>>,
    kick: Notify,
    counter: AtomicU64,
    /// A faster way for file data only.
    fast: Mutex<HashMap<DeviceId, Way>>,
    routes: AtomicU64,
    live: Mutex<HashMap<DeviceId, LiveLink>>,
}

pub struct Engine {
    inner: Arc<Inner>,
    rt: Option<Runtime>,
}

const PAIR_SECONDS: u64 = 300;
const PAIR_TRIES: u32 = 5;
/// After this many, a fresh code would only give someone nearby more to guess at.
const PAIR_GUESSES: u32 = 15;
/// The other side of a typed code learns whether its own guess was right each time, so that's limited too.
const JOIN_CHECKS: u32 = 5;
// Each ping wakes a sleeping phone, so not too often. Broken links are mostly noticed sooner, on use.
const PING_EVERY: Duration = Duration::from_secs(25);
const DEAD_AFTER: Duration = Duration::from_secs(65);
/// How long a message waits for a new connection.
const KEEP: Duration = Duration::from_secs(120);
const GIVE_UP: Duration = Duration::from_secs(600);

fn other(s: &str) -> io::Error {
    io::Error::other(s.to_string())
}

impl Engine {
    pub fn start(cfg: Config, sink: Sink) -> io::Result<Self> {
        std::fs::create_dir_all(&cfg.data_dir)?;
        let id = Arc::new(Identity::load_or_create(&cfg.data_dir)?);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .max_blocking_threads(24)
            .thread_name("yeet")
            .enable_all()
            .build()?;
        sweep(&cfg.out_dir);
        let (listener, udp) = rt.block_on(async {
            let want = if cfg.port == 0 { proto::DEFAULT_PORT } else { cfg.port };
            let l = match TcpListener::bind(("0.0.0.0", want)).await {
                Ok(l) => l,
                Err(_) if cfg.port == 0 => TcpListener::bind(("0.0.0.0", 0)).await?,
                Err(e) => return Err(e),
            };
            Ok::<_, io::Error>((l, discovery::bind(want).ok()))
        })?;
        let port = listener.local_addr()?.port();
        let inner = Arc::new(Inner {
            tls: Tls::new(id.clone())?,
            id,
            peers: Peers::load(&cfg.data_dir)?,
            name: RwLock::new(cfg.name),
            out_dir: RwLock::new(cfg.out_dir),
            role: cfg.role,
            port,
            sink,
            sessions: Default::default(),
            deciding: Default::default(),
            pairing: Default::default(),
            guesses: Default::default(),
            joining: Default::default(),
            strangers: Arc::new(Semaphore::new(24)),
            queue: Default::default(),
            outgoing: Default::default(),
            incoming: Default::default(),
            stopped: Default::default(),
            no_parts: Default::default(),
            received: Default::default(),
            owed: Default::default(),
            taken: Default::default(),
            kick: Notify::new(),
            counter: AtomicU64::new(1),
            fast: Default::default(),
            routes: AtomicU64::new(0),
            live: Default::default(),
        });
        rt.spawn(accept_loop(inner.clone(), listener));
        let udp = udp.map(Arc::new);
        if let Some(u) = &udp {
            rt.spawn(answer_loop(inner.clone(), u.clone()));
        }
        rt.spawn(seek_loop(inner.clone(), udp));
        Ok(Self { inner, rt: Some(rt) })
    }

    fn rt(&self) -> &Runtime {
        self.rt.as_ref().unwrap()
    }
    pub fn id(&self) -> &str {
        &self.inner.id.id
    }
    pub fn port(&self) -> u16 {
        self.inner.port
    }
    /// (id, name, online)
    pub fn peers(&self) -> Vec<(DeviceId, String, bool)> {
        let s = self.inner.sessions.lock().unwrap();
        self.inner.peers.all().into_iter().map(|(id, p)| { let on = s.contains_key(&id); (id, p.name, on) }).collect()
    }
    /// Where this device is right now, whichever of us called the other.
    pub fn address(&self, id: &str) -> Option<IpAddr> {
        self.inner.session(id).map(|s| s.addr.ip().to_canonical())
    }
    pub fn set_name(&self, n: &str) {
        *self.inner.name.write().unwrap() = n.into();
    }
    pub fn set_out_dir(&self, p: PathBuf) {
        *self.inner.out_dir.write().unwrap() = p;
    }

    /// Show a code because a person asked for one. Replaces any code that was showing.
    pub fn open_pairing(&self) {
        *self.inner.guesses.lock().unwrap() = 0;
        self.renew_pairing();
    }
    /// Show a fresh code because the last one ran out. Wrong tries so far still count.
    pub fn renew_pairing(&self) {
        self.inner.new_code();
        self.inner.kick.notify_waiters();
    }
    pub fn close_pairing(&self) {
        *self.inner.pairing.lock().unwrap() = None;
    }
    /// From a scanned QR code.
    pub fn join_uri(&self, uri: &str) -> io::Result<()> {
        let (code, host, addrs) = parse_uri(uri).ok_or_else(|| other("that isn't a Yeet code"))?;
        self.join(code, Some(host), addrs);
        Ok(())
    }
    /// From a typed code. `hints`: addresses worth trying besides asking around,
    /// like the hotspot this device is on.
    pub fn join_code(&self, code: &str, hints: Vec<IpAddr>) -> io::Result<()> {
        let c: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
        if c.len() != 6 {
            return Err(other("the code has 6 digits"));
        }
        self.join(c, None, hints.into_iter().map(|a| (a, proto::DEFAULT_PORT).into()).collect());
        Ok(())
    }
    fn join(&self, code: String, host: Option<DeviceId>, addrs: Vec<SocketAddr>) {
        let until = Instant::now() + Duration::from_secs(40);
        *self.inner.joining.lock().unwrap() = Some(Joining { code, checks: JOIN_CHECKS, host, until });
        self.rt().spawn(join_loop(self.inner.clone(), addrs, until));
    }

    pub fn unpair(&self, id: &str) {
        self.inner.post(id, Msg::Unpair.into());
        let (i, id) = (self.inner.clone(), id.to_string());
        self.rt().spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            i.forget(&id);
        });
    }

    /// Network changed or the app came to the front: check the link right now.
    pub fn nudge(&self) {
        self.inner.kick.notify_waiters();
        for s in self.inner.sessions.lock().unwrap().values().cloned().collect::<Vec<_>>() {
            let i = self.inner.clone();
            self.rt().spawn(async move {
                if !i.alive(&s, Duration::from_secs(3)).await {
                    s.end();
                }
            });
        }
    }

    /// Hand a message to one device, or to every connected one. False: nobody got it.
    pub fn send_app(&self, to: Option<&str>, body: serde_json::Value, blob: Vec<u8>) -> bool {
        if blob.len() > proto::BLOB_LIMIT {
            return false;
        }
        let ids: Vec<_> = match to {
            Some(t) => vec![t.to_string()],
            None => self.inner.sessions.lock().unwrap().keys().cloned().collect(),
        };
        let mut any = false;
        for id in ids {
            let k = body["k"].as_str().unwrap_or_default();
            // Things a person would miss. The rest is sent fresh on every connection anyway.
            let keep = ["clip", "url", "notif", "notif_gone", "notif_reply", "notif_dismiss"].contains(&k);
            let n = keep.then(|| u64::from_be_bytes(random::<8>()) >> 12);
            let f = |blob| Frame { msg: Msg::App { body: body.clone(), n }, blob };
            if !self.inner.post(&id, f(blob.clone())) {
                continue;
            }
            any = true;
            if let Some(n) = n {
                let mut o = self.inner.owed.lock().unwrap();
                // Only the newest copy matters. An old one would overwrite it.
                o.retain(|x| x.at.elapsed() < KEEP && !(k == "clip" && x.to == id && x.body["k"] == "clip"));
                if o.len() >= 40 {
                    o.pop_front();
                }
                o.push_back(Owed { to: id, n, at: Instant::now(), body: body.clone(), blob: blob.clone() });
            }
        }
        any
    }

    /// Queue files. Returns the transfer id at once; reading folders happens in the background.
    pub fn send_files(&self, to: &str, sources: Vec<Source>, tag: &str) -> String {
        let id = hex(&random::<12>());
        let (i, to, tag, tid) = (self.inner.clone(), to.to_string(), tag.to_string(), id.clone());
        self.rt().spawn(async move {
            let made = tokio::task::spawn_blocking({
                let (tid, tag) = (tid.clone(), tag.clone());
                move || Outgoing::new(tid, tag, transfer::expand(sources)?)
            })
            .await;
            match made.map_err(io::Error::other).and_then(|x| x) {
                Ok(o) => i.enqueue(&to, Arc::new(o)),
                Err(e) => i.emit(Event::Transfer(TransferInfo {
            net: String::new(),
                    id: tid, peer: to, tag, sending: true, state: "failed", name: String::new(), files: 0, bytes: 0,
                    total: 0, rate: 0, ms: 0, paths: vec![], error: Some(e.to_string()),
                })),
            }
        });
        id
    }

    /// Move a waiting batch to the front of the line.
    pub fn send_next(&self, id: &str) {
        for q in self.inner.queue.lock().unwrap().values_mut() {
            if let Some(p) = q.iter().position(|o| o.id == id) {
                let o = q.remove(p).unwrap();
                q.push_front(o);
            }
        }
    }

    /// Send file data another way from now on, also what is under way. The session stays where it is.
    pub fn set_fast(&self, peer: &str, dial: Option<SocketAddr>) {
        self.inner.fast.lock().unwrap().insert(peer.into(), dial.map_or(Way::Wait, Way::Dial));
        self.inner.rerouted(peer);
    }
    /// Over a cable. Small batches keep using the network, they'd only wait.
    pub fn set_cable(&self, peer: &str, shelf: Arc<dyn Shelf>) {
        self.inner.fast.lock().unwrap().insert(peer.into(), Way::Cable(shelf));
        self.inner.rerouted(peer);
    }
    pub fn clear_fast(&self, peer: &str) {
        let was = self.inner.fast.lock().unwrap().remove(peer);
        if let Some(w) = was {
            self.inner.rerouted(peer);
            w.sweep();
        }
    }

    /// Open the live connection, or open it again over the route that's best now.
    pub fn open_live(&self, peer: &str) {
        let _in = self.rt().enter();
        open_live(&self.inner, peer, true);
    }
    pub fn close_live(&self, peer: &str) {
        if let Some(l) = self.inner.live.lock().unwrap().get(peer) {
            l.end.notify_one();
        }
    }
    /// False: not connected, or the last ones are still waiting to go out. Then skip this one, it would only come late.
    pub fn send_live(&self, peer: &str, body: serde_json::Value, blob: Vec<u8>) -> bool {
        self.inner.live.lock().unwrap().get(peer).is_some_and(|l| l.tx.try_send(Frame { msg: Msg::App { body, n: None }, blob }).is_ok())
    }

    pub fn stop_transfer(&self, id: &str) {
        self.inner.stop(id, "stopped");
    }

    pub fn shutdown(mut self) {
        for s in self.inner.sessions.lock().unwrap().values() {
            s.end();
        }
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_millis(800));
        }
    }
}

/// Leftovers from a crash.
fn sweep(out: &std::path::Path) {
    for e in std::fs::read_dir(out).into_iter().flatten().flatten() {
        transfer::remove_ours(&e.path());
    }
}

fn parse_uri(uri: &str) -> Option<(String, DeviceId, Vec<SocketAddr>)> {
    let q = uri.trim().strip_prefix("yeet://pair?")?;
    let kv: HashMap<&str, &str> = q.split('&').filter_map(|p| p.split_once('=')).collect();
    let code = kv.get("c").filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))?;
    let host = kv.get("f").filter(|f| f.len() == 64 && f.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let addrs = kv.get("a")?.split(',').filter_map(|a| a.parse().ok()).take(8).collect();
    Some((code.to_string(), host.to_string(), addrs))
}

impl Inner {
    fn emit(&self, e: Event) {
        (self.sink)(e, vec![]);
    }
    fn my_name(&self) -> String {
        self.name.read().unwrap().clone()
    }

    /// Exactly one side picks which connection to keep, so both agree.
    fn decides(&self, peer: &str, their_role: Role) -> bool {
        match (self.role, their_role) {
            (Role::Desktop, Role::Phone) => true,
            (Role::Phone, Role::Desktop) => false,
            _ => self.id.id.as_str() < peer,
        }
    }

    fn new_code(&self) {
        if *self.guesses.lock().unwrap() >= PAIR_GUESSES {
            return self.stop_pairing();
        }
        let n = u64::from_be_bytes(random::<8>()) % 1_000_000;
        let code = format!("{n:06}");
        let until = Instant::now() + Duration::from_secs(PAIR_SECONDS);
        *self.pairing.lock().unwrap() = Some(PairWindow { code: code.clone(), tries: PAIR_TRIES, until });
        let addrs: Vec<String> = discovery::local_ips().iter().take(5).map(|a| format!("{a}:{}", self.port)).collect();
        let uri = format!("yeet://pair?v=1&c={code}&f={}&a={}", self.id.id, addrs.join(","));
        self.emit(Event::PairCode { code, uri, seconds: PAIR_SECONDS });
    }

    fn stop_pairing(&self) {
        if self.pairing.lock().unwrap().take().is_some() {
            self.emit(Event::PairStopped);
        }
    }

    /// Spend one try. None when there is no open code.
    fn take_try(&self) -> Option<String> {
        let mut w = self.pairing.lock().unwrap();
        let p = w.as_mut()?;
        if p.tries == 0 {
            // Someone is on the last try right now. If it fails, a new code follows, so this has to stay.
            return None;
        }
        if Instant::now() > p.until {
            *w = None;
            return None;
        }
        let mut g = self.guesses.lock().unwrap();
        if *g >= PAIR_GUESSES {
            p.tries = 0;
            return None;
        }
        *g += 1;
        p.tries -= 1;
        Some(p.code.clone())
    }

    fn pairing_open(&self) -> bool {
        self.pairing.lock().unwrap().as_ref().is_some_and(|p| Instant::now() < p.until)
    }

    fn rerouted(&self, peer: &str) {
        self.routes.fetch_add(1, Relaxed);
        for (k, i) in self.incoming.lock().unwrap().iter() {
            if k.0 == peer {
                i.prog.wake.notify_one();
            }
        }
    }
    fn lose_fast(&self, peer: &str) {
        let was = self.fast.lock().unwrap().remove(peer);
        if let Some(w) = was {
            self.rerouted(peer);
            w.sweep();
            self.emit(Event::RouteLost { id: peer.into() });
        }
    }
    /// Where this side should open file connections to, if it is the one to open them.
    fn dials(&self, peer: &str, s: &Session) -> Option<SocketAddr> {
        match self.fast.lock().unwrap().get(peer) {
            Some(Way::Dial(a)) => Some(*a),
            Some(Way::Wait) => None,
            Some(Way::Cable(_)) | None => s.dialed.then_some(s.addr),
        }
    }
    fn cable(&self, peer: &str, total: u64) -> Option<Arc<dyn Shelf>> {
        match self.fast.lock().unwrap().get(peer) {
            // Anything a person would notice waiting for. Tiny things are there sooner over the network.
            Some(Way::Cable(s)) if total > cable::WORTH => Some(s.clone()),
            _ => None,
        }
    }

    fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }
    fn post(&self, id: &str, f: Frame) -> bool {
        self.session(id).is_some_and(|s| !s.closed.load(Relaxed) && s.tx.try_send(f).is_ok())
    }

    fn forget(&self, id: &str) {
        if self.peers.remove(id) {
            self.emit(Event::Unpaired { id: id.into() });
        }
        if let Some(s) = self.session(id) {
            s.end();
        }
        if let Some(l) = self.live.lock().unwrap().get(id) {
            l.end.notify_one();
        }
        let mine: Vec<_> = self.queue.lock().unwrap().get(id).into_iter().flatten().map(|o| o.id.clone()).collect();
        let inc: Vec<_> = self.incoming.lock().unwrap().keys().filter(|k| k.0 == id).map(|k| k.1.clone()).collect();
        for t in mine.into_iter().chain(inc) {
            self.stop(&t, "unpaired");
        }
    }

    async fn alive(&self, s: &Session, wait: Duration) -> bool {
        if s.closed.load(Relaxed) {
            return false;
        }
        let got = s.pong.notified();
        if s.tx.try_send(Msg::Ping { n: 0 }.into()).is_err() {
            // The queue is full, so it is busy sending. Trust what we last heard.
            return s.heard.lock().unwrap().elapsed() < Duration::from_secs(12);
        }
        tokio::pin!(got);
        let asked = Instant::now();
        loop {
            if tokio::time::timeout(Duration::from_millis(200), &mut got).await.is_ok() {
                return true;
            }
            // The answer may sit behind a picture that takes its time, in either direction.
            let alive = s.pushing() || s.heard.lock().unwrap().elapsed() < wait;
            if s.closed.load(Relaxed) || (asked.elapsed() >= wait && !alive) || asked.elapsed() > Duration::from_secs(60) {
                return false;
            }
        }
    }

    // ---- transfers ----

    fn enqueue(self: &Arc<Self>, to: &str, o: Arc<Outgoing>) {
        self.report_out(to, &o, "waiting", 0, None);
        let mut q = self.queue.lock().unwrap();
        // An entry in the map means a worker is running for that device.
        let idle = !q.contains_key(to);
        q.entry(to.to_string()).or_default().push_back(o);
        if idle {
            tokio::spawn(send_worker(self.clone(), to.to_string()));
        }
    }

    fn stop(&self, id: &str, why: &str) {
        let mut hit = vec![];
        for (k, o) in self.outgoing.lock().unwrap().iter().filter(|(k, _)| k.1 == id) {
            hit.push(k.clone());
            self.stopped.lock().unwrap().insert(k.clone(), why.into());
            o.prog.wake.notify_one();
        }
        for (k, i) in self.incoming.lock().unwrap().iter().filter(|(k, _)| k.1 == id) {
            hit.push(k.clone());
            self.stopped.lock().unwrap().insert(k.clone(), why.into());
            i.prog.wake.notify_one();
        }
        for (peer, q) in self.queue.lock().unwrap().iter_mut() {
            if let Some(p) = q.iter().position(|o| o.id == id) {
                if !hit.iter().any(|k| k.0 == *peer) {
                    let o = q.remove(p).unwrap();
                    self.report_out(peer, &o, "stopped", 0, None);
                }
            }
        }
    }

    fn report_out(&self, peer: &str, o: &Outgoing, state: &'static str, rate: u64, error: Option<String>) {
        self.emit(Event::Transfer(TransferInfo {
            net: o.prog.net.lock().unwrap().clone(),
            id: o.id.clone(),
            peer: peer.into(),
            tag: o.tag.clone(),
            sending: true,
            state,
            name: title(o.files.iter().map(|f| f.meta.path.as_str())),
            files: o.files.len(),
            bytes: o.prog.bytes.load(Relaxed).min(o.prog.total),
            total: o.prog.total,
            rate,
            ms: o.prog.started.elapsed().as_millis() as u64,
            paths: vec![],
            error,
        }));
    }

    fn report_in(&self, peer: &str, i: &Incoming, state: &'static str, rate: u64, error: Option<String>, paths: Vec<PathBuf>) {
        self.emit(Event::Transfer(TransferInfo {
            net: i.prog.net.lock().unwrap().clone(),
            id: i.id.clone(),
            peer: peer.into(),
            tag: i.tag.clone(),
            sending: false,
            state,
            name: title(i.files.iter().map(|f| f.path.as_str())),
            files: i.files.len(),
            bytes: i.prog.bytes.load(Relaxed),
            total: i.prog.total,
            rate,
            ms: i.prog.started.elapsed().as_millis() as u64,
            paths: paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect(),
            error,
        }));
    }
}

/// One name for a whole batch: the file, or the folder they share, or the first of them.
fn title<'a>(mut names: impl Iterator<Item = &'a str>) -> String {
    let first = names.next().unwrap_or("");
    first.split('/').next().unwrap_or("").chars().take(120).collect()
}

/// Speed over the last couple of seconds.
struct Speed {
    seen: VecDeque<(Instant, u64)>,
}
impl Speed {
    fn new() -> Self {
        Self { seen: VecDeque::new() }
    }
    fn at(&mut self, bytes: u64) -> u64 {
        let now = Instant::now();
        self.seen.push_back((now, bytes));
        while self.seen.len() > 2 && now - self.seen[0].0 > Duration::from_secs(2) {
            self.seen.pop_front();
        }
        let (t, b) = self.seen[0];
        let s = (now - t).as_secs_f64();
        if s < 0.05 { 0 } else { (bytes.saturating_sub(b) as f64 / s) as u64 }
    }
}

/// Someone pressed Stop on the other device.
const THERE: &str = "on the other device";
const TICK: Duration = Duration::from_millis(200);

async fn send_worker(i: Arc<Inner>, peer: DeviceId) {
    loop {
        let o = {
            let mut q = i.queue.lock().unwrap();
            match q.get(&peer).and_then(|q| q.front().cloned()) {
                Some(o) => o,
                None => {
                    q.remove(&peer);
                    return;
                }
            }
        };
        let key = (peer.clone(), o.id.clone());
        i.outgoing.lock().unwrap().insert(key.clone(), o.clone());
        let mut offered_on = 0;
        let mut lost_since: Option<Instant> = None;
        let mut speed = Speed::new();
        let end: (&'static str, Option<String>) = loop {
            if o.prog.finished.load(Relaxed) {
                break ("done", None);
            }
            if let Some(why) = i.stopped.lock().unwrap().remove(&key) {
                i.post(&peer, Msg::Stop { id: o.id.clone(), why: "stopped".into() }.into());
                break if why == "stopped" { ("stopped", None) } else if why == THERE { ("stopped", Some(why)) } else { ("failed", Some(why)) };
            }
            if let Some(e) = o.failed.lock().unwrap().take() {
                i.post(&peer, Msg::Stop { id: o.id.clone(), why: "the sender couldn't read a file".into() }.into());
                break ("failed", Some(e));
            }
            match i.session(&peer) {
                Some(s) => {
                    lost_since = None;
                    if offered_on != s.n && s.tx.send(o.offer().into()).await.is_ok() {
                        offered_on = s.n;
                    }
                }
                None => {
                    if lost_since.get_or_insert_with(Instant::now).elapsed() > GIVE_UP {
                        break ("failed", Some("the other device went away".into()));
                    }
                }
            }
            let moving = lost_since.is_none() && offered_on != 0 && o.prog.bytes.load(Relaxed) > 0;
            let r = speed.at(o.prog.bytes.load(Relaxed));
            i.report_out(&peer, &o, if moving { "moving" } else { "waiting" }, r, None);
            let _ = tokio::time::timeout(TICK, o.prog.wake.notified()).await;
        };
        i.outgoing.lock().unwrap().remove(&key);
        i.stopped.lock().unwrap().remove(&key);
        if let Some(q) = i.queue.lock().unwrap().get_mut(&peer) {
            q.retain(|x| x.id != o.id);
        }
        i.report_out(&peer, &o, end.0, 0, end.1);
    }
}

async fn receive_worker(i: Arc<Inner>, peer: DeviceId, inc: Arc<Incoming>) {
    let key = (peer.clone(), inc.id.clone());
    let mut asked_on = 0;
    let mut asked_way = 0;
    let mut lost_since: Option<Instant> = None;
    let mut speed = Speed::new();
    let mut stuck = 0;
    let mut last = u64::MAX;
    let end: (&'static str, Option<String>, Vec<PathBuf>) = loop {
        if inc.complete() {
            let me = inc.clone();
            break match tokio::task::spawn_blocking(move || me.finish()).await.map_err(io::Error::other).and_then(|x| x) {
                Ok(p) => {
                    {
                        let mut r = i.received.lock().unwrap();
                        r.push_back(key.clone());
                        if r.len() > 100 {
                            r.pop_front();
                        }
                    }
                    i.post(&peer, Msg::Done { id: inc.id.clone() }.into());
                    ("done", None, p)
                }
                Err(e) => {
                    i.post(&peer, Msg::Stop { id: inc.id.clone(), why: "couldn't save the files".into() }.into());
                    ("failed", Some(format!("can't save: {e}")), vec![])
                }
            };
        }
        if let Some(why) = i.stopped.lock().unwrap().remove(&key) {
            i.post(&peer, Msg::Stop { id: inc.id.clone(), why: "stopped".into() }.into());
            break if why == "stopped" { ("stopped", None, vec![]) } else if why == THERE { ("stopped", Some(why), vec![]) } else { ("failed", Some(why), vec![]) };
        }
        if let Some(e) = inc.failed.lock().unwrap().take() {
            i.post(&peer, Msg::Stop { id: inc.id.clone(), why: e.clone() }.into());
            break ("failed", Some(e), vec![]);
        }
        match i.session(&peer) {
            Some(s) => {
                lost_since = None;
                // Ask for what is missing on a new link, or when the current streams dried up.
                let quiet = inc.prog.idle();
                let way = i.routes.load(Relaxed);
                let cable = i.cable(&peer, inc.prog.total).is_some();
                let fast = cable || matches!(i.fast.lock().unwrap().get(&peer), Some(Way::Dial(_) | Way::Wait));
                let slow = Duration::from_secs(if fast && !cable { 6 } else { 15 });
                let dry = !cable && inc.live.load(Relaxed) == 0 && quiet > Duration::from_millis(if fast { 4500 } else { 1500 });
                let again = inc.again.swap(false, Relaxed);
                if asked_on != s.n || asked_way != way || dry || quiet > slow || again {
                    if !again && asked_on == s.n && asked_way == way && fast && inc.attempt.load(Relaxed) > 0 {
                        // It had its chance. The normal link still works.
                        i.lose_fast(&peer);
                    }
                    let way = i.routes.load(Relaxed);
                    if asked_on == s.n {
                        let now = inc.prog.bytes.load(Relaxed);
                        stuck = if now == last { stuck + 1 } else { 0 };
                        last = now;
                        if stuck >= 20 {
                            i.post(&peer, Msg::Stop { id: inc.id.clone(), why: "the connection kept failing".into() }.into());
                            break ("failed", Some("the connection kept failing".into()), vec![]);
                        }
                    }
                    let attempt = inc.attempt.fetch_add(1, Relaxed) + 1;
                    let big = inc.prog.total > 8 * transfer::PIECE;
                    let streams = if big { STREAMS } else { 1 };
                    let f = Frame { msg: Msg::Accept { id: inc.id.clone(), attempt, streams, packing: true, parts: i.no_parts.lock().unwrap().is_none() }, blob: inc.have() };
                    *inc.prog.touched.lock().unwrap() = Instant::now();
                    if s.tx.send(f).await.is_ok() {
                        asked_on = s.n;
                        asked_way = way;
                        if cable {
                            // The sender leaves packs and says so.
                        } else if let Some(a) = i.dials(&peer, &s) {
                            open_streams(&i, &peer, a, &inc.id, attempt, streams);
                        }
                    }
                }
            }
            None => {
                if lost_since.get_or_insert_with(Instant::now).elapsed() > GIVE_UP {
                    break ("failed", Some("the other device went away".into()), vec![]);
                }
            }
        }
        let r = speed.at(inc.prog.bytes.load(Relaxed));
        i.report_in(&peer, &inc, if lost_since.is_some() { "waiting" } else { "moving" }, r, None, vec![]);
        let _ = tokio::time::timeout(TICK, inc.prog.wake.notified()).await;
    };
    i.incoming.lock().unwrap().remove(&key);
    i.stopped.lock().unwrap().remove(&key);
    if let Some(sh) = i.cable(&peer, u64::MAX) {
        // Long files that stopped halfway.
        inc.long.lock().unwrap().keys().for_each(|n| sh.remove(n));
    }
    if end.0 != "done" {
        let me = inc.clone();
        let _ = tokio::task::spawn_blocking(move || me.clean_up()).await;
    }
    i.report_in(&peer, &inc, end.0, 0, end.1, end.2);
}

/// The side that dialed the session also dials the extra file connections.
/// That way only one direction ever has to get through a firewall.
fn open_streams(i: &Arc<Inner>, peer: &str, addr: SocketAddr, transfer: &str, attempt: u32, n: u32) {
    for _ in 0..n.min(8) {
        let (i, peer, transfer) = (i.clone(), peer.to_string(), transfer.to_string());
        tokio::spawn(async move {
            let r = async {
                let mut st = match i.dial(addr, Some(&peer)).await {
                    Ok(x) => x.0,
                    Err(e) => {
                        if matches!(i.fast.lock().unwrap().get(&peer), Some(Way::Dial(a)) if *a == addr) {
                            i.lose_fast(&peer);
                        }
                        return Err(e);
                    }
                };
                proto::write(&mut st, &Msg::Data { transfer: transfer.clone(), attempt }.into()).await?;
                run_stream(&i, &peer, st, &transfer, attempt).await
            };
            let _: io::Result<()> = r.await;
        });
    }
}

/// Send by cable: packs lie in the folder until the other side has taken them. A few at a time, so that
/// it always has the next one while it says it's done with the last. That answer comes over a slow network.
async fn leave_packs(i: Arc<Inner>, peer: DeviceId, o: Arc<Outgoing>, shelf: Arc<dyn Shelf>, attempt: u32, packing: bool, parts: bool) {
    let room = Arc::new(Semaphore::new(3));
    {
        let mut r = o.room.lock().unwrap();
        if r.0 >= attempt {
            return;
        }
        *r = (attempt, room.clone());
    }
    // Packs of an attempt that was given up.
    clear_packs(&o, &*shelf, |a| a < attempt);
    if parts {
        let (i2, p2, o2, s2, room) = (i.clone(), peer.clone(), o.clone(), shelf.clone(), room.clone());
        match tokio::task::spawn_blocking(move || long_files(&i2, &p2, &o2, &*s2, attempt, &room)).await {
            // Can't be done from this side. On with short ones.
            Ok(Ok(false)) => {}
            Ok(Ok(true)) => return,
            _ => {
                if o.wants(attempt) && o.failed.lock().unwrap().is_none() {
                    i.lose_fast(&peer);
                }
                return;
            }
        }
    }
    let key = random::<32>();
    // A small first pack: something arrives soon, however slow the phone takes it.
    let mut most = 2;
    let (mut full, mut making, mut putting, mut packs) = (Duration::ZERO, Duration::ZERO, Duration::ZERO, 0);
    for n in 0u32.. {
        let t = Instant::now();
        // The other side answers over the network, and that can be the slow part.
        match tokio::time::timeout(Duration::from_secs(40), room.acquire()).await {
            Ok(Ok(p)) => p.forget(),
            _ => {
                if o.room.lock().unwrap().0 == attempt && !o.prog.finished.load(Relaxed) && i.outgoing.lock().unwrap().contains_key(&(peer.clone(), o.id.clone())) {
                    i.lose_fast(&peer);
                }
                break;
            }
        }
        full += t.elapsed();
        let (o2, sh) = (o.clone(), shelf.clone());
        let r = tokio::task::spawn_blocking(move || {
            let t = Instant::now();
            let b = o2.pack(attempt, most)?;
            if b.is_empty() {
                return Ok(None);
            }
            let len = b.len();
            let sealed = cable::seal(&key, n, b)?;
            let made = t.elapsed();
            let name = cable::new_name();
            o2.left.lock().unwrap().push((attempt, name.clone()));
            let t = Instant::now();
            sh.put(&name, &sealed)?;
            Ok::<_, io::Error>(Some((name, len, made, t.elapsed())))
        });
        tokio::pin!(r);
        let mut was = shelf.moved();
        let r = loop {
            match tokio::time::timeout(Duration::from_secs(2), &mut r).await {
                Ok(r) => break r,
                // Slow, but getting somewhere. The other side can't see that by itself.
                Err(_) => {
                    let now = shelf.moved();
                    if packing && now != was {
                        i.post(&peer, Msg::Packing { id: o.id.clone(), attempt }.into());
                    }
                    was = now;
                }
            }
        };
        match r.map_err(io::Error::other).and_then(|x| x) {
            Ok(Some((name, len, a, b))) => {
                // Big packs waste less time between them, but nothing shows while one is on its way.
                most = if b < Duration::from_millis(700) { most * 2 } else if b > Duration::from_secs(3) { most / 2 } else { most }.clamp(1, cable::PACK);
                making += a;
                putting += b;
                packs += 1;
                *o.prog.net.lock().unwrap() = format!("by cable: {packs} packs, {} ms making them, {} ms putting them, {} ms waiting for the other side{}", making.as_millis(), putting.as_millis(), full.as_millis(), shelf.note());
                // A pack's headers are 40 bytes a piece. Close enough, and the receiver's count is what decides.
                o.packed(len - 40 * len.div_ceil(transfer::PIECE as usize + 40));
                if !i.post(&peer, Msg::Pack { id: o.id.clone(), attempt, n, name, key: hex(&key), part: None }.into()) {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => {
                if o.failed.lock().unwrap().is_none() {
                    i.lose_fast(&peer);
                }
                break;
            }
        }
    }
    // Whatever wasn't picked up, once it's clear nobody will.
    for _ in 0..100 {
        if o.left.lock().unwrap().iter().all(|l| l.0 != attempt) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    clear_packs(&o, &*shelf, |a| a == attempt);
}

/// Laptop to phone: long files with many packs in each, read over there while they're still growing.
/// False: this side has no way to do that.
fn long_files(i: &Arc<Inner>, peer: &str, o: &Arc<Outgoing>, shelf: &dyn Shelf, attempt: u32, room: &Semaphore) -> io::Result<bool> {
    // Not confirmed yet, at most. Plenty, since the answers come over a slow network.
    room.add_permits(13);
    let key = random::<32>();
    let mut n = 0u32;
    let (mut starting, mut writing, mut ending, mut waiting) = (Duration::ZERO, Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let (mut files, mut bytes) = (0, 0u64);
    loop {
        let (packs, total) = o.portion(attempt);
        if packs.is_empty() {
            return Ok(true);
        }
        let name = cable::new_name();
        let t = Instant::now();
        let mut f = match shelf.begin(&name, total) {
            None => {
                o.put_back(attempt, packs);
                return Ok(false);
            }
            Some(f) => f?,
        };
        starting += t.elapsed();
        files += 1;
        let (mut at, of) = (0u64, packs.len() as u32);
        // Read and seal ahead, so the cable never waits for the disk.
        let (tx, rx) = std::sync::mpsc::sync_channel::<io::Result<Vec<u8>>>(2);
        let (o2, first) = (o.clone(), n);
        std::thread::spawn(move || {
            for (k, p) in packs.iter().enumerate() {
                let r = o2.read_pack(p).and_then(|b| cable::seal(&key, first + k as u32, b));
                if tx.send(r).is_err() {
                    return;
                }
            }
        });
        for b in rx {
            let b = b?;
            let t = Instant::now();
            let mut beat = Instant::now();
            loop {
                if !o.wants(attempt) || !i.outgoing.lock().unwrap().contains_key(&(peer.to_string(), o.id.clone())) {
                    return Ok(true); // Dropping the file gives it up.
                }
                if let Ok(p) = room.try_acquire() {
                    p.forget();
                    break;
                }
                if t.elapsed() > Duration::from_secs(40) {
                    return Err(other("no answer over the cable"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            waiting += t.elapsed();
            let t = Instant::now();
            for c in b.chunks(256 << 10) {
                f.write(c)?;
                if beat.elapsed() > Duration::from_secs(2) {
                    beat = Instant::now();
                    i.post(peer, Msg::Packing { id: o.id.clone(), attempt }.into());
                }
            }
            writing += t.elapsed();
            let len = b.len() as u64;
            bytes += len;
            o.packed(b.len() - cable::SEAL - 40 * (b.len() - cable::SEAL).div_ceil(transfer::PIECE as usize + 40));
            *o.prog.net.lock().unwrap() = format!(
                "by cable: {files} long files, {} KB: {} ms starting them, {} ms writing, {} ms ending them, {} ms waiting for the other side{}",
                bytes / 1000, starting.as_millis(), writing.as_millis(), ending.as_millis(), waiting.as_millis(), shelf.note()
            );
            if !i.post(peer, Msg::Pack { id: o.id.clone(), attempt, n, name: name.clone(), key: hex(&key), part: Some((at, len, of)) }.into()) {
                return Ok(true); // The other side asks again once it's back.
            }
            n += 1;
            at += len;
        }
        let t = Instant::now();
        f.end()?;
        ending += t.elapsed();
    }
}

fn clear_packs(o: &Outgoing, shelf: &dyn Shelf, which: impl Fn(u32) -> bool) {
    o.left.lock().unwrap().retain(|(a, name)| {
        if which(*a) {
            shelf.remove(name);
        }
        !which(*a)
    });
}

async fn run_stream(i: &Arc<Inner>, peer: &str, st: Stream, transfer: &str, attempt: u32) -> io::Result<()> {
    let key = (peer.to_string(), transfer.to_string());
    let inc = i.incoming.lock().unwrap().get(&key).cloned();
    if let Some(inc) = inc {
        if inc.attempt.load(Relaxed) != attempt {
            return Err(other("old attempt"));
        }
        inc.live.fetch_add(1, Relaxed);
        let r = inc.clone().drain(st).await;
        inc.live.fetch_sub(1, Relaxed);
        inc.prog.wake.notify_one();
        return r;
    }
    let out = i.outgoing.lock().unwrap().get(&key).cloned();
    match out {
        Some(o) => o.feed(st, attempt).await,
        None => Err(other("unknown transfer")),
    }
}

/// Whoever can reach the other opens it, like the file connections.
fn open_live(i: &Arc<Inner>, peer: &str, ask: bool) {
    let Some(s) = i.session(peer) else { return i.emit(Event::LiveOff { id: peer.into() }) };
    let Some(addr) = i.dials(peer, &s) else {
        if ask {
            i.post(peer, Msg::LiveAsk.into());
        }
        return;
    };
    let (i, peer) = (i.clone(), peer.to_string());
    tokio::spawn(async move {
        for turn in 0..2 {
            // The second time over the shared network, if the first was a faster way that doesn't answer.
            let to = if turn == 0 { addr } else if s.dialed && s.addr != addr { s.addr } else { break };
            let r: io::Result<Stream> = async {
                let mut st = i.dial(to, Some(&peer)).await?.0;
                proto::write(&mut st, &Msg::Live.into()).await?;
                Ok(st)
            }
            .await;
            if let Ok(st) = r {
                return run_live(i, peer, st).await;
            }
        }
        if !i.live.lock().unwrap().contains_key(&peer) {
            i.emit(Event::LiveOff { id: peer });
        }
    });
}

async fn run_live(i: Arc<Inner>, peer: DeviceId, st: Stream) {
    // What waits in the system's own buffer is already old, so keep that small.
    let _ = socket2::SockRef::from(st.get_ref().0).set_send_buffer_size(128 << 10);
    // Pictures: better to skip one than to queue them. The mouse and the keys: nothing may get lost.
    let (tx, mut rx) = mpsc::channel::<Frame>(if i.role == Role::Phone { 3 } else { 512 });
    let (n, end) = (i.counter.fetch_add(1, Relaxed), Arc::new(Notify::new()));
    let old = i.live.lock().unwrap().insert(peer.clone(), LiveLink { n, tx, end: end.clone() });
    if let Some(o) = old {
        o.end.notify_one();
    }
    i.emit(Event::LiveOn { id: peer.clone() });
    let (mut r, mut w) = tokio::io::split(st);
    let write = async {
        loop {
            let f = match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Some(f)) => f,
                Ok(None) => return,
                // A sign of life while nothing moves.
                Err(_) => Msg::Ping { n: 0 }.into(),
            };
            if proto::write(&mut w, &f).await.is_err() {
                return;
            }
        }
    };
    let read = async {
        while let Ok(Ok(f)) = tokio::time::timeout(Duration::from_secs(9), proto::read(&mut r, false)).await {
            if let Msg::App { body, .. } = f.msg {
                (i.sink)(Event::Live { id: peer.clone(), body }, f.blob);
            }
        }
    };
    tokio::select! { _ = write => {}, _ = read => {}, _ = end.notified() => {} }
    let mine = {
        let mut m = i.live.lock().unwrap();
        let mine = m.get(&peer).is_some_and(|l| l.n == n);
        if mine {
            m.remove(&peer);
        }
        mine
    };
    if mine {
        i.emit(Event::LiveOff { id: peer });
    }
}

impl Inner {
    async fn dial(&self, addr: SocketAddr, pin: Option<&str>) -> io::Result<(Stream, DeviceId)> {
        let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr)).await??;
        let (s, id) = self.tls.connect(tcp, pin).await?;
        if id == self.id.id {
            return Err(other("that's me"));
        }
        Ok((s, id))
    }

    /// Dial a paired device and try to make it the live session.
    async fn dial_session(self: &Arc<Self>, addr: SocketAddr, id: &str) -> io::Result<()> {
        let (mut s, id) = self.dial(addr, Some(id)).await?;
        if !self.peers.trusted(&id) {
            return Err(other("not paired"));
        }
        proto::write(&mut s, &self.hello().into()).await?;
        let f = tokio::time::timeout(Duration::from_secs(6), proto::read(&mut s, true)).await??;
        let Msg::Session { name, role, .. } = f.msg else { return Err(other("unexpected answer")) };
        self.settle(s, id, name, role, addr, true).await
    }

    fn hello(&self) -> Msg {
        Msg::Session { v: proto::VERSION, name: self.my_name(), role: self.role }
    }

    async fn settle(self: &Arc<Self>, mut s: Stream, id: DeviceId, name: String, role: Role, addr: SocketAddr, dialed: bool) -> io::Result<()> {
        if self.decides(&id, role) {
            let _one = self.deciding.lock().await;
            if let Some(old) = self.session(&id) {
                if self.alive(&old, Duration::from_millis(1500)).await {
                    let _ = proto::write(&mut s, &Msg::Busy.into()).await;
                    return Err(other("already connected"));
                }
                old.end();
            }
            proto::write(&mut s, &Msg::Welcome.into()).await?;
            self.go_live(s, id, name, addr, dialed);
        } else {
            let f = tokio::time::timeout(Duration::from_secs(10), proto::read(&mut s, true)).await??;
            match f.msg {
                Msg::Welcome => {
                    if let Some(old) = self.session(&id) {
                        old.end();
                    }
                    self.go_live(s, id, name, addr, dialed);
                }
                _ => return Err(other("already connected")),
            }
        }
        Ok(())
    }

    fn go_live(self: &Arc<Self>, s: Stream, id: DeviceId, name: String, addr: SocketAddr, dialed: bool) {
        let (tx, mut rx) = mpsc::channel::<Frame>(256);
        let ses = Arc::new(Session {
            n: self.counter.fetch_add(1, Relaxed),
            tx,
            addr,
            dialed,
            heard: Arc::new(Mutex::new(Instant::now())),
            wrote: Arc::new(Mutex::new(Instant::now())),
            busy: AtomicBool::new(false),
            pong: Notify::new(),
            close: Notify::new(),
            closed: AtomicBool::new(false),
        });
        let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
        // Only an address we reached ourselves is worth remembering: the other one has a random port.
        self.peers.seen(&id, Some(&name), dialed.then(|| addr.to_string()));
        self.sessions.lock().unwrap().insert(id.clone(), ses.clone());
        self.emit(Event::Online { id: id.clone(), name });

        // Whatever the last connection took with it.
        let again: Vec<Frame> = {
            let mut o = self.owed.lock().unwrap();
            o.retain(|x| x.at.elapsed() < KEEP);
            o.iter().filter(|x| x.to == id).map(|x| x.frame()).collect()
        };
        for f in again {
            let _ = ses.tx.try_send(f);
        }

        let (mut r, mut w) = tokio::io::split(Watched { s, heard: ses.heard.clone(), wrote: ses.wrote.clone() });
        let me = self.clone();
        let sw = ses.clone();
        let writer = tokio::spawn(async move {
            while let Some(f) = rx.recv().await {
                sw.busy.store(f.blob.len() > 100_000, Relaxed);
                let r = proto::write(&mut w, &f).await;
                sw.busy.store(false, Relaxed);
                if r.is_err() {
                    break;
                }
            }
            sw.end();
        });
        tokio::spawn(async move {
            let mut ping = tokio::time::interval(PING_EVERY);
            let whole = Mutex::new(Instant::now());
            let read = async {
                while let Ok(f) = proto::read(&mut r, false).await {
                    *whole.lock().unwrap() = Instant::now();
                    me.handle(&id, &ses, f).await;
                }
            };
            // Something big is trickling in. Say so, or the other side takes the silence for a broken link.
            let still = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let h = *ses.heard.lock().unwrap();
                    if h.elapsed() < Duration::from_millis(1500) && h > *whole.lock().unwrap() + Duration::from_millis(500) {
                        let _ = ses.tx.try_send(Msg::Pong { n: 0 }.into());
                    }
                }
            };
            let watch = async {
                loop {
                    ping.tick().await;
                    if ses.heard.lock().unwrap().elapsed() > DEAD_AFTER && !ses.pushing() {
                        return;
                    }
                    let _ = ses.tx.try_send(Msg::Ping { n: 1 }.into());
                }
            };
            tokio::select! { _ = read => {}, _ = watch => {}, () = still => {}, _ = ses.close.notified() => {} }
            ses.end();
            writer.abort();
            let mine = {
                let mut m = me.sessions.lock().unwrap();
                let mine = m.get(&id).is_some_and(|x| x.n == ses.n);
                if mine {
                    m.remove(&id);
                }
                mine
            };
            if mine {
                me.emit(Event::Offline { id });
                me.kick.notify_waiters();
            }
        });
    }

    async fn handle(self: &Arc<Self>, id: &str, s: &Arc<Session>, f: Frame) {
        match f.msg {
            Msg::Ping { n } => {
                let _ = s.tx.try_send(Msg::Pong { n }.into());
            }
            Msg::Pong { .. } => s.pong.notify_waiters(),
            Msg::Unpair => self.forget(id),
            Msg::LiveAsk => open_live(self, id, false),
            Msg::App { body, n } => {
                if let Some(n) = n {
                    let _ = s.tx.try_send(Msg::AppOk { n }.into());
                    let mut t = self.taken.lock().unwrap();
                    if t.contains(&n) {
                        return;
                    }
                    t.push_back(n);
                    if t.len() > 200 {
                        t.pop_front();
                    }
                }
                (self.sink)(Event::App { id: id.into(), body }, f.blob)
            }
            Msg::AppOk { n } => self.owed.lock().unwrap().retain(|x| x.n != n),
            Msg::Offer { id: tid, tag, files } => {
                let key = (id.to_string(), tid.clone());
                if self.received.lock().unwrap().contains(&key) {
                    s.tx.try_send(Msg::Done { id: key.1 }.into()).ok();
                    return;
                }
                let known = self.incoming.lock().unwrap().get(&key).cloned();
                if let Some(k) = known {
                    // Same batch after a reconnect: the worker asks for the rest.
                    k.prog.wake.notify_one();
                    return;
                }
                let out = self.out_dir.read().unwrap().clone();
                let made = tokio::task::spawn_blocking(move || Incoming::new(tid, tag, files, &out)).await;
                match made.map_err(io::Error::other).and_then(|x| x) {
                    Ok(inc) => {
                        let inc = Arc::new(inc);
                        self.incoming.lock().unwrap().insert(key, inc.clone());
                        tokio::spawn(receive_worker(self.clone(), id.to_string(), inc));
                    }
                    Err(e) => {
                        let _ = s.tx.send(Msg::Stop { id: key.1, why: format!("refused: {e}") }.into()).await;
                    }
                }
            }
            Msg::Accept { id: tid, attempt, streams, packing, parts } => {
                let o = self.outgoing.lock().unwrap().get(&(id.to_string(), tid.clone())).cloned();
                match o {
                    Some(o) => {
                        o.accepted(attempt, &f.blob);
                        if let Some(shelf) = self.cable(id, o.prog.total) {
                            tokio::spawn(leave_packs(self.clone(), id.to_string(), o, shelf, attempt, packing, parts));
                        } else if let Some(a) = self.dials(id, s) {
                            open_streams(self, id, a, &tid, attempt, streams);
                        }
                    }
                    None => {
                        let _ = s.tx.try_send(Msg::Stop { id: tid, why: "the sender forgot about it".into() }.into());
                    }
                }
            }
            Msg::Pack { id: tid, attempt, n, name, key, part } => {
                let inc = self.incoming.lock().unwrap().get(&(id.to_string(), tid.clone())).cloned();
                let shelf = match self.fast.lock().unwrap().get(id) {
                    Some(Way::Cable(s)) => s.clone(),
                    _ => return,
                };
                if !cable::good_name(&name) {
                    return;
                }
                let (me, id, s) = (self.clone(), id.to_string(), s.clone());
                tokio::spawn(async move {
                    let (sh, nm, i2) = (shelf.clone(), name.clone(), me.clone());
                    let r = tokio::task::spawn_blocking(move || {
                        let Some(inc) = inc.filter(|x| x.attempt.load(Relaxed) == attempt) else { return Ok(false) };
                        let k = proto::unhex(&key).ok_or_else(|| other("bad key"))?;
                        let t = Instant::now();
                        let open = |b| cable::unseal(&k, n, b);
                        let got = match part {
                            None => sh.get(&nm).and_then(open),
                            Some((at, len, _)) => {
                                inc.long.lock().unwrap().entry(nm.clone()).or_insert(0);
                                // The size can be right before the bytes are.
                                loop {
                                    let r = sh.part(&nm, at, len).and_then(open);
                                    if !matches!(&r, Err(e) if e.kind() != std::io::ErrorKind::Unsupported) || t.elapsed() > Duration::from_secs(12) || inc.attempt.load(Relaxed) != attempt {
                                        break r;
                                    }
                                    std::thread::sleep(Duration::from_millis(60));
                                }
                            }
                        };
                        let took = t.elapsed();
                        let t = Instant::now();
                        // Free the space before writing the same bytes again. A long file, when all of it is read.
                        if part.is_none_or(|p| inc.done_with(&nm) >= p.2) {
                            sh.remove(&nm);
                        }
                        let r = got.and_then(|b| inc.unpack(&b));
                        inc.took(took, t.elapsed(), sh.note() + &i2.no_parts.lock().unwrap().as_ref().map_or(String::new(), |w| format!(", {w}")));
                        if r.is_err() && inc.attempt.load(Relaxed) != attempt {
                            return Ok(false); // Cleared away for the next attempt while this was reading.
                        }
                        if let (Err(e), Some(_)) = (&r, part) {
                            // The cable may be fine all the same. Short files will tell.
                            if !inc.no_parts.swap(true, Relaxed) {
                                *i2.no_parts.lock().unwrap() = Some(format!("can't read long files while they grow: {e}, tried for {} ms", took.as_millis()));
                                inc.again.store(true, Relaxed);
                                inc.prog.wake.notify_one();
                            }
                            return Ok(false);
                        }
                        r.map(|()| {
                            inc.prog.wake.notify_one();
                            true
                        })
                    });
                    match r.await.map_err(io::Error::other).and_then(|x| x) {
                        Ok(true) => {
                            let _ = s.tx.send(Msg::PackOk { id: tid, attempt, name }.into()).await;
                        }
                        Ok(false) => {}
                        Err(_) => me.lose_fast(&id),
                    }
                });
            }
            Msg::Packing { id: tid, attempt } => {
                let inc = self.incoming.lock().unwrap().get(&(id.to_string(), tid)).cloned();
                if let Some(x) = inc.filter(|x| x.attempt.load(Relaxed) == attempt) {
                    x.alive();
                }
            }
            Msg::PackOk { id: tid, attempt, name } => {
                let shelf = self.fast.lock().unwrap().get(id).and_then(|w| if let Way::Cable(s) = w { Some(s.clone()) } else { None });
                if let Some(o) = self.outgoing.lock().unwrap().get(&(id.to_string(), tid)) {
                    let mine = {
                        let mut l = o.left.lock().unwrap();
                        let at = l.iter().position(|x| x.0 == attempt && x.1 == name);
                        at.map(|at| l.remove(at)).is_some()
                    };
                    if let (true, Some(s)) = (mine, shelf) {
                        s.remove(&name);
                    }
                    let r = o.room.lock().unwrap();
                    if r.0 == attempt {
                        r.1.add_permits(1);
                    }
                }
            }
            Msg::Done { id: tid } => {
                if let Some(o) = self.outgoing.lock().unwrap().get(&(id.to_string(), tid)) {
                    o.prog.bytes.store(o.prog.total, Relaxed);
                    o.prog.finished.store(true, Relaxed);
                    o.prog.wake.notify_one();
                }
            }
            Msg::Stop { id: tid, why } => {
                let key = (id.to_string(), tid);
                let out = self.outgoing.lock().unwrap().get(&key).cloned();
                let inc = self.incoming.lock().unwrap().get(&key).cloned();
                if out.is_some() || inc.is_some() {
                    self.stopped.lock().unwrap().insert(key, if why == "stopped" { THERE.into() } else { why.chars().take(200).collect() });
                }
                if let Some(o) = out {
                    o.prog.wake.notify_one();
                }
                if let Some(x) = inc {
                    x.prog.wake.notify_one();
                }
            }
            _ => {}
        }
    }

    // ---- pairing ----

    async fn host_pairing(self: &Arc<Self>, mut s: Stream, joiner: DeviceId, reach: Option<SocketAddr>) -> io::Result<()> {
        let r = pairing::host(&mut s, || self.take_try(), &self.id.id, &joiner, &self.my_name(), |name| {
            self.peers.add(&joiner, name, reach.iter().map(|a| a.to_string()).collect())
        })
        .await;
        match r {
            Ok(name) => {
                *self.pairing.lock().unwrap() = None;
                self.emit(Event::Paired { id: joiner, name });
                self.emit(Event::PairClosed);
                self.kick.notify_waiters();
                let mut b = [0u8; 1];
                // Let the joiner read the last message before hanging up.
                let _ = tokio::time::timeout(Duration::from_secs(2), tokio::io::AsyncReadExt::read(&mut s, &mut b)).await;
                Ok(())
            }
            Err(e) => {
                let spent = {
                    let w = self.pairing.lock().unwrap();
                    w.as_ref().is_some_and(|p| p.tries == 0) || (w.is_some() && *self.guesses.lock().unwrap() >= PAIR_GUESSES)
                };
                if e.kind() == io::ErrorKind::PermissionDenied {
                    self.emit(Event::PairFailed { why: e.to_string() });
                }
                if spent {
                    self.new_code();
                }
                Err(e)
            }
        }
    }

    async fn join_pairing(self: &Arc<Self>, mut s: Stream, host: DeviceId, reach: Option<SocketAddr>, attempt: Option<Instant>) -> io::Result<()> {
        let (code, mine) = {
            let j = self.joining.lock().unwrap();
            match &*j {
                // An older attempt must not spend a try of the next one.
                Some(j) if Instant::now() < j.until && attempt.is_none_or(|a| a == j.until) && j.host.as_ref().is_none_or(|h| *h == host) => (j.code.clone(), j.until),
                _ => return Err(other("not pairing")),
            }
        };
        let may_check = || {
            let mut j = self.joining.lock().unwrap();
            j.as_mut().filter(|j| j.until == mine && j.checks > 0).map(|j| j.checks -= 1).is_some()
        };
        let r = pairing::join(&mut s, &code, may_check, &self.id.id, &host, &self.my_name()).await;
        match r {
            Ok(name) => {
                if self.joining.lock().unwrap().take_if(|j| j.until == mine).is_none() {
                    return Ok(()); // The other route got there first.
                }
                self.peers.add(&host, &name, reach.iter().map(|a| a.to_string()).collect())?;
                self.emit(Event::Paired { id: host, name });
                self.kick.notify_waiters();
                Ok(())
            }
            Err(e) => {
                // A definite no ends it. A dropped connection may still work by another route.
                if e.kind() == io::ErrorKind::PermissionDenied && self.joining.lock().unwrap().take_if(|j| j.until == mine).is_some() {
                    self.emit(Event::PairFailed { why: e.to_string() });
                }
                Err(e)
            }
        }
    }
}

/// Look for the device that shows the code, by its addresses and by asking the network.
async fn join_loop(i: Arc<Inner>, addrs: Vec<SocketAddr>, mine: Instant) {
    let udp = UdpSocket::bind("0.0.0.0:0").await.ok();
    if let Some(u) = &udp {
        let _ = u.set_broadcast(true);
    }
    let mut round = 0u32;
    loop {
        let (host, until) = match &*i.joining.lock().unwrap() {
            Some(j) if j.until == mine => (j.host.clone(), j.until),
            _ => return,
        };
        if Instant::now() > until {
            if i.joining.lock().unwrap().take_if(|j| j.until == mine).is_some() {
                i.emit(Event::PairFailed { why: "couldn't find it. Are both on the same Wi-Fi?".into() });
            }
            return;
        }
        let mut found = addrs.clone();
        if let Some(u) = &udp {
            let q = Beacon { yeet: 1, ask: true, id: i.id.id.clone(), port: i.port, pairing: true };
            let q = serde_json::to_vec(&q).unwrap();
            for t in discovery::broadcast_targets(proto::DEFAULT_PORT) {
                let _ = u.send_to(&q, t).await;
            }
            let mut b = [0u8; 600];
            let stop = tokio::time::Instant::now() + Duration::from_millis(900);
            while let Ok(Ok((n, from))) = tokio::time::timeout_at(stop, u.recv_from(&mut b)).await {
                if let Ok(a) = serde_json::from_slice::<Beacon>(&b[..n]) {
                    let a_addr = SocketAddr::new(from.ip(), a.port);
                    let fits = host.as_ref().is_none_or(|h| *h == a.id);
                    if !a.ask && a.pairing && fits && !found.contains(&a_addr) {
                        found.insert(0, a_addr);
                    }
                }
            }
        }
        let mut set = tokio::task::JoinSet::new();
        // With a typed code only one device is tried at a time, or one code would be spent on several.
        let at_once = if host.is_some() { 8 } else { 1 };
        for a in found.into_iter().take(8) {
            let (i, host) = (i.clone(), host.clone());
            set.spawn(async move {
                let (mut s, id) = i.dial(a, host.as_deref()).await?;
                proto::write(&mut s, &Msg::PairJoin { v: proto::VERSION }.into()).await?;
                i.join_pairing(s, id, Some(a), Some(mine)).await
            });
            if set.len() >= at_once {
                let _ = set.join_next().await;
            }
        }
        while set.join_next().await.is_some() {
            if i.joining.lock().unwrap().as_ref().is_none_or(|j| j.until != mine) {
                return;
            }
        }
        round += 1;
        tokio::time::sleep(Duration::from_millis(if round < 4 { 300 } else { 1200 })).await;
    }
}

async fn accept_loop(i: Arc<Inner>, l: TcpListener) {
    loop {
        let Ok((tcp, from)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        // A flood of strangers can't pile up.
        let Ok(permit) = i.strangers.clone().try_acquire_owned() else { continue };
        let i = i.clone();
        tokio::spawn(async move {
            let _: io::Result<()> = async {
                let (mut s, id) = i.tls.accept(tcp).await?;
                if id == i.id.id {
                    return Err(other("that's me"));
                }
                let f = tokio::time::timeout(Duration::from_secs(6), proto::read(&mut s, true)).await??;
                match f.msg {
                    Msg::PairJoin { .. } if i.pairing_open() => i.host_pairing(s, id, None).await,
                    Msg::PairInvite { .. } => i.join_pairing(s, id, None, None).await,
                    // Everything below needs a paired device.
                    _ if !i.peers.trusted(&id) => Err(other("stranger")),
                    Msg::Session { name, role, .. } => {
                        proto::write(&mut s, &i.hello().into()).await?;
                        i.settle(s, id, name, role, from, false).await
                    }
                    Msg::Data { transfer, attempt } => {
                        drop(permit);
                        run_stream(&i, &id, s, &transfer, attempt).await
                    }
                    Msg::Live => {
                        drop(permit);
                        run_live(i, id, s).await;
                        Ok(())
                    }
                    _ => Err(other("unexpected message")),
                }
            }
            .await;
        });
    }
}

/// Answer other devices that ask who is here.
async fn answer_loop(i: Arc<Inner>, udp: Arc<UdpSocket>) {
    let mut b = [0u8; 600];
    let mut last_dial: HashMap<DeviceId, Instant> = HashMap::new();
    loop {
        let Ok((n, from)) = udp.recv_from(&mut b).await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(q) = serde_json::from_slice::<Beacon>(&b[..n]) else { continue };
        if q.yeet != 1 || q.id == i.id.id {
            continue;
        }
        let known = i.peers.trusted(&q.id);
        let joining = i.joining.lock().unwrap().is_some();
        let open = i.pairing_open();
        if q.ask {
            // Stay silent towards strangers unless someone is pairing right now.
            if known || (q.pairing && (open || joining)) {
                let a = Beacon { yeet: 1, ask: false, id: i.id.id.clone(), port: i.port, pairing: open || joining };
                let _ = udp.send_to(&serde_json::to_vec(&a).unwrap(), from).await;
            }
        }
        let at = SocketAddr::new(from.ip(), q.port);
        let recent = last_dial.get(&q.id).is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        if recent {
            continue;
        }
        // Either kind of packet from a paired device says where it is.
        if known && i.session(&q.id).is_none() && (!q.ask || i.role == Role::Desktop) {
            last_dial.insert(q.id.clone(), Instant::now());
            let (i, id) = (i.clone(), q.id.clone());
            tokio::spawn(async move { i.dial_session(at, &id).await });
        } else if open && q.pairing && !known {
            // We show a code and someone nearby is trying to join: call them,
            // in case our own firewall won't let them in.
            last_dial.insert(q.id.clone(), Instant::now());
            let i = i.clone();
            tokio::spawn(async move {
                let (mut s, id) = i.dial(at, Some(&q.id)).await?;
                proto::write(&mut s, &Msg::PairInvite { v: proto::VERSION }.into()).await?;
                i.host_pairing(s, id, Some(at)).await
            });
        }
        if last_dial.len() > 200 {
            last_dial.retain(|_, t| t.elapsed() < Duration::from_secs(5));
        }
    }
}

/// Keep looking for paired devices that aren't connected.
async fn seek_loop(i: Arc<Inner>, udp: Option<Arc<UdpSocket>>) {
    let mut quiet = 0u32;
    loop {
        let missing: Vec<_> = {
            let s = i.sessions.lock().unwrap();
            i.peers.all().into_iter().filter(|(id, _)| !s.contains_key(id)).collect()
        };
        let open = i.pairing_open();
        if !missing.is_empty() || open {
            if let Some(u) = &udp {
                let q = Beacon { yeet: 1, ask: true, id: i.id.id.clone(), port: i.port, pairing: open };
                let q = serde_json::to_vec(&q).unwrap();
                for t in discovery::broadcast_targets(proto::DEFAULT_PORT) {
                    let _ = u.send_to(&q, t).await;
                }
            }
            for (id, p) in missing {
                let i = i.clone();
                tokio::spawn(async move {
                    for a in p.addrs.iter().filter_map(|a| a.parse().ok()) {
                        if i.session(&id).is_some() || i.dial_session(a, &id).await.is_ok() {
                            return;
                        }
                    }
                });
            }
            quiet += 1;
        } else {
            quiet = 0;
        }
        // The laptop has power to spare, so it does most of the looking.
        let wait = match i.role {
            _ if open => 1,
            Role::Desktop => 4,
            Role::Phone => (quiet as u64 * 4).clamp(4, 60),
        };
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = i.kick.notified() => { quiet = 0; tokio::time::sleep(Duration::from_millis(250)).await; }
        }
    }
}

#[cfg(test)]
mod typed_codes {
    use super::*;
    use std::sync::mpsc;

    fn device(role: Role, port: u16) -> (Engine, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let d = std::env::temp_dir().join(format!("yeet-typed-{}-{port}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let cfg = Config { data_dir: d.join("data"), out_dir: d.join("in"), name: format!("{role:?}"), role, port };
        (Engine::start(cfg, Arc::new(move |e, _| drop(tx.lock().unwrap().send(e)))).unwrap(), rx)
    }
    fn wait<T>(rx: &mpsc::Receiver<Event>, secs: u64, mut f: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(t) = f(rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("nothing came")) {
                return t;
            }
        }
    }

    #[test]
    fn the_right_one_pairs() {
        let ((l, lr), (p, pr)) = (device(Role::Desktop, 47911), device(Role::Phone, 47912));
        l.open_pairing();
        let code = wait(&lr, 5, |e| if let Event::PairCode { code, .. } = e { Some(code) } else { None });
        p.join(code, None, vec![([127, 0, 0, 1], 47911).into()]);
        wait(&pr, 15, |e| matches!(e, Event::Paired { .. }).then_some(()));
        wait(&lr, 15, |e| matches!(e, Event::Paired { .. }).then_some(()));
    }

    /// Something that answers for the laptop, takes our proof (enough to test one guess) and hangs up, again and again.
    #[test]
    fn whoever_answers_gets_only_a_few_guesses() {
        let (p, pr) = device(Role::Phone, 47913);
        let proofs = Arc::new(AtomicU64::new(0));
        let d = std::env::temp_dir().join(format!("yeet-thief-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let tls = Tls::new(Arc::new(Identity::load_or_create(&d).unwrap())).unwrap();
        let seen = proofs.clone();
        p.rt().spawn(async move {
            let l = TcpListener::bind("127.0.0.1:47914").await.unwrap();
            while let Ok((tcp, _)) = l.accept().await {
                let (tls, seen) = (tls.clone(), seen.clone());
                tokio::spawn(async move {
                    let (mut s, _) = tls.accept(tcp).await?;
                    while let Ok(f) = proto::read(&mut s, true).await {
                        match f.msg {
                            // Any valid point does as an answer, so send theirs back as the other side's.
                            Msg::PairA { pake, .. } => proto::write(&mut s, &Msg::PairB { pake: format!("42{}", &pake[2..]) }.into()).await?,
                            Msg::PairProofA { .. } => {
                                seen.fetch_add(1, Relaxed);
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                    io::Result::Ok(())
                });
            }
        });
        std::thread::sleep(Duration::from_millis(300));
        p.join("123456".into(), None, vec![([127, 0, 0, 1], 47914).into()]);
        let why = wait(&pr, 38, |e| if let Event::PairFailed { why } = e { Some(why) } else { None });
        assert!(why.starts_with("too many tries"), "{why}");
        assert_eq!(proofs.load(Relaxed), JOIN_CHECKS as u64);
    }
}
