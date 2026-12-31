//! Two real engines talking over real sockets.

use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};
use yeet_core::cable::Long;
use yeet_core::{Config, Engine, Event, Role, Source, TransferInfo};

static PORT: AtomicU16 = AtomicU16::new(21000);

struct Dev {
    e: Option<Engine>,
    rx: mpsc::Receiver<(Event, Vec<u8>)>,
    dir: PathBuf,
    role: Role,
    port: u16,
}

fn dir(n: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = std::env::var("YEET_TEST_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let d = base.join(format!("yeet-test-{}-{}-{n}", std::process::id(), N.fetch_add(1, SeqCst)));
    fs::create_dir_all(&d).unwrap();
    d
}

impl Dev {
    fn new(role: Role) -> Self {
        let port = PORT.fetch_add(1, SeqCst);
        Self::at(dir(if role == Role::Phone { "phone" } else { "laptop" }), role, port)
    }
    fn at(d: PathBuf, role: Role, port: u16) -> Self {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let cfg = Config { data_dir: d.join("data"), out_dir: d.join("in"), name: format!("{role:?}"), role, port };
        let sink = Arc::new(move |e: Event, b: Vec<u8>| {
            let _ = tx.lock().unwrap().send((e, b));
        });
        Dev { e: Some(Engine::start(cfg, sink).unwrap()), rx, dir: d, role, port }
    }
    fn restart(mut self) -> Self {
        self.e.take().unwrap().shutdown();
        Self::at(self.dir.clone(), self.role, self.port)
    }
    fn e(&self) -> &Engine {
        self.e.as_ref().unwrap()
    }
    fn wait<T>(&self, secs: u64, what: &str, mut f: impl FnMut(&Event, &[u8]) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(secs);
        while let Ok((e, b)) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if let Some(t) = f(&e, &b) {
                return t;
            }
        }
        panic!("{:?} never saw: {what}", self.role);
    }
    fn code(&self) -> (String, String) {
        self.e().open_pairing();
        self.wait(5, "code", |e, _| match e {
            Event::PairCode { code, uri, .. } => Some((code.clone(), uri.clone())),
            _ => None,
        })
    }
    fn online(&self) {
        self.wait(20, "online", |e, _| matches!(e, Event::Online { .. }).then_some(()))
    }
    fn finished(&self, secs: u64) -> (String, Option<String>, Vec<String>, u64, u64) {
        self.wait(secs, "transfer end", |e, _| match e {
            Event::Transfer(t) if ["done", "failed", "stopped"].contains(&t.state) => {
                Some((t.state.to_string(), t.error.clone(), t.paths.clone(), t.total, t.ms))
            }
            _ => None,
        })
    }
}

fn aim(uri: &str, port: u16) -> String {
    format!("{}&a=127.0.0.1:{port}", uri.split("&a=").next().unwrap())
}

/// The laptop shows a code, the phone scans it.
fn paired_via(port: Option<u16>) -> (Dev, Dev) {
    let (l, p) = (Dev::new(Role::Desktop), Dev::new(Role::Phone));
    join(&l, &p, port.unwrap_or(l.port));
    (l, p)
}
fn join(l: &Dev, p: &Dev, port: u16) {
    let (_, uri) = l.code();
    p.e().join_uri(&aim(&uri, port)).unwrap();
    p.wait(10, "paired", |e, _| matches!(e, Event::Paired { .. }).then_some(()));
    p.online();
    l.online();
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    blake3::Hasher::new().update(&seed.to_le_bytes()).finalize_xof().fill(&mut v);
    v
}
fn hash(p: &Path) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    std::io::copy(&mut fs::File::open(p).unwrap(), &mut h).unwrap();
    h.finalize()
}
fn files_under(p: &Path) -> Vec<PathBuf> {
    let mut v = vec![];
    for e in fs::read_dir(p).unwrap().flatten() {
        if e.path().is_dir() { v.extend(files_under(&e.path())) } else { v.push(e.path()) }
    }
    v
}

/// A TCP relay whose cable can be pulled, and that can count or cut bytes.
struct Cable {
    port: u16,
    up: Arc<AtomicBool>,
    moved: Arc<AtomicU64>,
    slow: Arc<AtomicBool>,
    /// Bytes per second through the whole cable, each way. 0: as fast as it goes.
    rate: Arc<AtomicU64>,
    socks: Arc<Mutex<Vec<std::net::TcpStream>>>,
}
impl Cable {
    fn to(target: u16) -> Self {
        use std::{io::*, net::*};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        // A cable holds little. This one would grow to megabytes, and count as our delay.
        socket2::SockRef::from(&l).set_recv_buffer_size(64 << 10).unwrap();
        let c = Cable { port: l.local_addr().unwrap().port(), up: Arc::new(true.into()), moved: Default::default(), slow: Default::default(), rate: Default::default(), socks: Default::default() };
        let (up, moved, socks, slow, rate) = (c.up.clone(), c.moved.clone(), c.socks.clone(), c.slow.clone(), c.rate.clone());
        let due = [Arc::new(Mutex::new(Instant::now())), Arc::new(Mutex::new(Instant::now()))];
        std::thread::spawn(move || {
            for a in l.incoming().flatten() {
                if !up.load(SeqCst) {
                    continue;
                }
                let Ok(b) = TcpStream::connect(("127.0.0.1", target)) else { continue };
                socks.lock().unwrap().extend([a.try_clone().unwrap(), b.try_clone().unwrap()]);
                for (k, (mut r, mut w)) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)].into_iter().enumerate() {
                    let (rate, due) = (rate.clone(), due[k].clone());
                    let (moved, slow) = (moved.clone(), slow.clone());
                    std::thread::spawn(move || {
                        let mut buf = vec![0; 16384];
                        while let Ok(n) = r.read(&mut buf) {
                            let rate = rate.load(SeqCst);
                            if rate > 0 {
                                let at = {
                                    let mut d = due.lock().unwrap();
                                    *d = (*d).max(Instant::now()) + Duration::from_secs_f64(n as f64 / rate as f64);
                                    *d
                                };
                                std::thread::sleep(at.saturating_duration_since(Instant::now()));
                            }
                            if n == 0 || w.write_all(&buf[..n]).is_err() {
                                break;
                            }
                            moved.fetch_add(n as u64, SeqCst);
                            if slow.load(SeqCst) {
                                std::thread::sleep(Duration::from_millis(1));
                            }
                        }
                        let _ = w.shutdown(Shutdown::Both);
                    });
                }
            }
        });
        c
    }
    fn pull(&self) {
        self.up.store(false, SeqCst);
        for s in self.socks.lock().unwrap().drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
    fn plug(&self) {
        self.up.store(true, SeqCst);
    }
}

#[test]
fn messages_and_blobs_both_ways() {
    let (l, p) = paired_via(None);
    let img = noise(1, 3_000_000);
    assert!(l.e().send_app(None, json!({"clip": "hello"}), vec![]));
    assert!(p.e().send_app(None, json!({"shot": 1}), img.clone()));
    p.wait(5, "text", |e, _| matches!(e, Event::App { body, .. } if body["clip"] == "hello").then_some(()));
    let got = l.wait(5, "image", |e, b| matches!(e, Event::App { .. }).then(|| b.to_vec()));
    assert!(got == img);
}

#[test]
fn wrong_code_is_refused_and_burns_tries() {
    let (l, p) = (Dev::new(Role::Desktop), Dev::new(Role::Phone));
    let (code, uri) = l.code();
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for _ in 0..5 {
        p.e().join_uri(&aim(&uri.replace(&format!("c={code}"), &format!("c={wrong}")), l.port)).unwrap();
        let why = p.wait(10, "refusal", |e, _| match e {
            Event::PairFailed { why } => Some(why.clone()),
            Event::Paired { .. } => panic!("paired with a wrong code"),
            _ => None,
        });
        assert_eq!(why, "wrong code");
    }
    // Five misses: the old code is dead, even though it was the right one.
    let new = l.wait(5, "new code", |e, _| if let Event::PairCode { code, .. } = e { Some(code.clone()) } else { None });
    if new != code {
        p.e().join_uri(&aim(&uri, l.port)).unwrap();
        p.wait(10, "refusal", |e, _| matches!(e, Event::PairFailed { .. }).then_some(()));
    }
    assert!(l.e().peers().is_empty() && p.e().peers().is_empty());
}

/// Someone on the same network tries code after code, as fast as they can, from a new identity each time.
#[test]
fn guessing_ends_until_a_person_asks_for_a_new_code() {
    let l = Dev::new(Role::Desktop);
    let (mut code, _) = l.code();
    let (mut codes, mut refused) = (1, 0);
    let end = Instant::now() + Duration::from_secs(40);
    let p = Dev::new(Role::Phone);
    loop {
        assert!(Instant::now() < end, "it never stopped");
        let uri = format!("yeet://pair?v=1&c={}&f={}&a=127.0.0.1:{}", if code == "000000" { "111111" } else { "000000" }, l.e().id(), l.port);
        p.e().join_uri(&uri).unwrap();
        p.wait(10, "refusal", |e, _| matches!(e, Event::PairFailed { .. }).then_some(()));
        refused += 1;
        std::thread::sleep(Duration::from_millis(50));
        let mut stopped = false;
        while let Ok((e, _)) = l.rx.try_recv() {
            match e {
                Event::PairCode { code: c, .. } => (code, codes) = (c, codes + 1),
                Event::PairStopped => stopped = true,
                _ => {}
            }
        }
        if stopped {
            break;
        }
    }
    assert!(codes <= 3 && refused <= 15, "{codes} codes, {refused} tries");
    // A code that renews itself brings no new tries. Only a person asking does.
    l.e().renew_pairing();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!l.rx.try_iter().any(|(e, _)| matches!(e, Event::PairCode { .. })), "a new code came by itself");
    let q = Dev::new(Role::Phone);
    join(&l, &q, l.port);
}

#[test]
fn qr_for_another_laptop_is_refused() {
    // The code is right but the certificate isn't the one in the QR code.
    let (l, p, x) = (Dev::new(Role::Desktop), Dev::new(Role::Phone), Dev::new(Role::Desktop));
    let (_, uri) = l.code();
    let swapped = uri.replace(l.e().id(), x.e().id());
    p.e().join_uri(&aim(&swapped, l.port)).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(l.e().peers().is_empty() && p.e().peers().is_empty());
}

#[test]
fn strangers_get_nothing() {
    let (l, p) = paired_via(None);
    // A stranger that believes it is paired (it knows the laptop's id) still gets no session.
    let s = Dev::new(Role::Phone);
    let d = s.dir.clone();
    let port = s.port;
    let mut s = s;
    s.e.take().unwrap().shutdown();
    fs::write(d.join("data/peers.json"), json!({ l.e().id(): {"name": "x", "addrs": [format!("127.0.0.1:{}", l.port)]}}).to_string()).unwrap();
    let s = Dev::at(d, Role::Phone, port);
    std::thread::sleep(Duration::from_secs(4));
    assert!(s.e().peers().iter().all(|x| !x.2), "stranger got online");
    assert!(!s.e().send_app(None, json!({"clip": "evil"}), vec![]));
    // The real pair never noticed.
    assert!(p.e().send_app(None, json!({"clip": "ok"}), vec![]));
    l.wait(5, "ok", |e, _| match e {
        Event::App { body, .. } => { assert_eq!(body["clip"], "ok"); Some(()) }
        _ => None,
    });
}

#[test]
fn junk_and_floods_do_not_hurt() {
    use std::{io::Write, net::TcpStream};
    let (l, p) = paired_via(None);
    let mut held = vec![];
    for i in 0..60u64 {
        let mut c = TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        let _ = c.write_all(&noise(i, 5000));
        held.push(c);
    }
    assert!(p.e().send_app(None, json!({"clip": "still here"}), vec![]));
    l.wait(5, "message", |e, _| matches!(e, Event::App { .. }).then_some(()));
}

#[test]
fn reconnects_after_a_restart() {
    let (l, p) = paired_via(None);
    let l = l.restart();
    l.online();
    p.wait(20, "offline", |e, _| matches!(e, Event::Offline { .. }).then_some(()));
    p.online();
    assert!(l.e().send_app(None, json!({"a": 1}), vec![]));
}

#[test]
fn unpair_cuts_both_sides() {
    let (l, p) = paired_via(None);
    let id = p.e().peers()[0].0.clone();
    p.e().unpair(&id);
    l.wait(5, "unpaired", |e, _| matches!(e, Event::Unpaired { .. }).then_some(()));
    std::thread::sleep(Duration::from_secs(1));
    assert!(l.e().peers().is_empty() && p.e().peers().is_empty());
}

#[test]
fn big_file_survives_pulled_cables() {
    let l = Dev::new(Role::Desktop);
    let c = Cable::to(l.port);
    let p = Dev::new(Role::Phone);
    join(&l, &p, c.port);
    let size = 700 * 1024 * 1024 + 12345;
    let src = l.dir.join("movie.bin");
    {
        use std::io::Write;
        let mut f = fs::File::create(&src).unwrap();
        for i in 0..(size / (1 << 20) + 1) as u64 {
            let n = (size - i as usize * (1 << 20)).min(1 << 20);
            f.write_all(&noise(i, n)).unwrap();
        }
    }
    let to = l.e().peers()[0].0.clone();
    l.e().send_files(&to, vec![Source::Path(src.clone())], "files");
    for frac in [4, 2] {
        p.wait(60, "progress", |e, _| matches!(e, Event::Transfer(t) if t.bytes > t.total / frac).then_some(()));
        c.pull();
        std::thread::sleep(Duration::from_millis(500));
        c.plug();
    }
    let (state, err, paths, ..) = p.finished(90);
    assert_eq!((state.as_str(), err), ("done", None));
    assert!(hash(Path::new(&paths[0])) == hash(&src));
    assert_eq!(l.finished(20).0, "done");
    // Resuming means not starting over: far less than three full copies crossed the cable.
    let moved = c.moved.load(SeqCst);
    assert!(moved < size as u64 * 3 / 2, "sent {moved} for {size}");
    assert_eq!(files_under(&p.dir.join("in")).len(), 1);
}

#[test]
fn many_small_files_and_a_folder() {
    let (l, p) = paired_via(None);
    let d = p.dir.join("Photos");
    for i in 0..3000u64 {
        let sub = d.join(format!("day {}", i % 7));
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join(format!("{i}.txt")), noise(i, (i as usize * 37) % 9000)).unwrap();
    }
    let to = p.e().peers()[0].0.clone();
    // Sent twice: the second copy must not mix with the first.
    for want in ["Photos", "Photos (2)"] {
        p.e().send_files(&to, vec![Source::Path(d.clone())], "files");
        let (state, err, paths, ..) = l.finished(60);
        assert_eq!((state.as_str(), err), ("done", None));
        assert!(paths[0].ends_with(want));
        for f in files_under(&d) {
            assert!(hash(&f) == hash(&Path::new(&paths[0]).join(f.strip_prefix(&d).unwrap())));
        }
    }
}

#[test]
fn same_names_and_empty_files() {
    let (l, p) = paired_via(None);
    let (a, b) = (l.dir.join("a"), l.dir.join("b"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::write(a.join("n.txt"), "one").unwrap();
    fs::write(b.join("n.txt"), "").unwrap();
    let to = l.e().peers()[0].0.clone();
    l.e().send_files(&to, vec![Source::Path(a.join("n.txt")), Source::Path(b.join("n.txt"))], "files");
    let (state, _, paths, ..) = p.finished(20);
    assert_eq!(state, "done");
    let mut got: Vec<_> = paths.iter().map(|p| fs::read_to_string(p).unwrap()).collect();
    got.sort();
    assert_eq!(got, ["", "one"]);
}

#[test]
fn stopping_leaves_nothing_behind() {
    let l = Dev::new(Role::Desktop);
    let p = Dev::new(Role::Phone);
    join(&l, &p, l.port);
    let src = l.dir.join("big.bin");
    fs::File::create(&src).unwrap().set_len(4 << 30).unwrap();
    let to = l.e().peers()[0].0.clone();
    let id = l.e().send_files(&to, vec![Source::Path(src)], "files");
    p.wait(20, "progress", |e, _| matches!(e, Event::Transfer(t) if t.bytes > 0).then_some(()));
    p.e().stop_transfer(&id);
    assert_eq!(p.finished(10).0, "stopped");
    assert_eq!(l.finished(10).0, "stopped");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::read_dir(p.dir.join("in")).unwrap().count(), 0);
}

impl Drop for Dev {
    fn drop(&mut self) {
        if let Some(e) = self.e.take() {
            e.shutdown();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// File data over a second way, while messages stay on the first. Then that way dies.
#[test]
fn a_faster_way_is_used_and_losing_it_is_fine() {
    for (from_phone, start_dead) in [(false, false), (true, false), (false, true), (true, true)] {
        let (l, p) = paired_via(None);
        let c = Cable::to(l.port);
        c.slow.store(true, SeqCst); // Or it's over before it can be pulled.
        if start_dead {
            c.pull();
        }
        // The phone dials the laptop's hotspot, the laptop waits for it. As the apps do.
        l.e().set_fast(p.e().id(), None);
        p.e().set_fast(l.e().id(), Some(([127, 0, 0, 1], c.port).into()));
        let f = dir("src").join("film.bin");
        fs::write(&f, noise(5, 300 << 20)).unwrap();
        let (a, b) = if from_phone { (&p, &l) } else { (&l, &p) };
        a.e().send_files(b.e().id(), vec![Source::Path(f.clone())], "files");
        if !start_dead {
            b.wait(20, "a third", |e, _| matches!(e, Event::Transfer(t) if t.bytes > t.total / 3).then_some(()));
            assert!(c.moved.load(SeqCst) > 90 << 20, "files took the normal way");
            c.pull();
        }
        // What the phone app does when it hears the way is gone.
        p.wait(30, "route lost", |e, _| matches!(e, Event::RouteLost { .. }).then_some(()));
        l.e().clear_fast(p.e().id());
        let got = if from_phone { l.finished(60) } else {
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                let there = p.dir.join("in/film.bin");
                if there.exists() || Instant::now() > end { break ("done".into(), None, vec![there.to_string_lossy().into_owned()], 0, 0) }
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        assert_eq!(got.0, "done", "{:?}", got.1);
        assert_eq!(hash(Path::new(&got.2[0])), hash(&f));
    }
}

/// Two views of one folder, with a cable that can be pulled.
struct Usb {
    dir: PathBuf,
    up: Arc<AtomicBool>,
    packs: Arc<AtomicU64>,
    phone: bool,
    /// Bytes per second going in from the laptop. 0: at once.
    rate: u64,
    long: bool,
    moved: AtomicU64,
}
struct Growing(fs::File, Arc<AtomicBool>, u64, u64);
impl Long for Growing {
    fn write(&mut self, d: &[u8]) -> std::io::Result<()> {
        assert!(!d.windows(20).any(|w| w == [7u8; 20]));
        for c in d.chunks(16384) {
            if !self.1.load(SeqCst) {
                return Err(std::io::Error::other("unplugged"));
            }
            if self.2 > 0 {
                std::thread::sleep(Duration::from_secs_f64(c.len() as f64 / self.2 as f64));
            }
            std::io::Write::write_all(&mut self.0, c)?;
            self.3 -= c.len() as u64;
        }
        Ok(())
    }
    fn end(self: Box<Self>) -> std::io::Result<()> {
        assert_eq!(self.3, 0, "the length told beforehand was wrong");
        Ok(())
    }
}
impl yeet_core::cable::Shelf for Usb {
    fn put(&self, n: &str, d: &[u8]) -> std::io::Result<()> {
        if !self.phone && !self.up.load(SeqCst) {
            return Err(std::io::Error::other("unplugged"));
        }
        std::thread::sleep(Duration::from_millis(30));
        for c in d.chunks(16384).filter(|_| !self.phone && self.rate > 0) {
            std::thread::sleep(Duration::from_secs_f64(c.len() as f64 / self.rate as f64));
            self.moved.fetch_add(c.len() as u64, SeqCst);
        }
        // What lies in the folder must not be readable as it is.
        assert!(!d.windows(20).any(|w| w == [7u8; 20]));
        self.packs.fetch_add(1, SeqCst);
        fs::write(self.dir.join(n), d)
    }
    fn begin(&self, n: &str, total: u64) -> Option<std::io::Result<Box<dyn Long>>> {
        if self.phone || !self.long {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
        self.packs.fetch_add(1, SeqCst);
        // Android makes the file as long as it will be before anything is in it.
        let f = fs::File::create(self.dir.join(n)).unwrap();
        f.set_len(total).unwrap();
        Some(Ok(Box::new(Growing(f, self.up.clone(), self.rate, total))))
    }
    fn moved(&self) -> u64 {
        self.moved.load(SeqCst)
    }
    fn get(&self, n: &str) -> std::io::Result<Vec<u8>> {
        if !self.phone && !self.up.load(SeqCst) {
            return Err(std::io::Error::other("unplugged"));
        }
        fs::read(self.dir.join(n))
    }
    fn remove(&self, n: &str) {
        if self.phone {
            let _ = fs::remove_file(self.dir.join(n));
        }
    }
}

#[test]
fn files_go_over_the_cable_and_survive_pulling_it() {
    for (from_phone, pull, long) in [(false, false, false), (true, false, false), (false, true, false), (true, true, false), (false, false, true), (false, true, true)] {
        let (l, p) = paired_via(None);
        let (dir_, up, packs) = (dir("usb"), Arc::new(AtomicBool::new(true)), Arc::new(AtomicU64::new(0)));
        let side = |phone| Arc::new(Usb { dir: dir_.clone(), up: up.clone(), packs: packs.clone(), phone, rate: 0, long, moved: Default::default() });
        l.e().set_cable(p.e().id(), side(false));
        if long {
            // The real thing on the phone's side.
            p.e().set_cable(l.e().id(), Arc::new(yeet_core::cable::Folder::open(dir_.clone()).unwrap()));
        } else {
            p.e().set_cable(l.e().id(), side(true));
        }
        let f = dir("src").join("film.bin");
        fs::write(&f, vec![7u8; (300 << 20) + 12345]).unwrap();
        let (a, b) = if from_phone { (&p, &l) } else { (&l, &p) };
        a.e().send_files(b.e().id(), vec![Source::Path(f.clone())], "files");
        if pull {
            b.wait(20, "a third", |e, _| matches!(e, Event::Transfer(t) if t.bytes > t.total / 3).then_some(()));
            assert!(long || packs.load(SeqCst) > 5);
            up.store(false, SeqCst);
            // The laptop notices, and its app tells the phone's.
            l.wait(30, "route lost", |e, _| matches!(e, Event::RouteLost { .. }).then_some(()));
            p.e().clear_fast(l.e().id());
        }
        let end = Instant::now() + Duration::from_secs(60);
        let there = b.dir.join("in/film.bin");
        while !there.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(hash(&there), hash(&f));
        if !pull || long {
            assert!(pull || if long { 2..3 } else { 20..30 }.contains(&packs.load(SeqCst)), "all of it by cable, in packs that grow: {}", packs.load(SeqCst));
            let end = Instant::now() + Duration::from_secs(30);
            while !files_under(&dir_).is_empty() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(files_under(&dir_).is_empty(), "packs left behind");
        }
    }
}

/// Some phones take files over USB very slowly. That's still a working cable.
fn slow_cable(long: bool, broken: bool) -> TransferInfo {
    let (l, p) = paired_via(None);
    let (dir_, packs) = (dir("usb"), Arc::new(AtomicU64::new(0)));
    let side = |phone| Arc::new(Usb { dir: dir_.clone(), up: Arc::new(true.into()), packs: packs.clone(), phone, rate: if broken { 0 } else { 70_000 }, long, moved: Default::default() });
    l.e().set_cable(p.e().id(), side(false));
    if long && !broken {
        p.e().set_cable(l.e().id(), Arc::new(yeet_core::cable::Folder::open(dir_.clone()).unwrap()));
    } else {
        p.e().set_cable(l.e().id(), side(true)); // Can't read parts.
    }
    let f = dir("src").join("film.bin");
    fs::write(&f, vec![7u8; (3 << 20) + 5]).unwrap();
    l.e().send_files(p.e().id(), vec![Source::Path(f.clone())], "files");
    let t = p.wait(70, "the file", |e, _| match e {
        Event::RouteLost { .. } => panic!("gave up on a cable that works"),
        Event::Transfer(t) if t.state == "done" => Some(t.clone()),
        _ => None,
    });
    assert_eq!(hash(Path::new(&t.paths[0])), hash(&f));
    assert!(t.net.starts_with("by cable"), "it went another way");
    println!("{}", t.net);
    t
}
#[test]
fn a_slow_cable_is_not_a_dead_one() {
    slow_cable(false, false);
}
#[test]
fn nor_when_it_is_one_long_file() {
    slow_cable(true, false);
}
#[test]
fn a_phone_that_cannot_read_a_growing_file_gets_short_ones() {
    slow_cable(true, true);
}

/// Bad Wi-Fi: little gets through, and answers are slow because the line is full of file data.
#[test]
fn a_very_slow_link_still_gets_there() {
    let l = Dev::new(Role::Desktop);
    let c = Cable::to(l.port);
    let p = Dev::new(Role::Phone);
    join(&l, &p, c.port);
    c.rate.store(200_000, SeqCst);
    let f = dir("src").join("photo.bin");
    fs::write(&f, noise(9, 9 << 20)).unwrap();
    let t = Instant::now();
    p.e().send_files(l.e().id(), vec![Source::Path(f.clone())], "files");
    // Android reports little network changes all the time, and each one has us check the link.
    let end = Instant::now() + Duration::from_secs(150);
    let there = l.dir.join("in/photo.bin");
    let mut n = 0;
    while !there.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
        n += 1;
        if n % 70 == 0 {
            p.e().nudge();
        }
    }
    assert!(there.exists(), "not there after {:?}, {} MB went through the cable", t.elapsed(), c.moved.load(SeqCst) >> 20);
    assert_eq!(hash(&there), hash(&f));
    let waste = c.moved.load(SeqCst) as f64 / (9 << 20) as f64;
    println!("{:?}, {waste:.2} times the file went through", t.elapsed());
    assert!(waste < 1.15, "sent {waste:.2} times the file");
}

/// So slow that one piece takes longer than the time after which a silent link counts as broken.
#[test]
fn a_piece_that_trickles_in_is_not_thrown_away() {
    let l = Dev::new(Role::Desktop);
    let c = Cable::to(l.port);
    let p = Dev::new(Role::Phone);
    join(&l, &p, c.port);
    c.rate.store(60_000, SeqCst);
    let f = dir("src").join("photo.bin");
    fs::write(&f, noise(9, 2 << 20)).unwrap();
    let t = Instant::now();
    p.e().send_files(l.e().id(), vec![Source::Path(f.clone())], "files");
    let there = l.dir.join("in/photo.bin");
    while !there.exists() && t.elapsed() < Duration::from_secs(55) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let waste = c.moved.load(SeqCst) as f64 / (2 << 20) as f64;
    assert!(there.exists(), "not there after {:?}, though {waste:.2} times the file went through", t.elapsed());
    assert_eq!(hash(&there), hash(&f));
    assert!(waste < 1.15, "sent {waste:.2} times the file");
}

/// A screenshot is on its way over bad Wi-Fi, and the person opens the app. That checks the link.
#[test]
fn a_screenshot_survives_a_slow_link_and_a_lost_one() {
    let l = Dev::new(Role::Desktop);
    let c = Cable::to(l.port);
    let p = Dev::new(Role::Phone);
    join(&l, &p, c.port);
    let got = |n: usize, within: u64| {
        l.wait(within, "the screenshot", |e, b| match e {
            Event::Offline { .. } if n == 1 => panic!("dropped the link while it was busy"),
            Event::App { body, .. } if body["k"] == "clip" => Some((body["n"].as_u64(), b.len())),
            _ => None,
        })
    };
    c.rate.store(150_000, SeqCst);
    let shot = noise(4, 900_000);
    assert!(p.e().send_app(None, json!({"k": "clip", "kind": "image", "n": 1}), shot.clone()));
    std::thread::sleep(Duration::from_millis(400));
    p.e().nudge();
    assert_eq!(got(1, 25), (Some(1), shot.len()));
    // The link breaks with one underway: it arrives after the reconnect, and only once.
    assert!(p.e().send_app(None, json!({"k": "clip", "kind": "image", "n": 2}), shot.clone()));
    std::thread::sleep(Duration::from_millis(700));
    c.pull();
    std::thread::sleep(Duration::from_millis(300));
    c.rate.store(0, SeqCst);
    c.plug();
    p.e().nudge();
    assert_eq!(got(2, 40), (Some(2), shot.len()));
    let t = Instant::now();
    while let Ok((e, _)) = l.rx.recv_timeout(Duration::from_secs(3).saturating_sub(t.elapsed())) {
        assert!(!matches!(&e, Event::App { body, .. } if body["k"] == "clip"), "came twice");
    }
}

impl Dev {
    fn live(&self) {
        self.wait(10, "live", |e, _| matches!(e, Event::LiveOn { .. }).then_some(()))
    }
    fn seen(&self, secs: u64) -> (serde_json::Value, usize) {
        self.wait(secs, "something live", |e, b| match e {
            Event::Live { body, .. } => Some((body.clone(), b.len())),
            _ => None,
        })
    }
}

#[test]
fn the_live_connection_opens_from_either_side_and_ends_with_the_pairing() {
    let (l, p) = paired_via(None);
    let (li, pi) = (l.e().id().to_string(), p.e().id().to_string());
    for from_laptop in [true, false] {
        if from_laptop { l.e().open_live(&pi) } else { p.e().open_live(&li) }
        l.live();
        p.live();
        assert!(p.e().send_live(&li, json!({"k": "pic", "key": true}), noise(1, 200_000)));
        assert_eq!(l.seen(5), (json!({"k": "pic", "key": true}), 200_000));
        for n in 0..300 {
            assert!(l.e().send_live(&pi, json!({"n": n}), vec![]), "a press got lost");
        }
        for n in 0..300 {
            assert_eq!(p.seen(5).0["n"], n);
        }
    }
    // Longer than a still picture and a resting mouse take to look like a dead line.
    std::thread::sleep(Duration::from_secs(11));
    assert!(l.e().send_live(&pi, json!({"still": "there"}), vec![]));
    assert_eq!(p.seen(5).0["still"], "there");
    l.e().unpair(&pi);
    p.wait(10, "live off", |e, _| matches!(e, Event::LiveOff { .. }).then_some(()));
    assert!(!p.e().send_live(&li, json!({}), vec![]));
}

#[test]
fn pictures_never_queue_up_on_a_slow_link() {
    let l = Dev::new(Role::Desktop);
    let c = Cable::to(l.port);
    let p = Dev::new(Role::Phone);
    join(&l, &p, c.port);
    let li = l.e().id().to_string();
    p.e().open_live(&li);
    l.live();
    p.live();
    c.rate.store(400_000, SeqCst);
    // Four times what fits through.
    let begun = Instant::now();
    let (mut sent, mut last) = (0, 0u64);
    while begun.elapsed() < Duration::from_secs(6) {
        let at = begun.elapsed().as_millis() as u64;
        if p.e().send_live(&li, json!({"at": at}), vec![7; 20_000]) {
            sent += 1;
            last = at;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    let mut late = vec![];
    while late.last().is_none_or(|x: &(u64, u64)| x.0 != last) {
        let (b, _) = l.seen(10);
        late.push((b["at"].as_u64().unwrap(), begun.elapsed().as_millis() as u64));
    }
    assert_eq!(late.len(), sent);
    let after = begun.elapsed().as_millis() as u64 - last;
    println!("{sent} pictures in 6 s, the last one {after} ms behind");
    assert!(sent > 60 && after < 1800, "{sent} sent, {after} ms behind");
}

#[test]
fn the_live_connection_moves_to_the_faster_way() {
    let l = Dev::new(Role::Desktop);
    let (slow, fast) = (Cable::to(l.port), Cable::to(l.port));
    let p = Dev::new(Role::Phone);
    join(&l, &p, slow.port);
    let li = l.e().id().to_string();
    p.e().open_live(&li);
    l.live();
    p.live();
    p.e().set_fast(&li, Some(([127, 0, 0, 1], fast.port).into()));
    p.e().open_live(&li);
    l.live();
    p.live();
    let was = fast.moved.load(SeqCst);
    assert!(p.e().send_live(&li, json!({}), noise(3, 300_000)));
    assert_eq!(l.seen(5).1, 300_000);
    assert!(fast.moved.load(SeqCst) - was >= 300_000);
    // Back again when the hotspot goes away.
    fast.up.store(false, SeqCst);
    p.e().clear_fast(&li);
    p.e().open_live(&li);
    l.live();
    assert!(p.e().send_live(&li, json!({"back": 1}), vec![]));
    assert_eq!(l.seen(5).0["back"], 1);
}
