//! The window with the phone's app in it. The phone sends its picture over the live connection,
//! this window's page draws it, and the mouse and keys go back the same way.

use crate::{adopt, refresh, trail, App};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::{ipc::{Channel, InvokeResponseBody}, AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const LABEL: &str = "screen";

#[derive(Default)]
pub struct Show {
    peer: Mutex<Option<String>>,
    pipe: Mutex<Option<Channel<InvokeResponseBody>>>,
    /// The phone's last word, for a page that opens a moment later.
    state: Mutex<Value>,
    /// Asked for, or showing.
    on: Mutex<bool>,
    got: Mutex<(u64, u64)>,
}

impl Show {
    pub fn on(&self) -> bool {
        *self.on.lock().unwrap()
    }
}

pub fn start(h: &AppHandle, s: &App) -> Result<(), String> {
    let peer = s.e().peers().into_iter().find(|p| p.2).ok_or("Your phone isn't connected")?;
    if !s.live.lock().unwrap().screens.contains(&peer.0) {
        return Err("Yeet on your phone is an older version. Update it first".into());
    }
    *s.show.peer.lock().unwrap() = Some(peer.0.clone());
    *s.show.on.lock().unwrap() = true;
    tell(h, s, json!({"state": "asking"}));
    window(h, s, &peer.1)?;
    trail(s, "screen: asked the phone");
    s.e().send_app(Some(&peer.0), json!({"k": "screen_want", "cover": s.settings().dark}), vec![]);
    if s.settings().screen_hot {
        crate::go_direct(h, s, peer.0);
    }
    Ok(())
}

fn window(h: &AppHandle, s: &App, name: &str) -> Result<(), String> {
    if let Some(w) = h.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.set_focus();
        return Ok(());
    }
    let (h, s, name) = (h.clone(), s.clone(), name.to_string());
    // Not from inside a command: on Windows that can wait for itself.
    std::thread::spawn(move || {
        let w = WebviewWindowBuilder::new(&h, LABEL, WebviewUrl::App("screen.html".into())).title(name).inner_size(400.0, 880.0).min_inner_size(260.0, 360.0).build();
        match w {
            Ok(w) => w.on_window_event(move |e| {
                if let WindowEvent::Destroyed = e {
                    end(&s);
                }
            }),
            Err(e) => trail(&s, &format!("screen: no window: {e}")),
        }
    });
    Ok(())
}

fn end(s: &App) {
    *s.show.on.lock().unwrap() = false;
    *s.show.pipe.lock().unwrap() = None;
    if let Some(p) = s.show.peer.lock().unwrap().take() {
        s.e().send_app(Some(&p), json!({"k": "screen_stop"}), vec![]);
        s.e().close_live(&p);
        trail(s, "screen: closed here");
    }
}

fn tell(h: &AppHandle, s: &App, v: Value) {
    *s.show.state.lock().unwrap() = v.clone();
    let _ = h.emit_to(LABEL, "screen", v);
}

/// What the phone says about it.
pub fn heard(h: &AppHandle, s: &App, from: &str, m: &Value) {
    if s.show.peer.lock().unwrap().as_deref() != Some(from) {
        return;
    }
    let state = m["state"].as_str().unwrap_or_default();
    let clean = |k: &str| m[k].as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(160).collect::<String>();
    trail(s, &format!("screen: phone says {} {}", clean("state"), clean("why")));
    if state == "off" {
        *s.show.on.lock().unwrap() = false;
        let (n, b) = std::mem::take(&mut *s.show.got.lock().unwrap());
        trail(s, &format!("screen: {n} pictures, {} KB", b / 1000));
    } else {
        *s.show.on.lock().unwrap() = true;
    }
    tell(h, s, json!({"state": state, "why": clean("why"), "control": m["control"] == true, "keys": m["keys"] == true, "cover": s.settings().dark}));
}

/// A picture, or something else over the live connection.
pub fn live(s: &App, from: &str, m: &Value, blob: Vec<u8>) {
    if m["k"] != "pic" || s.show.peer.lock().unwrap().as_deref() != Some(from) {
        return;
    }
    s.e().send_live(from, json!({"k": "seen", "n": m["n"]}), vec![]);
    {
        let mut g = s.show.got.lock().unwrap();
        g.0 += 1;
        g.1 += blob.len() as u64;
    }
    // Five bytes in front: complete or not, width, height.
    let n = |k: &str| (m[k].as_u64().unwrap_or(0).min(8192) as u16).to_be_bytes();
    let mut v = Vec::with_capacity(blob.len() + 5);
    v.push((m["key"] == true) as u8);
    v.extend(n("w"));
    v.extend(n("h"));
    v.extend(blob);
    if let Some(p) = &*s.show.pipe.lock().unwrap() {
        let _ = p.send(InvokeResponseBody::Raw(v));
    }
}

pub fn gone(h: &AppHandle, s: &App, id: &str) {
    if s.show.peer.lock().unwrap().as_deref() == Some(id) && s.show.on() {
        tell(h, s, json!({"state": "lost"}));
    }
}

#[tauri::command]
pub fn show(h: AppHandle, s: State<App>) -> Result<(), String> {
    start(&h, s.inner())?;
    refresh(&h);
    Ok(())
}
/// The page is ready for pictures.
#[tauri::command]
pub fn screen_ready(s: State<App>, pipe: Channel<InvokeResponseBody>) -> Value {
    *s.show.pipe.lock().unwrap() = Some(pipe);
    // It missed whatever came before, so the phone starts over with a complete picture.
    if let Some(p) = &*s.show.peer.lock().unwrap() {
        s.e().open_live(p);
    }
    json!({"now": *s.show.state.lock().unwrap(), "dark": s.settings().dark})
}
/// The mouse and the keys.
#[tauri::command]
pub fn screen_in(s: State<App>, m: Value) {
    if let Some(p) = &*s.show.peer.lock().unwrap() {
        s.e().send_live(p, m, vec![]);
    }
}
#[tauri::command]
pub fn screen_dark(s: State<App>, on: bool, keep: bool) {
    if keep {
        s.change(|x| x.dark = on);
    }
    if let Some(p) = &*s.show.peer.lock().unwrap() {
        s.e().send_app(Some(p), json!({"k": "screen_cover", "on": on}), vec![]);
    }
}
/// For the log: what the page noticed.
#[tauri::command]
pub fn screen_said(s: State<App>, text: String) {
    trail(s.inner(), &format!("screen: {}", text.chars().filter(|c| !c.is_control()).take(200).collect::<String>()));
}

// ---- the debugging way ----

const SCRCPY: &str = "5.2";
const SUM: &str = "f5f70ed1f7fa09577f1b6d79743623bfd52f325c5e4d3c37eec6771d8234e0fa";

/// scrcpy, as its makers published it. Only fetched when someone switches this way on, and checked before it's used.
pub fn fetch(dir: &std::path::Path) -> Result<(), String> {
    use std::{fs, process::{Command, Stdio}};
    if dir.join("scrcpy.exe").is_file() {
        return Ok(());
    }
    let tmp = dir.with_extension("tmp");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let root = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let run = |what: &str, args: &[&str]| {
        let mut c = Command::new(format!(r"{root}\System32\{what}"));
        c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
        let mut c = c.spawn().map_err(|e| e.to_string())?;
        adopt(&c);
        c.wait().map_err(|e| e.to_string())?.success().then_some(()).ok_or(format!("{what} failed"))
    };
    let zip = tmp.join("scrcpy.zip");
    let z = zip.to_string_lossy().into_owned();
    run("curl.exe", &["-L", "--fail", "--proto", "=https", "--max-time", "600", "-o", &z, &format!("https://github.com/Genymobile/scrcpy/releases/download/v{SCRCPY}/scrcpy-win64-v{SCRCPY}.zip")]).map_err(|_| "It couldn't be downloaded. Is the laptop online?")?;
    let b = fs::read(&zip).map_err(|e| e.to_string())?;
    let sum = yeet_core::proto::hex(ring::digest::digest(&ring::digest::SHA256, &b).as_ref());
    if sum != SUM {
        let _ = fs::remove_dir_all(&tmp);
        return Err("What came down isn't what it should be, so it was thrown away".into());
    }
    run("tar.exe", &["-xf", &z, "-C", &tmp.to_string_lossy(), "--strip-components", "1"])?;
    let _ = fs::remove_file(&zip);
    let _ = fs::remove_dir_all(dir);
    fs::rename(&tmp, dir).map_err(|e| e.to_string())
}
