#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod calls;
mod clip;
mod codes;
mod hotspot;
mod net;
mod screen;
mod toast;
mod usb;

use clip::{Clip, Clipboard};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    AppHandle, DragDropEvent, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use yeet_core::{engine::TransferInfo, Config, Engine, Event, Role, Source};

/// The one place the app's name lives on this side.
const APP: &str = "Yeet";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    folder: PathBuf,
    clipboard: bool,
    popups: bool,
    startup: bool,
    direct: bool,
    /// The kind of hotspot that worked last time.
    hot: String,
    /// Name and password of our own hotspot. The same every time, so it stays one network to the phone.
    spot: (String, String),
    muted: Vec<String>,
    /// Show who's calling.
    calls: bool,
    /// And play it here, over Bluetooth.
    call_sound: bool,
    /// Which phone, if several are paired over Bluetooth.
    call_phone: String,
    /// Cover the phone's screen while one of its apps is shown here.
    dark: bool,
    screen_hot: bool,
    /// The debugging way, and what goes with it.
    debug: bool,
    screen_sound: bool,
    debug_switch: bool,
    debug_old: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { folder: PathBuf::new(), clipboard: true, popups: true, startup: true, direct: true, hot: String::new(), spot: Default::default(), muted: vec![], calls: true, call_sound: false, call_phone: String::new(), dark: true, screen_hot: false, debug: false, screen_sound: true, debug_switch: false, debug_old: false }
    }
}

#[derive(Clone, Serialize)]
struct Note {
    peer: String,
    key: String,
    app: String,
    pkg: String,
    title: String,
    text: String,
    when: u64,
    reply: Option<u64>,
    code: Option<String>,
    icon: Option<String>,
}

#[derive(Default)]
struct Live {
    notes: VecDeque<Note>,
    icons: HashMap<String, String>,
    transfers: VecDeque<TransferInfo>,
    battery: HashMap<String, (u64, bool)>,
    code: Option<Value>,
    pair_error: Option<String>,
    /// Too many wrong codes, so none is shown until someone presses for it.
    pair_stopped: bool,
    clip: Option<Value>,
    ringing: bool,
    /// How file data travels right now, if not over the shared network.
    route: Option<String>,
    /// Why the cable or the hotspot isn't used, in words for a person.
    cable_why: Option<String>,
    spot_why: Option<String>,
    phone_net: Option<String>,
    began: HashMap<String, Instant>,
    /// Per transfer: when and at how many bytes the log last mentioned it.
    said: HashMap<String, (Instant, u64)>,
    /// What the connection check is doing, or found.
    check: Vec<String>,
    /// Calls on the phone, by the phone's own name for each.
    calls: Vec<Value>,
    /// The phone may tell about calls and take them.
    can_call: Option<bool>,
    /// The phone's Bluetooth name.
    bt: String,
    /// How call sound is doing: off, starting, ready, linked, or what's wrong. And the phones to pick from.
    hands: String,
    hands_names: Vec<String>,
    /// The sound of the running call comes out here.
    here: bool,
    /// Phones that can show an app.
    screens: HashSet<String>,
    opening: Option<String>,
    need: Option<&'static str>,
    fetching: bool,
}

#[derive(Default)]
struct Usb {
    able: HashSet<String>,
    phone: Option<Arc<usb::Phone>>,
    /// Peer and device, while the phone checks its side.
    trying: Option<(String, String)>,
    using: Option<(String, String)>,
    /// What the phone says of its port: data comes through, and files are allowed.
    port: Option<(bool, bool)>,
    /// When it stopped answering while still plugged in.
    lost: Vec<Instant>,
}

#[derive(Default)]
struct Direct {
    spot: Option<hotspot::Spot>,
    /// Phones that said they can join.
    able: HashSet<String>,
    busy: bool,
    joined: bool,
    gone: Option<String>,
    /// The band the phone found it on.
    mhz: u64,
    rest: Option<Instant>,
    /// How long it took from asking for a hotspot to files using it.
    took: Option<Duration>,
    /// The phone's own address in the hotspot, while it's in there.
    phone: Option<std::net::IpAddr>,
}

struct Shared {
    engine: OnceLock<Engine>,
    clip: Clipboard,
    set: Mutex<Settings>,
    set_path: PathBuf,
    icon_dir: PathBuf,
    live: Mutex<Live>,
    direct: Mutex<Direct>,
    cable: Mutex<Usb>,
    log: PathBuf,
    probe: Mutex<Option<Probe>>,
    logs: std::sync::atomic::AtomicU64,
    show: screen::Show,
    mirror: OnceLock<Arc<yeet_core::mirror::Mirror>>,
    hands: calls::Hands,
}
type App = Arc<Shared>;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Shared {
    fn e(&self) -> &Engine {
        self.engine.get().expect("engine starts before the window")
    }
    fn settings(&self) -> Settings {
        self.set.lock().unwrap().clone()
    }
    fn change(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.set.lock().unwrap();
        f(&mut s);
        if let Ok(j) = serde_json::to_vec_pretty(&*s) {
            let _ = yeet_core::identity::write_private(&self.set_path, &j);
        }
    }
    /// The device to talk to: whichever is connected, or the first paired one.
    fn target(&self) -> Option<String> {
        let mut p = self.e().peers();
        p.sort_by_key(|x| !x.2);
        p.into_iter().next().map(|x| x.0)
    }
    fn send(&self, paths: Vec<PathBuf>) -> Result<(), String> {
        let to = self.target().ok_or("Pair your phone first")?;
        if !paths.is_empty() {
            self.e().send_files(&to, paths.into_iter().map(Source::Path).collect(), "files");
        }
        Ok(())
    }
    /// Someone is looking at the phone's screen, so a hotspot stays as long as that goes on.
    fn watching(&self) -> bool {
        self.settings().screen_hot && (self.show.on() || self.live.lock().unwrap().opening.is_some() || self.mirror.get().is_some_and(|m| !m.open_ones().is_empty()))
    }
    fn state(&self) -> Value {
        let windows = self.mirror.get().map(|m| m.open_ones()).unwrap_or_default();
        let l = self.live.lock().unwrap();
        let peers: Vec<_> = self
            .e()
            .peers()
            .into_iter()
            .map(|(id, name, on)| {
                let b = l.battery.get(&id).filter(|_| on);
                json!({"id": id, "name": name, "online": on, "battery": b.map(|b| b.0), "charging": b.is_some_and(|b| b.1)})
            })
            .collect();
        json!({
            "peers": peers, "notes": l.notes, "icons": l.icons, "transfers": l.transfers, "code": l.code,
            "pair_error": l.pair_error, "pair_stopped": l.pair_stopped, "clip": l.clip, "ringing": l.ringing, "route": l.route, "tips": [&l.cable_why, &l.spot_why], "phone_net": l.phone_net, "check": l.check,
            "calls": l.calls, "can_call": l.can_call, "hands": l.hands, "hands_names": l.hands_names, "hands_able": calls::possible(), "here": l.here,
            "screen": !l.screens.is_empty(), "windows": windows, "opening": l.opening, "need": l.need, "fetching": l.fetching,
            "settings": self.settings(),
        })
    }
    fn push_clip(&self, c: Clip) -> bool {
        match c {
            Clip::Text(t) => self.e().send_app(None, json!({"k": "clip", "kind": "text", "text": t}), vec![]),
            Clip::Image(b) => self.e().send_app(None, json!({"k": "clip", "kind": "image"}), b),
        }
    }
    fn note_clip(&self, out: bool, kind: &str, text: &str) {
        let short: String = text.trim().chars().take(80).collect();
        self.live.lock().unwrap().clip = Some(json!({"out": out, "kind": kind, "text": short, "when": now()}));
    }
}

#[cfg(windows)]
fn clock() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}-{:02} {:02}:{:02}:{:02}", t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}
#[cfg(not(windows))]
fn clock() -> String {
    format!("{}", now() / 1000)
}

/// What the connection did, for when something needs looking into. Never what was in a message, a copy or a file.
fn trail(s: &App, line: &str) {
    use std::io::Write;
    if fs::metadata(&s.log).is_ok_and(|m| m.len() > 600_000) {
        // Keep the newer half.
        let old = fs::read_to_string(&s.log).unwrap_or_default();
        let lines: Vec<&str> = old.lines().collect();
        let _ = fs::write(&s.log, lines[lines.len() / 2..].join("\n") + "\n");
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&s.log) {
        let _ = writeln!(f, "{} {line}", clock());
    }
}

/// Notice the phone on a cable, and use it for files while it's there.
fn watch_usb(h: AppHandle, s: App) {
    let mut seen: Vec<String> = vec![];
    let mut said = String::new();
    let mut say = move |s: &App, t: String| {
        if t != said {
            trail(s, &t);
            said = t;
        }
    };
    let mut skip: HashMap<String, Instant> = HashMap::new();
    loop {
        std::thread::sleep(Duration::from_secs(3));
        let on: Vec<String> = s.e().peers().into_iter().filter(|p| p.2).map(|p| p.0).collect();
        let now_in = if on.is_empty() { vec![] } else { usb::plugged() };
        let (using, able) = {
            let c = s.cable.lock().unwrap();
            (c.using.clone(), c.able.clone())
        };
        if let Some((peer, dev)) = &using {
            if !now_in.contains(dev) || !on.contains(peer) {
                drop_cable(&h, &s, "unplugged");
            }
            seen = now_in;
            continue;
        }
        if now_in != seen {
            trail(&s, &format!("cable: Windows shows {}", if now_in.is_empty() { "no phone".into() } else { now_in.iter().map(|d| usb::name(d)).collect::<Vec<_>>().join(", ") }));
        }
        // USB sticks and cameras are listed too. Only the phone knows whether it hangs on a computer.
        let wired = !on.is_empty() && s.cable.lock().unwrap().port.is_some_and(|p| p.0);
        let tell = |why: &str| tell_why(&h, &s, wired.then_some(why));
        if !wired {
            tell_why(&h, &s, None);
        } else if now_in.is_empty() {
            tell("The cable is in, but the phone is only charging. Pull down its notifications, tap the USB one and pick Transferring files.");
        }
        for dev in &now_in {
            if skip.get(dev).is_some_and(|t| Instant::now() < *t) && seen.contains(dev) {
                continue;
            }
            if !on.iter().any(|p| able.contains(p)) {
                say(&s, format!("cable: Windows sees {}, but the phone's app hasn't said it can share files", usb::name(dev)));
                tell("The cable is in, but Yeet on the phone isn't ready for it. Open Yeet on the phone, then plug the cable in again.");
                continue;
            }
            match usb::Phone::open(dev) {
                Ok(Ok((who, phone))) => {
                    let Some(peer) = on.iter().find(|p| who.len() == 16 && p.starts_with(&who)).cloned() else {
                        say(&s, "cable: that's another phone than the one that's connected".into());
                        continue;
                    };
                    // Prove it works before files depend on it.
                    let test = yeet_core::cable::new_name();
                    if let Err(e) = yeet_core::cable::Shelf::put(&phone, &test, b"hello") {
                        say(&s, format!("cable: can't write to the phone: {e}"));
                        tell("The cable is in, but the phone won't let the laptop put files on it. Unplug it, unlock the phone, plug it in and press Allow.");
                        skip.insert(dev.clone(), Instant::now() + Duration::from_secs(60));
                        continue;
                    }
                    {
                        let mut c = s.cable.lock().unwrap();
                        c.phone = Some(Arc::new(phone));
                        c.trying = Some((peer.clone(), dev.clone()));
                    }
                    say(&s, "cable: phone found".into());
                    s.e().send_app(Some(&peer), json!({"k": "cable", "test": test}), vec![]);
                    // Its answer comes as a message. Without one, or when the cable gets lost, look again soon.
                    skip.insert(dev.clone(), Instant::now() + Duration::from_secs(10));
                }
                // Nothing to see until the person presses Allow on the phone. Look again soon.
                Ok(Err(why)) => {
                    say(&s, format!("cable: {} opened, but {}", usb::name(dev), match &why { usb::Missing::Storage => "it shows no storage. Allow hasn't been pressed on the phone, or it's set to charge only".into(), usb::Missing::Folder(f) => f.clone() }));
                    // A stick next to the phone also has no Yeet folder. It would only cover up what's wrong with the phone.
                    if matches!(why, usb::Missing::Folder(_)) && now_in.len() > 1 {
                        skip.insert(dev.clone(), Instant::now() + Duration::from_secs(5));
                        continue;
                    }
                    tell(match why {
                        usb::Missing::Storage => "The cable is in, but the phone isn't sharing its files. Unlock it and press Allow, or pull down its notifications, tap the USB one and pick Transferring files.",
                        usb::Missing::Folder(_) => "The cable is in and the phone shares its files, but Yeet's folder isn't there. Open Yeet on the phone once, then plug the cable in again.",
                    });
                    skip.insert(dev.clone(), Instant::now() + Duration::from_secs(5));
                }
                Err(e) => {
                    say(&s, format!("cable: Windows can't open {}: {e}", usb::name(dev)));
                    tell("The cable is in, but Windows can't open the phone. Unplug it, unlock the phone and plug it in again.");
                    skip.insert(dev.clone(), Instant::now() + Duration::from_secs(20));
                }
            }
        }
        seen = now_in;
    }
}

/// The same words on both screens, once.
fn tell_why(h: &AppHandle, s: &App, why: Option<&str>) {
    let mut l = s.live.lock().unwrap();
    if l.cable_why.as_deref() == why {
        return;
    }
    l.cable_why = why.map(Into::into);
    drop(l);
    s.e().send_app(None, json!({"k": "cable_why", "text": why.unwrap_or("")}), vec![]);
    refresh(h);
}

fn drop_cable(h: &AppHandle, s: &App, why: &str) {
    let was = {
        let mut c = s.cable.lock().unwrap();
        c.phone = None;
        c.trying = None;
        c.using.take()
    };
    if let Some((peer, _)) = was {
        trail(s, &format!("cable off: {why}"));
        s.live.lock().unwrap().route = None;
        s.e().clear_fast(&peer);
        s.e().send_app(Some(&peer), json!({"k": "cable_off"}), vec![]);
        refresh(h);
    }
}

/// Files start on the shared network at once. A hotspot is worth it when they'd still be busy by the time it's up.
/// Both numbers are measured: the speed right now, and how long the last hotspot took.
fn worth_a_hotspot(s: &App, t: &TransferInfo) -> bool {
    if t.state != "moving" {
        return false;
    }
    if std::env::var_os("YEET_EAGER").is_some() {
        return true;
    }
    let since = *s.live.lock().unwrap().began.entry(t.id.clone()).or_insert_with(Instant::now);
    let up = s.direct.lock().unwrap().took.unwrap_or(Duration::from_secs(8));
    since.elapsed() > Duration::from_secs(2) && t.total.saturating_sub(t.bytes) / t.rate.max(1) > up.as_secs()
}

const FASTER: &str = "the normal Wi-Fi was faster";

/// Bring up the laptop's hotspot next to a running transfer, watch it, take it down. The files keep
/// moving over the shared network meanwhile, and go back to it if anything here fails.
fn go_direct(h: &AppHandle, s: &App, peer: String) {
    {
        let mut c = s.cable.lock().unwrap();
        c.lost.retain(|t| t.elapsed() < Duration::from_secs(600));
        // It'll be back in seconds, and switching the Wi-Fi around meanwhile only gets in the way.
        // Unless it keeps getting lost.
        let back_soon = c.port.is_some_and(|p| p.0) && c.lost.len() < 3 && c.lost.last().is_some_and(|t| t.elapsed() < Duration::from_secs(60));
        if c.using.is_some() || back_soon {
            return;
        }
    }
    {
        let mut d = s.direct.lock().unwrap();
        if d.busy || d.rest.is_some_and(|t| Instant::now() < t) {
            return;
        }
        if !d.able.contains(&peer) {
            drop(d);
            let w = "Files could go faster over a hotspot. Open Yeet on your phone and press Allow under Faster files over a hotspot.";
            let new = s.live.lock().unwrap().spot_why.replace(w.into()).as_deref() != Some(w);
            if new {
                trail(s, "no hotspot: the phone hasn't allowed it");
                refresh(h);
            }
            return;
        }
        d.busy = true;
    }
    let (h, s) = (h.clone(), s.clone());
    std::thread::spawn(move || {
        let why = hotspots(&h, &s, &peer, false);
        s.live.lock().unwrap().spot_why = why.as_ref().err().map(|e| if e == FASTER { "Files went over the Wi-Fi, because it was faster than the hotspot.".into() } else { format!("Files went over the Wi-Fi. The hotspot didn't work: {e}.") });
        let mut d = s.direct.lock().unwrap();
        d.busy = false;
        // Trying costs the Wi-Fi speed, on both ends. Don't keep doing what just failed.
        d.rest = why.is_err().then(|| Instant::now() + Duration::from_secs(1800));
        drop(d);
        refresh(&h);
    });
}

/// Each kind of hotspot in turn, the one that worked last time first. `test`: no files, only see which can be joined.
fn hotspots(h: &AppHandle, s: &App, peer: &str, test: bool) -> Result<(), String> {
    use hotspot::Way::*;
    let ways = if s.settings().hot == Mobile.key() { [Mobile, Direct] } else { [Direct, Mobile] };
    let mut last = Err(String::new());
    for way in ways {
        if !test && !s.watching() && !s.live.lock().unwrap().transfers.iter().any(|t| ["moving", "waiting"].contains(&t.state)) {
            break;
        }
        last = one_hotspot(h, s, peer, way, test);
        let joined = s.direct.lock().unwrap().joined;
        trail(s, &format!("{}: {}", way.name(), match &last { Ok(()) if joined => "off again, it worked".to_string(), Ok(()) => "off again, the files were done or on the cable before the phone joined".into(), Err(e) => format!("no good: {e}") }));
        if joined && last.is_ok() {
            s.change(|x| x.hot = way.key().into());
        }
        if test {
            let mhz = s.direct.lock().unwrap().mhz;
            say_check(h, s, &format!("{}: {}", way.name(), match &last { Ok(()) => format!("your phone joined it{}", band(mhz)), Err(e) => format!("didn't work. {e}.") }));
        } else if joined || last.is_ok() {
            break;
        }
    }
    last
}

fn band(mhz: u64) -> &'static str {
    match mhz { 0 => "", 1..3000 => " on 2.4 GHz", 3000..5925 => " on 5 GHz", _ => " on 6 GHz" }
}

fn one_hotspot(h: &AppHandle, s: &App, peer: &str, way: hotspot::Way, test: bool) -> Result<(), String> {
    {
        let mut d = s.direct.lock().unwrap();
        d.joined = false;
        d.gone = None;
        d.phone = None;
        d.mhz = 0;
    }
    // Bytes over seconds. The momentary speed jumps around, and can be 0 on a slow link.
    let moved = |s: &App| s.live.lock().unwrap().transfers.iter().map(|t| t.bytes).sum::<u64>();
    let per_s = |from: u64, to: u64, t: Instant| to.saturating_sub(from) * 1000 / (t.elapsed().as_millis() as u64).max(1);
    let why = (|| -> Result<(), String> {
        let net = hotspot::online();
        let asked = Instant::now();
        let had = moved(s);
        trail(s, &format!("starting a {}, laptop on {}", way.name(), net::describe()));
        let s2 = s.clone();
        let spot = hotspot::start(way, s.settings().spot.0, s.settings().spot.1, &s.log.with_file_name("own-hotspot.json"), move |l| trail(&s2, &l))?;
        let (ssid, pass, five) = (spot.ssid.clone(), spot.pass.clone(), spot.five);
        if let Some(n) = &spot.note {
            trail(s, &format!("not asked for 5 GHz: {n}"));
        }
        s.direct.lock().unwrap().spot = Some(spot);
        trail(s, &format!("{} up after {:.1} s{}", way.name(), asked.elapsed().as_secs_f32(), if five { ", asked for 5 GHz" } else { "" }));
        s.e().send_app(Some(peer), json!({"k": "direct", "ssid": ssid, "pass": pass, "port": s.e().port(), "five": five, "test": test}), vec![]);
        let begun = Instant::now();
        let (mut quiet, mut cut, mut before, mut on) = (0, 0, 0, None::<Instant>);
        let mut mark = None::<(Instant, u64)>;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            {
                let wired = s.cable.lock().unwrap().using.is_some();
                let mut d = s.direct.lock().unwrap();
                if wired && !test {
                    return Ok(());
                }
                if let Some(w) = d.gone.take() {
                    return Err(w);
                }
                if d.joined && on.is_none() {
                    on = Some(Instant::now());
                    before = per_s(had, moved(s), asked);
                    d.took = Some(asked.elapsed());
                    trail(s, &format!("phone joined{} after {:.1} s, was at {} KB/s", band(d.mhz), asked.elapsed().as_secs_f32(), before / 1000));
                    if test {
                        return Ok(());
                    }
                    s.live.lock().unwrap().route = Some(format!("hotspot{}", band(d.mhz)));
                }
            }
            cut = if net && !hotspot::online() { cut + 1 } else { 0 };
            if cut >= 4 {
                return Err("it cut the laptop's internet".into());
            }
            if on.is_none() && begun.elapsed() > Duration::from_secs(45) {
                return Err("the phone didn't join in time".into());
            }
            // The first seconds go into switching over.
            if mark.is_none() && on.is_some_and(|t| t.elapsed().as_secs() >= 2) {
                mark = Some((Instant::now(), moved(s)));
            }
            if let Some((t, b)) = mark.filter(|m| m.0.elapsed().as_secs() == 8) {
                let r = per_s(b, moved(s), t);
                trail(s, &format!("over the hotspot: {} KB/s", r / 1000));
                let still = s.live.lock().unwrap().transfers.iter().any(|t| t.state == "moving");
                if still && r < before / 10 * 8 {
                    return Err(FASTER.into());
                }
            }
            let moving = s.live.lock().unwrap().transfers.iter().any(|t| ["moving", "waiting"].contains(&t.state));
            quiet = if moving || test || s.watching() { 0 } else { quiet + 1 };
            // Nobody is waiting for it any more, joined or not.
            if quiet >= 15 {
                return Ok(());
            }
        }
    })();
    let wired = s.cable.lock().unwrap().using.is_some();
    if !wired {
        s.e().clear_fast(peer);
    }
    s.e().send_app(Some(peer), json!({"k": "direct_off", "keep": wired}), vec![]);
    let spot = {
        let mut d = s.direct.lock().unwrap();
        d.phone = None;
        d.spot.take()
    };
    if let Some(x) = spot {
        hotspot::stop(&x);
    }
    if !wired {
        s.live.lock().unwrap().route = None;
    }
    refresh(h);
    why
}

// ---- the connection check ----

fn say_check(h: &AppHandle, s: &App, line: &str) {
    trail(s, &format!("check: {line}"));
    s.live.lock().unwrap().check.push(line.into());
    refresh(h);
}

/// Measures every way there is without a file, in the open, and leaves it all in the log.
fn run_check(h: AppHandle, s: App) -> Result<(), String> {
    let peer = s.e().peers().into_iter().find(|p| p.2).map(|p| p.0).ok_or("Your phone isn't connected")?;
    {
        let mut d = s.direct.lock().unwrap();
        if d.busy || s.probe.lock().unwrap().is_some() {
            return Err("It's busy with files. Try again when they're done".into());
        }
        d.busy = true;
    }
    s.live.lock().unwrap().check.clear();
    std::thread::spawn(move || {
        trail(&s, &format!("---- check started, laptop on {}", net::describe()));
        say_check(&h, &s, "Checking your Wi-Fi. This takes about a minute.");
        for up in [true, false] {
            *s.probe.lock().unwrap() = Some(Probe::default());
            s.e().send_app(Some(&peer), json!({"k": "check", "up": up}), vec![]);
            if !up {
                // One on its way and one waiting, so the link never runs dry and nothing piles up.
                probe_out(&s, &peer);
                probe_out(&s, &peer);
            }
            let t = Instant::now();
            let router = |s: &App| s.probe.lock().unwrap().as_ref().and_then(|p| p.router.clone());
            while t.elapsed() < Duration::from_secs(3) && router(&s).is_none() {
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(r) = router(&s) {
                trail(&s, &format!("laptop to the router, link busy: {}", net::ping(&r)));
            }
            std::thread::sleep(Duration::from_secs(9).saturating_sub(t.elapsed()));
            let p = s.probe.lock().unwrap().take().unwrap_or_default();
            let what = if up { "Phone to laptop over Wi-Fi" } else { "Laptop to phone over Wi-Fi" };
            say_check(&h, &s, &match p.rate() {
                Some(r) => format!("{what}: {:.1} MB/s", r as f64 / 1e6),
                None => format!("{what}: too slow to measure"),
            });
            std::thread::sleep(Duration::from_secs(2));
        }
        let cable = {
            let c = s.cable.lock().unwrap();
            c.using.as_ref().filter(|u| u.0 == peer).and_then(|_| c.phone.clone())
        };
        check_cable(&h, &s, &peer, cable);
        let able = s.direct.lock().unwrap().able.contains(&peer);
        if able {
            let _ = hotspots(&h, &s, &peer, true);
        } else {
            say_check(&h, &s, "Hotspot: the phone hasn't allowed it, or it's switched off there");
        }
        let mut d = s.direct.lock().unwrap();
        d.busy = false;
        d.rest = None;
        drop(d);
        phone_log(&s);
        say_check(&h, &s, "Done. Press Show the log to read it.");
        trail(&s, "---- check done");
    });
    Ok(())
}

/// Laptop to phone over the cable: files of three sizes, each step timed. The phone reads them, deletes them,
/// and measures its own storage, because the cable can't be faster than that.
fn check_cable(h: &AppHandle, s: &App, peer: &str, phone: Option<Arc<usb::Phone>>) {
    let Some(p) = phone else {
        say_check(h, s, "Cable: not in use. Plug it in to have it checked too.");
        return;
    };
    let mut names = vec![];
    let mut best = Ok(0);
    for mb in [4, 16, 128] {
        let name = yeet_core::cable::new_name();
        names.push(name.clone());
        match usb::time_one(&p, &name, mb) {
            Ok((line, rate)) => {
                trail(s, &format!("check: {line}"));
                best = Ok(rate);
            }
            Err(e) => {
                best = Err(e.to_string());
                break;
            }
        }
    }
    s.e().send_app(Some(peer), json!({"k": "cable_check", "names": names}), vec![]);
    say_check(h, s, &match best {
        Ok(r) => format!("Laptop to phone over the cable: {:.1} MB/s", r as f64 / 1e6),
        Err(e) => format!("Laptop to phone over the cable: failed. {e}"),
    });
    std::thread::sleep(Duration::from_secs(6));
}

/// A stretch of the shared network being measured.
#[derive(Default)]
struct Probe {
    first: Option<Instant>,
    last: Option<Instant>,
    bytes: u64,
    router: Option<String>,
}
impl Probe {
    /// From the first block's arrival to the last, so the first one doesn't count.
    fn count(&mut self, n: usize) {
        self.last = Some(Instant::now());
        if self.first.is_none() { self.first = self.last } else { self.bytes += n as u64 }
    }
    fn rate(&self) -> Option<u64> {
        let ms = self.last?.duration_since(self.first?).as_millis() as u64;
        (ms > 0).then(|| self.bytes * 1000 / ms)
    }
}
const PROBE: usize = 128 << 10;

fn probe_out(s: &App, to: &str) {
    // Sealed on the way, so what's in it doesn't matter.
    s.e().send_app(Some(to), json!({"k": "probe"}), vec![7; PROBE]);
}

/// Ask the phone for its log and give it a moment, so one file tells the whole story.
fn phone_log(s: &App) {
    let n = s.logs.load(std::sync::atomic::Ordering::Relaxed);
    if s.e().send_app(None, json!({"k": "want_log"}), vec![]) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            if s.logs.load(std::sync::atomic::Ordering::Relaxed) != n {
                break;
            }
        }
    }
}

fn refresh(h: &AppHandle) {
    let _ = h.emit("state", h.state::<App>().state());
}

fn bring_up(h: &AppHandle) {
    if let Some(w) = h.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

// ---- things that arrive ----

fn on_event(h: &AppHandle, e: Event, blob: Vec<u8>) {
    let s = h.state::<App>().inner().clone();
    match e {
        Event::Transfer(t) => {
            let ended = ["done", "failed", "stopped"].contains(&t.state);
            let first = {
                let mut l = s.live.lock().unwrap();
                let first = !l.transfers.iter().any(|x| x.id == t.id && x.sending == t.sending);
                match l.transfers.iter_mut().find(|x| x.id == t.id && x.sending == t.sending) {
                    Some(x) => *x = t.clone(),
                    None => l.transfers.push_front(t.clone()),
                }
                l.transfers.truncate(40);
                first
            };
            let _ = h.emit("transfer", &t);
            if s.settings().direct && worth_a_hotspot(&s, &t) {
                go_direct(h, &s, t.peer.clone());
            }
            // Small things don't bother with the cable.
            let small = t.total <= yeet_core::cable::WORTH && s.cable.lock().unwrap().using.is_some();
            let way = |s: &App| s.live.lock().unwrap().route.clone().filter(|_| !small).unwrap_or("the shared network".into());
            let net = if t.net.is_empty() { String::new() } else { format!(", {}", t.net) };
            if first {
                trail(&s, &format!("{} {} files, {} KB, over {}, laptop on {}", if t.sending { "sending" } else { "getting" }, t.files, t.total / 1000, way(&s), net::describe()));
            }
            // A line now and then, so a stall shows, and what else was going on just then.
            let line = {
                let mut l = s.live.lock().unwrap();
                let (at, b) = *l.said.entry(t.id.clone()).or_insert((Instant::now(), t.bytes));
                (!ended && at.elapsed() >= Duration::from_secs(5)).then(|| {
                    l.said.insert(t.id.clone(), (Instant::now(), t.bytes));
                    format!("{} of {} KB, {} KB/s{net}", t.bytes / 1000, t.total / 1000, t.bytes.saturating_sub(b) / (at.elapsed().as_millis() as u64).max(1))
                })
            };
            if let Some(l) = line {
                trail(&s, &l);
            }
            if ended {
                s.live.lock().unwrap().said.remove(&t.id);
                s.live.lock().unwrap().began.remove(&t.id);
                let how = match (t.state, &t.error) { ("stopped", None) => "stopped on this laptop".to_string(), (x, Some(e)) => format!("{x} {e}"), (x, None) => x.into() };
                trail(&s, &format!("{} {} of {} KB in {} s ({} KB/s), {how}, at the end over {}{net}", if t.sending { "sent" } else { "got" }, t.bytes / 1000, t.total / 1000, t.ms / 1000, t.bytes / t.ms.max(1), way(&s)));
            }
            if ended {
                refresh(h);
                let hidden = h.get_webview_window("main").is_none_or(|w| !w.is_focused().unwrap_or(false));
                if hidden && !t.sending && t.state == "done" {
                    let what = if t.files == 1 { t.name.clone() } else { format!("{} files", t.files) };
                    let (h, p) = (h.clone(), t.paths.first().cloned());
                    toast::show_plain(&what, "Arrived from your phone. Click to see it.", move || {
                        if let Some(p) = &p {
                            reveal(Path::new(p));
                        } else {
                            bring_up(&h);
                        }
                    });
                }
            }
            return;
        }
        Event::PairCode { code, uri, seconds } => {
            let mut l = s.live.lock().unwrap();
            let qr = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::L).ok();
            let dots = qr.map(|q| json!({"w": q.width(), "d": q.to_colors().iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect::<String>()}));
            l.code = Some(json!({"code": code, "qr": dots, "until": now() + seconds * 1000}));
        }
        Event::PairClosed => s.live.lock().unwrap().code = None,
        Event::PairStopped => {
            let mut l = s.live.lock().unwrap();
            l.code = None;
            l.pair_error = None;
            l.pair_stopped = true;
        }
        Event::PairFailed { why } => s.live.lock().unwrap().pair_error = Some(why),
        Event::Paired { .. } => {
            let mut l = s.live.lock().unwrap();
            l.pair_error = None;
            l.pair_stopped = false;
        }
        Event::Offline { id } => {
            let mut l = s.live.lock().unwrap();
            l.battery.remove(&id);
            l.ringing = false;
            l.can_call = None;
            l.screens.remove(&id);
            let calls = std::mem::take(&mut l.calls);
            drop(l);
            s.direct.lock().unwrap().able.remove(&id);
            s.cable.lock().unwrap().able.remove(&id);
            for c in calls {
                toast::clear(c["id"].as_str().unwrap_or_default());
            }
            screen::gone(h, &s, &id);
            trail(&s, "phone disconnected");
        }
        Event::Unpaired { id } => {
            let mut l = s.live.lock().unwrap();
            l.notes.retain(|n| n.peer != id);
        }
        Event::Online { .. } => trail(&s, &format!("phone connected, laptop on {}", net::describe())),
        Event::RouteLost { .. } if s.cable.lock().unwrap().using.is_some() => {
            s.cable.lock().unwrap().lost.push(Instant::now());
            drop_cable(h, &s, "it stopped answering");
        }
        Event::RouteLost { .. } => s.direct.lock().unwrap().gone = Some("the phone lost the hotspot".into()),
        Event::App { id, body } => on_message(h, &s, id, body, blob),
        // Many a second. Nothing on the main window depends on them.
        Event::Live { id, body } => return screen::live(&s, &id, &body, blob),
        Event::LiveOn { .. } | Event::LiveOff { .. } => return,
    }
    refresh(h);
}

fn on_message(h: &AppHandle, s: &App, id: String, m: Value, blob: Vec<u8>) {
    let str = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    match m["k"].as_str().unwrap_or_default() {
        "clip" => {
            let asked = m["manual"].as_bool().unwrap_or(false);
            if !asked && !s.settings().clipboard {
                trail(s, "a copy from the phone was ignored: clipboard sync is off here");
                return;
            }
            let secret = m["private"] == true;
            let (what, ok) = if m["kind"] == "image" {
                let what = if m["shot"] == true { "screenshot" } else { "picture" };
                let ok = s.clip.set_image(&blob);
                if ok {
                    s.note_clip(false, if m["shot"] == true { "shot" } else { "image" }, "");
                }
                (what, ok)
            } else {
                let t = str("text");
                let ok = if secret { s.clip.set_secret(&t) } else { s.clip.set_text(&t) };
                if ok {
                    s.note_clip(false, "text", if secret { "a private copy" } else { &t });
                }
                ("text", ok)
            };
            let line = format!("{what} from the phone, {} KB, {}", blob.len() / 1000, if ok { "is on the clipboard" } else { "couldn't be put on the clipboard" });
            trail(s, &line);
            if what == "screenshot" {
                s.e().send_app(Some(&id), json!({"k": "took", "text": line}), vec![]);
            }
        }
        "notif" => {
            let set = s.settings();
            let pkg = str("pkg");
            if set.muted.contains(&pkg) {
                return;
            }
            let icon = save_icon(s, &pkg, &blob);
            let n = Note {
                peer: id,
                key: str("key"),
                app: str("app"),
                title: str("title"),
                text: str("text"),
                when: m["when"].as_u64().unwrap_or_else(now),
                reply: m["reply"].as_u64(),
                code: codes::find(&str("title"), &str("text")),
                icon: None,
                pkg,
            };
            let quiet = m["silent"].as_bool().unwrap_or(false);
            {
                let mut l = s.live.lock().unwrap();
                l.notes.retain(|x| x.key != n.key);
                l.notes.push_front(n.clone());
                l.notes.truncate(100);
            }
            if set.popups && !quiet {
                let (h2, n2) = (h.clone(), n.clone());
                let t = toast::Toast {
                    key: &n.key, app: &n.app, title: &n.title, text: &n.text, icon: icon.as_deref(),
                    reply: n.reply.is_some(), code: n.code.as_deref(),
                };
                let _ = toast::show(&t, move |p| {
                    let s = h2.state::<App>();
                    match p {
                        toast::Press::Reply(t) => {
                            s.e().send_app(Some(&n2.peer), json!({"k": "notif_reply", "key": n2.key, "i": n2.reply, "text": t}), vec![]);
                        }
                        toast::Press::Copy(c) => {
                            s.clip.set_text(&c);
                        }
                        toast::Press::Open => bring_up(&h2),
                    }
                });
            }
        }
        "notif_gone" => {
            let k = str("key");
            s.live.lock().unwrap().notes.retain(|n| n.key != k);
            toast::clear(&k);
        }
        "battery" => {
            let b = (m["pct"].as_u64().unwrap_or(0).min(100), m["charging"] == true);
            s.live.lock().unwrap().battery.insert(id, b);
        }
        "can_direct" => {
            let mut d = s.direct.lock().unwrap();
            if m["on"] == true { d.able.insert(id) } else { d.able.remove(&id) };
        }
        "net" => {
            let t: String = str("text").chars().filter(|c| !c.is_control()).take(160).collect();
            trail(s, &format!("phone on {t}"));
            s.live.lock().unwrap().phone_net = Some(t);
        }
        "usb" => {
            let (power, data, files, open) = (m["power"] == true, m["data"] == true, m["files"] == true, m["open"] == true);
            trail(s, &format!("phone's USB port: power={power} data={data} files={files} allowed={open}"));
            s.cable.lock().unwrap().port = Some((data, files && open));
        }
        "can_cable" => {
            s.cable.lock().unwrap().able.insert(id);
        }
        // The phone read our test file, so both sides see the same folder.
        "cable_ok" => {
            let mut c = s.cable.lock().unwrap();
            if let (Some(p), Some(t)) = (c.phone.clone(), c.trying.take_if(|t| t.0 == id)) {
                c.using = Some(t);
                drop(c);
                s.e().set_cable(&id, p);
                let mut l = s.live.lock().unwrap();
                l.route = Some("USB cable".into());
                l.cable_why = None;
                drop(l);
                trail(s, "cable on");
            }
        }
        "cable_no" => {
            trail(s, &format!("cable: phone said {}", str("why").chars().filter(|c| !c.is_control()).take(120).collect::<String>()));
            s.cable.lock().unwrap().trying = None;
            drop_cable(h, s, "the phone lost it");
        }
        "direct_ok" => {
            let mut d = s.direct.lock().unwrap();
            if d.busy && d.spot.is_some() && (m["test"] == true || s.cable.lock().unwrap().using.is_none()) {
                d.joined = true;
                d.mhz = m["mhz"].as_u64().unwrap_or(0);
                d.phone = str("ip").parse().ok();
                drop(d);
                if m["test"] != true {
                    s.e().set_fast(&id, None);
                }
            }
        }
        "probe" => {
            let mut p = s.probe.lock().unwrap();
            if let Some(p) = p.as_mut() {
                p.count(blob.len());
                s.e().send_app(Some(&id), json!({"k": "probe_ok"}), vec![]);
            }
        }
        "probe_ok" => {
            let more = s.probe.lock().unwrap().as_mut().map(|p| p.count(PROBE)).is_some();
            if more {
                probe_out(s, &id);
            }
        }
        "router" => {
            if let (Some(p), Ok(a)) = (s.probe.lock().unwrap().as_mut(), str("ip").parse::<std::net::Ipv4Addr>()) {
                if a.is_private() {
                    p.router = Some(a.to_string());
                }
            }
        }
        "log" => {
            let t: String = str("text").chars().filter(|c| *c == '\n' || !c.is_control()).take(60_000).collect();
            trail(s, &format!("the phone's own log:\n    {}\n    (end of the phone's log)", t.replace('\n', "\n    ")));
            s.logs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        "said" => trail(s, &format!("phone: {}", str("text").chars().filter(|c| !c.is_control()).take(300).collect::<String>())),
        "direct_no" => {
            let mut d = s.direct.lock().unwrap();
            if d.busy {
                d.gone = Some(format!("phone: {}", str("why").chars().filter(|c| !c.is_control()).take(120).collect::<String>()));
            }
        }
        "can_screen" => {
            s.live.lock().unwrap().screens.insert(id);
        }
        "screen" => screen::heard(h, s, &id, &m),
        "apps" => apps::list(h, s, &m, &blob),
        "adb" => {
            if let Some(x) = s.mirror.get() {
                x.hear(&m);
            }
        }
        "adb_code" => apps::code(h, s, id, &m),
        "can_call" => {
            let on = m["on"] == true;
            {
                let mut l = s.live.lock().unwrap();
                l.can_call = Some(on);
                l.bt = str("bt").chars().filter(|c| !c.is_control()).take(80).collect();
            }
            if s.settings().call_sound && !["ready", "linked", "starting"].contains(&s.live.lock().unwrap().hands.as_str()) {
                hands_on(h, s, false);
            }
        }
        "call" => on_call(h, s, m),
        "call_no" => {
            let _ = h.emit("oops", str("why").chars().take(160).collect::<String>());
        }
        "ringing" => s.live.lock().unwrap().ringing = m["on"] == true,
        "reply_failed" => {
            let _ = h.emit("oops", "That chat was already closed on the phone, so the reply wasn't sent");
        }
        "url" => {
            let u = str("url");
            if is_web(&u) {
                open_with_system(&u);
            }
        }
        _ => {}
    }
}

// ---- calls ----

fn on_call(h: &AppHandle, s: &App, m: Value) {
    if !s.settings().calls {
        return;
    }
    let str = |k: &str| m[k].as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(200).collect::<String>();
    let (id, state) = (str("id"), str("state"));
    if id.is_empty() {
        return;
    }
    let was = {
        let mut l = s.live.lock().unwrap();
        let was = l.calls.iter().position(|c| c["id"] == id.as_str()).map(|i| l.calls.remove(i));
        if state != "none" && l.calls.len() < 6 {
            let mut c = json!({"id": id, "state": state, "who": str("who"), "app": str("app"), "answer": m["answer"] == true, "end": m["end"] == true, "phone": id == "phone"});
            c["since"] = was.as_ref().filter(|w| w["state"] == c["state"]).map_or(json!(now()), |w| w["since"].clone());
            l.calls.push(c);
        }
        if l.calls.is_empty() {
            l.here = false;
        }
        was
    };
    let before = was.as_ref().and_then(|w| w["state"].as_str()).unwrap_or("none").to_string();
    trail(s, &format!("call: {before} to {state}{}", if id == "phone" { "" } else { ", in an app" }));
    if state == "ringing" {
        let who = str("who");
        // The name came a moment later: say it in the same place, without ringing again from the start.
        if before != "ringing" || was.is_some_and(|w| w["who"] != who.as_str()) {
            let (h2, s2, id2) = (h.clone(), s.clone(), id.clone());
            let _ = toast::call(&id, if who.is_empty() { "Someone is calling" } else { &who }, if id == "phone" { "Incoming call on your phone" } else { "Incoming call" }, &str("app"), m["answer"] == true, m["end"] == true, move |p| match p {
                Some(act) => { let _ = press_call(&s2, &id2, act); }
                None => bring_up(&h2),
            });
        }
    } else {
        toast::clear(&id);
    }
    // Picked up, here or on the phone, and the sound is meant to be here.
    if state == "talking" && before != "talking" && id == "phone" && s.settings().call_sound {
        s.hands.say(json!({"do": "sound", "here": true}));
    }
}

fn press_call(s: &App, id: &str, act: &str) -> Result<(), String> {
    s.e().send_app(None, json!({"k": "call_do", "id": id, "act": act}), vec![]).then_some(()).ok_or("Your phone isn't connected. Use the phone for this call".into())
}

/// Call sound on, or on again. `ask`: someone is there to answer Windows' administrator question.
fn hands_on(h: &AppHandle, s: &App, ask: bool) {
    let (h, s) = (h.clone(), s.clone());
    let put = |h: &AppHandle, s: &App, w: &str| {
        s.live.lock().unwrap().hands = w.into();
        refresh(h);
    };
    put(&h, &s, "starting");
    std::thread::spawn(move || {
        let s2 = s.clone();
        if let Err(e) = calls::install(ask, &move |l| trail(&s2, l)) {
            trail(&s, &format!("call sound: {e}"));
            put(&h, &s, "setup");
            let _ = h.emit("oops", e);
            return;
        }
        let name = s.live.lock().unwrap().bt.clone();
        let (h2, s2) = (h.clone(), s.clone());
        let r = s.hands.start(&name, &s.settings().call_phone, move |v| {
            let e = v["e"].as_str().unwrap_or_default();
            match e {
                "log" => return trail(&s2, &format!("call sound: {}", v["text"].as_str().unwrap_or_default())),
                "sound" => {
                    let ok = v["ok"] == true;
                    trail(&s2, &format!("call sound: here={} worked={ok} windows knows the call={}", v["here"], v["call"]));
                    s2.live.lock().unwrap().here = if ok { v["here"] == true } else { false };
                    if !ok && v["here"] == true {
                        let _ = h2.emit("oops", "The call is on your phone. Windows couldn't bring its sound here");
                    }
                }
                "which" => {
                    s2.live.lock().unwrap().hands_names = v["names"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).take(8).collect();
                }
                "failed" => {
                    trail(&s2, &format!("call sound: {} {}", v["why"].as_str().unwrap_or_default(), v["text"].as_str().unwrap_or_default()));
                    s2.live.lock().unwrap().hands = v["why"].as_str().unwrap_or("windows").into();
                }
                "ready" | "linked" | "unlinked" => {
                    trail(&s2, &format!("call sound: {e}"));
                    s2.live.lock().unwrap().hands = if e == "linked" { "linked" } else { "ready" }.into();
                }
                "over" => {
                    let mut l = s2.live.lock().unwrap();
                    if ["starting", "ready", "linked"].contains(&l.hands.as_str()) {
                        l.hands = "windows".into();
                    }
                }
                _ => {}
            }
            refresh(&h2);
        });
        if let Err(e) = r {
            trail(&s, &format!("call sound: {e}"));
            put(&h, &s, "windows");
        }
    });
}

#[tauri::command]
fn call(h: AppHandle, s: State<App>, id: String, act: String) -> Result<(), String> {
    match act.as_str() {
        "answer" | "end" => press_call(s.inner(), &id, &act)?,
        "here" | "there" => {
            if !s.hands.say(json!({"do": "sound", "here": act == "here"})) {
                return Err("Call sound isn't connected".into());
            }
        }
        _ => {}
    }
    refresh(&h);
    Ok(())
}
#[tauri::command]
fn call_sound(h: AppHandle, s: State<App>, on: bool, phone: Option<String>) {
    let s = s.inner().clone();
    s.change(|x| {
        x.call_sound = on;
        if let Some(p) = &phone {
            x.call_phone = p.clone();
        }
    });
    if on {
        hands_on(&h, &s, true);
    } else {
        s.live.lock().unwrap().hands.clear();
        refresh(&h);
        std::thread::spawn(move || {
            s.hands.stop();
            let s2 = s.clone();
            calls::uninstall(&move |l| trail(&s2, l));
        });
    }
}
#[tauri::command]
fn windows_settings(page: String) {
    // Only pages this app talks about.
    if ["bluetooth", "privacy-phonecalls"].contains(&page.as_str()) {
        open_with_system(&format!("ms-settings:{page}"));
    }
}

/// Programs started by Yeet end with it, however it ends.
fn adopt(c: &std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, System::JobObjects::*};
        static JOB: OnceLock<usize> = OnceLock::new();
        let j = *JOB.get_or_init(|| unsafe {
            let Ok(j) = CreateJobObjectW(None, None) else { return 0 };
            let mut i = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(j, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of_val(&i) as u32);
            j.0 as usize
        });
        if j != 0 {
            unsafe {
                let _ = AssignProcessToJobObject(HANDLE(j as *mut _), HANDLE(c.as_raw_handle()));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = c;
}

fn is_web(u: &str) -> bool {
    let l = u.to_lowercase();
    (l.starts_with("https://") || l.starts_with("http://")) && u.len() < 4000 && !u.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

fn save_icon(s: &App, pkg: &str, blob: &[u8]) -> Option<PathBuf> {
    if pkg.is_empty() || !pkg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_') {
        return None;
    }
    let p = s.icon_dir.join(format!("{pkg}.png"));
    if !blob.is_empty() && blob.len() < 200_000 && clip::decode(blob).is_some() {
        let _ = fs::write(&p, blob);
        s.live.lock().unwrap().icons.insert(pkg.into(), format!("data:image/png;base64,{}", b64(blob)));
    }
    p.is_file().then_some(p)
}

fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    o
}

// ---- the system ----

#[cfg(windows)]
fn shell(verb_target: &str, args: Option<String>) {
    use windows::{core::HSTRING, Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL}};
    unsafe {
        let a = args.map(HSTRING::from).unwrap_or_default();
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(verb_target), &a, None, SW_SHOWNORMAL);
    }
}
#[cfg(windows)]
fn open_with_system(u: &str) {
    shell(u, None);
}
/// Show a file in Explorer. Never runs it.
#[cfg(windows)]
fn reveal(p: &Path) {
    shell("explorer.exe", Some(format!("/select,\"{}\"", p.display())));
}
#[cfg(not(windows))]
fn open_with_system(u: &str) {
    let _ = std::process::Command::new("xdg-open").arg(u).spawn();
}
#[cfg(not(windows))]
fn reveal(p: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn();
}

#[cfg(windows)]
fn set_startup(on: bool) {
    use winreg::{enums::*, RegKey};
    let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run") else { return };
    if on {
        if let Ok(p) = std::env::current_exe() {
            let _ = k.set_value(APP, &format!("\"{}\" --tray", p.display()));
        }
    } else {
        let _ = k.delete_value(APP);
    }
}
#[cfg(not(windows))]
fn set_startup(_: bool) {}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "Laptop".into())
}

/// Files named on the command line: "Send to > Yeet" and drops on the shortcut.
fn paths_in(args: &[String]) -> Vec<PathBuf> {
    args.iter().skip(1).filter(|a| !a.starts_with("--")).map(PathBuf::from).filter(|p| p.exists()).collect()
}

// ---- what the window can ask for ----

#[tauri::command]
fn state(s: State<App>) -> Value {
    s.state()
}
#[tauri::command]
fn pair(h: AppHandle, s: State<App>, on: bool, auto: Option<bool>) {
    let auto = auto == Some(true);
    {
        let mut l = s.live.lock().unwrap();
        // Only a person may ask again after too many wrong codes, not the window by itself.
        if on && auto && l.pair_stopped {
            return;
        }
        l.pair_error = None;
        l.pair_stopped = false;
    }
    if on && auto {
        s.e().renew_pairing();
    } else if on {
        s.e().open_pairing();
    } else {
        s.e().close_pairing();
        s.live.lock().unwrap().code = None;
        refresh(&h);
    }
}
#[tauri::command]
async fn choose(h: AppHandle, s: State<'_, App>) -> Result<(), String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    h.dialog().file().pick_files(move |f| {
        let _ = tx.send(f);
    });
    let picked = rx.recv().ok().flatten().unwrap_or_default();
    s.send(picked.into_iter().filter_map(|f| f.into_path().ok()).collect())
}
#[tauri::command]
async fn choose_folder(h: AppHandle, s: State<'_, App>) -> Result<(), String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    h.dialog().file().pick_folder(move |f| {
        let _ = tx.send(f);
    });
    if let Some(p) = rx.recv().ok().flatten().and_then(|f| f.into_path().ok()) {
        s.e().set_out_dir(p.clone());
        s.change(|x| x.folder = p);
        refresh(&h);
    }
    Ok(())
}
#[tauri::command]
fn send_clipboard(h: AppHandle, s: State<App>) -> Result<(), String> {
    match s.clip.read(false) {
        Some(c) => {
            let (kind, text) = match &c { Clip::Text(t) => ("text", t.clone()), Clip::Image(_) => ("image", String::new()) };
            if !s.push_clip(c) {
                return Err("Your phone isn't connected".into());
            }
            s.note_clip(true, kind, &text);
            refresh(&h);
            Ok(())
        }
        None => Err("Nothing on the clipboard to send".into()),
    }
}
#[tauri::command]
fn transfer(s: State<App>, id: String, act: String) {
    match act.as_str() {
        "stop" => s.e().stop_transfer(&id),
        "next" => s.e().send_next(&id),
        "show" => {
            let p = s.live.lock().unwrap().transfers.iter().find(|t| t.id == id).and_then(|t| t.paths.first().cloned());
            if let Some(p) = p {
                reveal(Path::new(&p));
            }
        }
        _ => {}
    }
}
#[tauri::command]
fn note(h: AppHandle, s: State<App>, key: String, act: String, text: Option<String>) -> Result<(), String> {
    let Some(n) = s.live.lock().unwrap().notes.iter().find(|n| n.key == key).cloned() else { return Ok(()) };
    let to = Some(n.peer.as_str());
    match act.as_str() {
        "reply" => {
            let t = text.unwrap_or_default();
            if t.trim().is_empty() {
                return Ok(());
            }
            if !s.e().send_app(to, json!({"k": "notif_reply", "key": key, "i": n.reply, "text": t}), vec![]) {
                return Err("Your phone isn't connected, so the reply wasn't sent".into());
            }
        }
        "dismiss" => {
            s.e().send_app(to, json!({"k": "notif_dismiss", "key": key}), vec![]);
            s.live.lock().unwrap().notes.retain(|x| x.key != key);
            toast::clear(&key);
        }
        "copy" => {
            s.clip.set_text(&n.code.unwrap_or(n.text));
        }
        "mute" => {
            s.change(|x| if !x.muted.contains(&n.pkg) { x.muted.push(n.pkg.clone()) });
            s.live.lock().unwrap().notes.retain(|x| x.pkg != n.pkg);
        }
        _ => {}
    }
    refresh(&h);
    Ok(())
}
#[tauri::command]
fn ring(s: State<App>, on: bool) -> Result<(), String> {
    s.e().send_app(None, json!({"k": "ring", "on": on}), vec![]).then_some(()).ok_or("Your phone isn't connected".into())
}
#[tauri::command]
fn show_log(s: State<App>) {
    trail(s.inner(), &format!("log opened, laptop on {}, phone on {}", net::describe(), s.live.lock().unwrap().phone_net.clone().unwrap_or("?".into())));
    let s = s.inner().clone();
    std::thread::spawn(move || {
        phone_log(&s);
        reveal(&s.log);
    });
}
#[tauri::command]
fn check(h: AppHandle, s: State<App>) -> Result<(), String> {
    run_check(h, s.inner().clone())
}
#[tauri::command]
fn unpair(s: State<App>, id: String) {
    s.e().unpair(&id);
}
#[tauri::command]
fn set(h: AppHandle, s: State<App>, key: String, value: Value) {
    let on = value.as_bool().unwrap_or(false);
    s.change(|x| match key.as_str() {
        "clipboard" => x.clipboard = on,
        "popups" => x.popups = on,
        "startup" => x.startup = on,
        "direct" => x.direct = on,
        "calls" => x.calls = on,
        "dark" => x.dark = on,
        "screen_hot" => x.screen_hot = on,
        "screen_sound" => x.screen_sound = on,
        "unmute" => x.muted.retain(|m| Some(m.as_str()) != value.as_str()),
        _ => {}
    });
    if key == "startup" {
        set_startup(on);
    }
    if key == "calls" && !on {
        for c in std::mem::take(&mut s.live.lock().unwrap().calls) {
            toast::clear(c["id"].as_str().unwrap_or_default());
        }
    }
    refresh(&h);
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|h, args, _| {
            let p = paths_in(&args);
            if p.is_empty() {
                bring_up(h);
            } else {
                if h.state::<App>().send(p).is_err() {
                    bring_up(h);
                }
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            state, pair, choose, choose_folder, send_clipboard, transfer, note, ring, unpair, set, show_log, check, call, call_sound, windows_settings,
            screen::show, screen::screen_ready, screen::screen_in, screen::screen_dark, screen::screen_said,
            apps::apps, apps::open_app, apps::close_app, apps::debug_pair, apps::debug_set
        ])
        .setup(|a| {
            let h = a.handle().clone();
            // YEET_HOME keeps test runs away from real settings.
            let home = std::env::var_os("YEET_HOME").map(PathBuf::from).map_or_else(|| a.path().app_data_dir(), Ok)?;
            let icon_dir = home.join("icons");
            fs::create_dir_all(&icon_dir)?;
            let set_path = home.join("settings.json");
            let read = fs::read(&set_path).ok().and_then(|b| serde_json::from_slice::<Settings>(&b).ok());
            let first_run = read.is_none();
            let mut set = read.unwrap_or_default();
            if set.folder.as_os_str().is_empty() {
                set.folder = match std::env::var_os("YEET_HOME") {
                    Some(d) => PathBuf::from(d).join("in"),
                    None => a.path().download_dir()?.join(APP),
                };
            }
            let folder = set.folder.clone();
            let startup = set.startup;
            let app: App = Arc::new(Shared {
                engine: OnceLock::new(),
                clip: Clipboard::default(),
                set: Mutex::new(set),
                set_path,
                icon_dir,
                live: Default::default(),
                direct: Default::default(),
                cable: Default::default(),
                log: home.join("connection.log"),
                probe: Default::default(),
                logs: Default::default(),
                show: Default::default(),
                mirror: Default::default(),
                hands: Default::default(),
            });
            a.manage(app.clone());
            let _ = yeet_core::mirror::ADOPT.set(adopt);
            if app.settings().debug && apps::folder(&app).is_dir() {
                let _ = app.mirror.set(apps::make(&h, &app));
            }

            let (h2, gate) = (h.clone(), app.clone());
            let cfg = Config { data_dir: home.join("device"), out_dir: folder, name: pc_name(), role: Role::Desktop, port: 0 };
            let ready = Arc::new(OnceLock::<()>::new());
            let ready2 = ready.clone();
            let engine = Engine::start(cfg, Arc::new(move |e, b| {
                ready2.wait();
                let _ = &gate;
                on_event(&h2, e, b)
            }))?;
            let _ = app.engine.set(engine);
            let _ = ready.set(());
            app.change(|_| {});
            if first_run && std::env::var_os("YEET_HOME").is_none() {
                set_startup(startup);
            }

            let icon_png = home.join("app.png");
            let _ = fs::write(&icon_png, include_bytes!("../icons/128x128.png"));
            toast::register(APP, &icon_png);
            let (h9, s9) = (h.clone(), app.clone());
            std::thread::spawn(move || watch_usb(h9, s9));
            trail(&app, &format!("Yeet {} started, laptop on {}", env!("CARGO_PKG_VERSION"), net::describe()));
            if app.settings().spot.1.is_empty() {
                app.change(|x| x.spot = (format!("DIRECT-yt-Yeet-{}", hotspot::word(4)), hotspot::word(16)));
            }
            let (name, keep) = (app.settings().spot.0, app.log.with_file_name("own-hotspot.json"));
            std::thread::spawn(move || hotspot::tidy(&name, &keep));

            let (h3, gate, live) = (h.clone(), app.clone(), app.clone());
            app.clip.watch(
                move || gate.settings().clipboard && gate.e().peers().iter().any(|p| p.2),
                move |c| {
                    let (kind, text) = match &c { Clip::Text(t) => ("text", t.clone()), Clip::Image(_) => ("image", String::new()) };
                    if live.push_clip(c) {
                        live.note_clip(true, kind, &text);
                        refresh(&h3);
                    }
                },
            );

            let args: Vec<String> = std::env::args().collect();
            let tray = args.iter().any(|x| x == "--tray");
            let w = WebviewWindowBuilder::new(a, "main", WebviewUrl::default())
                .title(APP)
                .inner_size(960.0, 660.0)
                .min_inner_size(760.0, 540.0)
                .visible(!tray)
                .build()?;
            let (h4, w2) = (h.clone(), w.clone());
            w.on_window_event(move |e| match e {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = w2.hide();
                }
                WindowEvent::DragDrop(d) => match d {
                    DragDropEvent::Enter { paths, .. } => {
                        let _ = h4.emit("drag", paths.len());
                    }
                    DragDropEvent::Drop { paths, .. } => {
                        let _ = h4.emit("drag", 0);
                        if let Err(x) = h4.state::<App>().send(paths.clone()) {
                            let _ = h4.emit("oops", x);
                        }
                    }
                    DragDropEvent::Leave => {
                        let _ = h4.emit("drag", 0);
                    }
                    _ => {}
                },
                _ => {}
            });

            let open = MenuItem::with_id(a, "open", format!("Open {APP}"), true, None::<&str>)?;
            let send = MenuItem::with_id(a, "send", "Send files", true, None::<&str>)?;
            let quit = MenuItem::with_id(a, "quit", "Quit", true, None::<&str>)?;
            let icon = a.default_window_icon().cloned().ok_or("no icon")?;
            TrayIconBuilder::with_id("tray")
                .icon(icon)
                .tooltip(APP)
                .menu(&Menu::with_items(a, &[&open, &send, &quit])?)
                .show_menu_on_left_click(false)
                .on_menu_event(|h, e| match e.id.as_ref() {
                    "open" => bring_up(h),
                    "send" => {
                        let h = h.clone();
                        tauri::async_runtime::spawn(async move { let _ = choose(h.clone(), h.state::<App>()).await; });
                    }
                    "quit" => {
                        if let Some(x) = h.state::<App>().direct.lock().unwrap().spot.take() {
                            hotspot::stop(&x);
                        }
                        apps::quit(h);
                        h.exit(0)
                    }
                    _ => {}
                })
                .on_tray_icon_event(|t, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, .. } = e {
                        bring_up(t.app_handle());
                    }
                })
                .build(a)?;

            let p = paths_in(&args);
            if !p.is_empty() {
                let _ = app.send(p);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Yeet could not start");
}
