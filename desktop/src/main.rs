#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clip;
mod codes;
mod hotspot;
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
    muted: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { folder: PathBuf::new(), clipboard: true, popups: true, startup: true, direct: true, muted: vec![] }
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
    clip: Option<Value>,
    ringing: bool,
    /// How file data travels right now, if not over the shared network.
    route: Option<String>,
}

#[derive(Default)]
struct Usb {
    able: HashSet<String>,
    phone: Option<Arc<usb::Phone>>,
    /// Peer and device, while the phone checks its side.
    trying: Option<(String, String)>,
    using: Option<(String, String)>,
}

#[derive(Default)]
struct Direct {
    spot: Option<hotspot::Spot>,
    /// Phones that said they can join.
    able: HashSet<String>,
    busy: bool,
    joined: bool,
    gone: Option<String>,
    rest: Option<Instant>,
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
    fn state(&self) -> Value {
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
            "pair_error": l.pair_error, "clip": l.clip, "ringing": l.ringing, "route": l.route, "settings": self.settings(),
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

/// What the connection did, for when something needs looking into. Never what was in a message, a copy or a file.
fn trail(s: &App, line: &str) {
    use std::io::Write;
    if fs::metadata(&s.log).is_ok_and(|m| m.len() > 200_000) {
        let _ = fs::remove_file(&s.log);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&s.log) {
        let _ = writeln!(f, "{} {line}", now() / 1000);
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
        for dev in &now_in {
            if skip.get(dev).is_some_and(|t| Instant::now() < *t) && seen.contains(dev) {
                continue;
            }
            if !on.iter().any(|p| able.contains(p)) {
                continue;
            }
            match usb::Phone::open(dev) {
                Ok(Some((who, phone))) => {
                    let Some(peer) = on.iter().find(|p| who.len() == 16 && p.starts_with(&who)).cloned() else { continue };
                    // Prove it works before files depend on it.
                    let test = yeet_core::cable::new_name();
                    if let Err(e) = yeet_core::cable::Shelf::put(&phone, &test, b"hello") {
                        say(&s, format!("cable: can't write to the phone: {e}"));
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
                    // Its answer comes as a message. Without one, look again in a while.
                    skip.insert(dev.clone(), Instant::now() + Duration::from_secs(60));
                }
                // Nothing to see until the person presses Allow on the phone. Look again soon.
                Ok(None) => say(&s, "cable: something is plugged in, but it shows no Yeet folder. Was Allow pressed on the phone?".into()),
                Err(e) => {
                    say(&s, format!("cable: Windows can't open the device: {e}"));
                    skip.insert(dev.clone(), Instant::now() + Duration::from_secs(20));
                }
            }
        }
        seen = now_in;
    }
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

/// Batches with more than this left are worth a hotspot of their own. Smaller ones are done before it's up.
const WORTH_IT: u64 = 100_000_000;

/// Bring up the laptop's hotspot next to a running transfer, watch it, take it down. The files keep
/// moving over the shared network meanwhile, and go back to it if anything here fails.
fn go_direct(h: &AppHandle, s: &App, peer: String) {
    if s.cable.lock().unwrap().using.is_some() {
        return;
    }
    {
        let mut d = s.direct.lock().unwrap();
        if d.busy || !d.able.contains(&peer) || d.rest.is_some_and(|t| Instant::now() < t) {
            return;
        }
        d.busy = true;
        d.joined = false;
        d.gone = None;
    }
    let (h, s) = (h.clone(), s.clone());
    std::thread::spawn(move || {
        let best = |s: &App| s.live.lock().unwrap().transfers.iter().filter(|t| t.state == "moving").map(|t| t.rate).max().unwrap_or(0);
        let why = (|| -> Result<(), String> {
            let net = hotspot::online();
            let spot = hotspot::start()?;
            let (ssid, pass) = (spot.ssid.clone(), spot.pass.clone());
            s.direct.lock().unwrap().spot = Some(spot);
            trail(&s, "hotspot up on 5 GHz");
            s.e().send_app(Some(&peer), json!({"k": "direct", "ssid": ssid, "pass": pass, "port": s.e().port()}), vec![]);
            let begun = Instant::now();
            let (mut quiet, mut cut, mut before, mut on) = (0, 0, 0, None::<Instant>);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                {
                    let wired = s.cable.lock().unwrap().using.is_some();
                    let mut d = s.direct.lock().unwrap();
                    if wired {
                        return Ok(());
                    }
                    if let Some(w) = d.gone.take() {
                        return Err(w);
                    }
                    if d.joined && on.is_none() {
                        on = Some(Instant::now());
                        before = best(&s);
                        trail(&s, &format!("phone joined, was at {} MB/s", before / 1_000_000));
                    }
                }
                cut = if net && !hotspot::online() { cut + 1 } else { 0 };
                if cut >= 4 {
                    return Err("it cut the laptop's internet".into());
                }
                if on.is_none() && begun.elapsed() > Duration::from_secs(40) {
                    return Err("the phone didn't join in time".into());
                }
                if on.is_some_and(|t| t.elapsed().as_secs() == 8) {
                    let r = best(&s);
                    trail(&s, &format!("over the hotspot: {} MB/s", r / 1_000_000));
                    if r > 0 && r < before / 10 * 8 {
                        return Err("the normal Wi-Fi was faster".into());
                    }
                }
                let moving = s.live.lock().unwrap().transfers.iter().any(|t| ["moving", "waiting"].contains(&t.state));
                quiet = if moving { 0 } else { quiet + 1 };
                if quiet >= 8 {
                    return Ok(());
                }
            }
        })();
        let wired = s.cable.lock().unwrap().using.is_some();
        if !wired {
            s.e().clear_fast(&peer);
        }
        s.e().send_app(Some(&peer), json!({"k": "direct_off", "keep": wired}), vec![]);
        let spot = s.direct.lock().unwrap().spot.take();
        if let Some(x) = spot {
            hotspot::stop(&x);
        }
        if !wired {
            s.live.lock().unwrap().route = None;
        }
        trail(&s, &match &why { Ok(()) => "hotspot off, files are done".into(), Err(e) => format!("no hotspot: {e}") });
        let mut d = s.direct.lock().unwrap();
        d.busy = false;
        d.joined = false;
        // Don't keep trying what just failed.
        d.rest = why.is_err().then(|| Instant::now() + Duration::from_secs(600));
        drop(d);
        refresh(&h);
    });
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
            {
                let mut l = s.live.lock().unwrap();
                match l.transfers.iter_mut().find(|x| x.id == t.id && x.sending == t.sending) {
                    Some(x) => *x = t.clone(),
                    None => l.transfers.push_front(t.clone()),
                }
                l.transfers.truncate(40);
            }
            let _ = h.emit("transfer", &t);
            if t.state == "moving" && t.total.saturating_sub(t.bytes) > WORTH_IT && s.settings().direct {
                go_direct(h, &s, t.peer.clone());
            }
            if ended && t.total > 5_000_000 {
                let how = s.live.lock().unwrap().route.clone().unwrap_or("shared network".into());
                trail(&s, &format!("{} {} MB, {}, {} MB/s, {how}", if t.sending { "sent" } else { "got" }, t.total / 1_000_000, t.state, t.total / t.ms.max(1) / 1000));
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
        Event::PairFailed { why } => s.live.lock().unwrap().pair_error = Some(why),
        Event::Paired { .. } => s.live.lock().unwrap().pair_error = None,
        Event::Offline { id } => {
            let mut l = s.live.lock().unwrap();
            l.battery.remove(&id);
            l.ringing = false;
            drop(l);
            s.direct.lock().unwrap().able.remove(&id);
            s.cable.lock().unwrap().able.remove(&id);
            trail(&s, "phone disconnected");
        }
        Event::Unpaired { id } => {
            let mut l = s.live.lock().unwrap();
            l.notes.retain(|n| n.peer != id);
        }
        Event::Online { .. } => trail(&s, "phone connected"),
        Event::RouteLost { .. } if s.cable.lock().unwrap().using.is_some() => drop_cable(h, &s, "it stopped answering"),
        Event::RouteLost { .. } => s.direct.lock().unwrap().gone = Some("the phone lost the hotspot".into()),
        Event::App { id, body } => on_message(h, &s, id, body, blob),
    }
    refresh(h);
}

fn on_message(h: &AppHandle, s: &App, id: String, m: Value, blob: Vec<u8>) {
    let str = |k: &str| m[k].as_str().unwrap_or_default().to_string();
    match m["k"].as_str().unwrap_or_default() {
        "clip" => {
            let asked = m["manual"].as_bool().unwrap_or(false);
            if !asked && !s.settings().clipboard {
                return;
            }
            if m["kind"] == "image" {
                if s.clip.set_image(&blob) {
                    s.note_clip(false, if m["shot"] == true { "shot" } else { "image" }, "");
                }
            } else {
                let t = str("text");
                if s.clip.set_text(&t) {
                    s.note_clip(false, "text", &t);
                }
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
                s.live.lock().unwrap().route = Some("USB cable".into());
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
            if d.busy && d.spot.is_some() && s.cable.lock().unwrap().using.is_none() {
                d.joined = true;
                drop(d);
                s.e().set_fast(&id, None);
                s.live.lock().unwrap().route = Some("5 GHz hotspot".into());
            }
        }
        "direct_no" => {
            let mut d = s.direct.lock().unwrap();
            if d.busy {
                d.gone = Some(format!("phone: {}", str("why").chars().filter(|c| !c.is_control()).take(120).collect::<String>()));
            }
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
fn pair(h: AppHandle, s: State<App>, on: bool) {
    s.live.lock().unwrap().pair_error = None;
    if on {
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
    trail(s.inner(), "log opened");
    reveal(&s.log);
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
        "unmute" => x.muted.retain(|m| Some(m.as_str()) != value.as_str()),
        _ => {}
    });
    if key == "startup" {
        set_startup(on);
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
            state, pair, choose, choose_folder, send_clipboard, transfer, note, ring, unpair, set, show_log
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
            });
            a.manage(app.clone());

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
            // One of ours, left on by a crash or a power cut.
            std::thread::spawn(hotspot::tidy);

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
