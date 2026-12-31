//! The debugging way: apps in windows of their own, with the phone's screen really off. Off until someone switches it on.

use crate::{b64, clip, refresh, screen, trail, App};
use serde_json::{json, Value};
use std::{fs, net::IpAddr};
use tauri::{AppHandle, Emitter, Manager, State};
use yeet_core::mirror::{Look, Mirror};

pub fn folder(s: &App) -> std::path::PathBuf {
    s.log.with_file_name("scrcpy")
}

pub fn make(h: &AppHandle, s: &App) -> std::sync::Arc<Mirror> {
    let (a, b, c, h2) = (s.clone(), s.clone(), s.clone(), h.clone());
    Mirror::new(
        folder(s),
        Box::new(move |m| a.e().send_app(None, m, vec![])),
        Box::new(move |l| trail(&b, l)),
        Box::new(move |why| {
            // Its windows call this from their own threads, and the state asks them back.
            let (h, s) = (h2.clone(), c.clone());
            std::thread::spawn(move || {
                if let Some(w) = why {
                    let _ = h.emit("oops", w);
                }
                let _ = &s;
                refresh(&h);
            });
        }),
    )
}

fn addresses(s: &App, peer: &str) -> Vec<IpAddr> {
    // Over the hotspot first, when it's there.
    let hot = s.direct.lock().unwrap().phone;
    hot.into_iter().chain(s.e().address(peer)).collect()
}

fn online(s: &App) -> Result<String, String> {
    s.e().peers().into_iter().find(|p| p.2).map(|p| p.0).ok_or("Your phone isn't connected".into())
}

/// The list from the phone: names and small pictures, all in one piece.
pub fn list(h: &AppHandle, s: &App, m: &Value, blob: &[u8]) {
    let (mut at, mut v) = (0usize, vec![]);
    for a in m["list"].as_array().into_iter().flatten().take(400) {
        let (pkg, n) = (a["pkg"].as_str().unwrap_or_default(), a["len"].as_u64().unwrap_or(0) as usize);
        let Some(b) = at.checked_add(n).and_then(|e| blob.get(at..e)) else { break };
        at += n;
        if yeet_core::mirror::is_package(pkg) {
            let icon = (n > 0 && n < 200_000 && clip::decode(b).is_some()).then(|| format!("data:image/png;base64,{}", b64(b)));
            v.push(json!({"pkg": pkg, "name": a["name"].as_str().unwrap_or(pkg).chars().filter(|c| !c.is_control()).take(60).collect::<String>(), "icon": icon}));
        }
    }
    let all = json!({"tag": m["tag"], "list": v});
    let _ = fs::write(s.log.with_file_name("apps.json"), all.to_string());
    let _ = h.emit("apps", ());
}

/// What was there last time, and a question to the phone whether that's still right.
#[tauri::command]
pub fn apps(s: State<App>) -> Value {
    let v: Value = fs::read(s.log.with_file_name("apps.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({"tag": "", "list": []}));
    s.e().send_app(None, json!({"k": "apps_want", "have": v["tag"]}), vec![]);
    v["list"].clone()
}

/// `app` empty: the whole screen.
#[tauri::command]
pub fn open_app(h: AppHandle, s: State<App>, app: String, name: String) -> Result<(), String> {
    let s = s.inner().clone();
    let m = s.mirror.get().cloned().ok_or("Switch the debugging way on first")?;
    if let Some(pid) = m.pid(&app) {
        front(pid);
        return Ok(());
    }
    let peer = online(&s)?;
    if s.live.lock().unwrap().opening.replace(app.clone()).is_some() {
        return Err("One moment, another one is still opening".into());
    }
    s.live.lock().unwrap().need = None;
    refresh(&h);
    std::thread::spawn(move || {
        if s.settings().screen_hot && s.direct.lock().unwrap().phone.is_none() {
            crate::go_direct(&h, &s, peer.clone());
            // These windows can't move to another way later, so give the hotspot its chance now.
            let t = std::time::Instant::now();
            let coming = || {
                let d = s.direct.lock().unwrap();
                d.busy && d.phone.is_none()
            };
            while t.elapsed().as_secs() < 50 && coming() {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        let r = m.reach(&peer, &addresses(&s, &peer));
        match r {
            Ok(serial) => {
                let roomy = !serial.contains(':') || s.direct.lock().unwrap().phone.is_some_and(|a| serial.starts_with(&format!("{a}:")));
                if let Err(e) = m.open(&serial, (!app.is_empty()).then_some(app.as_str()), &name, Look { sound: s.settings().screen_sound, roomy }) {
                    let _ = h.emit("oops", e);
                }
            }
            Err(n) => {
                trail(&s, &format!("windows: not opened: {}", n.key()));
                s.live.lock().unwrap().need = Some(n.key());
            }
        }
        s.live.lock().unwrap().opening = None;
        refresh(&h);
    });
    Ok(())
}

#[tauri::command]
pub fn close_app(s: State<App>, app: String) {
    if let Some(m) = s.mirror.get() {
        m.close(&app);
    }
}

/// Show the steps on the phone, and wait there for the code.
#[tauri::command]
pub fn debug_pair(s: State<App>) -> Result<(), String> {
    s.e().send_app(None, json!({"k": "adb_setup"}), vec![]).then_some(()).ok_or("Your phone isn't connected".into())
}

/// The code came, typed into Yeet's notification on the phone.
pub fn code(h: &AppHandle, s: &App, from: String, m: &Value) {
    let (Some(x), Some(port)) = (s.mirror.get().cloned(), m["port"].as_u64().and_then(|p| u16::try_from(p).ok())) else {
        s.e().send_app(Some(&from), json!({"k": "adb_paired", "ok": false, "why": "The debugging way is switched off in Yeet on your laptop."}), vec![]);
        return;
    };
    let (h, s, c) = (h.clone(), s.clone(), m["code"].as_str().unwrap_or_default().to_string());
    std::thread::spawn(move || {
        let r = x.pair(&addresses(&s, &from), port, &c);
        s.e().send_app(Some(&from), json!({"k": "adb_paired", "ok": r.is_ok(), "why": r.as_ref().err()}), vec![]);
        if r.is_ok() {
            s.live.lock().unwrap().need = None;
        }
        refresh(&h);
    });
}

/// Switches that need a word with the phone itself.
#[tauri::command]
pub async fn debug_set(h: AppHandle, s: State<'_, App>, key: String, on: bool) -> Result<(), String> {
    let s = s.inner().clone();
    if key == "debug" {
        if on {
            s.live.lock().unwrap().fetching = true;
            refresh(&h);
            let r = screen::fetch(&folder(&s));
            s.live.lock().unwrap().fetching = false;
            refresh(&h);
            r?;
            let _ = s.mirror.set(make(&h, &s));
        } else {
            // Everything it left on the phone that can be taken back from here, while there's still a way in.
            if let (Some(m), Ok(peer)) = (s.mirror.get(), online(&s)) {
                if s.settings().debug_switch || s.settings().debug_old {
                    if let Ok(serial) = m.reach(&peer, &addresses(&s, &peer)) {
                        if s.settings().debug_old {
                            let _ = m.old_way(&serial, false);
                        }
                        if s.settings().debug_switch {
                            s.e().send_app(None, json!({"k": "adb_done"}), vec![]);
                            let _ = m.let_switch(&serial, false);
                        }
                    }
                }
                m.end();
            }
            let _ = fs::remove_dir_all(folder(&s));
        }
        s.change(|x| {
            x.debug = on;
            if !on {
                x.debug_switch = false;
                x.debug_old = false;
            }
        });
        s.live.lock().unwrap().need = None;
        refresh(&h);
        return Ok(());
    }
    let m = s.mirror.get().cloned().ok_or("Switch the debugging way on first")?;
    let peer = online(&s)?;
    let serial = m.reach(&peer, &addresses(&s, &peer)).map_err(|_| "Open an app the debugging way first, so the phone lets this laptop in")?;
    match key.as_str() {
        "debug_switch" => m.let_switch(&serial, on)?,
        "debug_old" => m.old_way(&serial, on)?,
        _ => return Ok(()),
    }
    s.change(|x| if key == "debug_switch" { x.debug_switch = on } else { x.debug_old = on });
    refresh(&h);
    Ok(())
}

/// Bring a window that's already open to the front.
#[cfg(windows)]
fn front(pid: u32) {
    use windows::{core::BOOL, Win32::{Foundation::{HWND, LPARAM}, UI::WindowsAndMessaging::*}};
    unsafe extern "system" fn each(w: HWND, p: LPARAM) -> BOOL {
        let mut id = 0;
        GetWindowThreadProcessId(w, Some(&mut id));
        if id == p.0 as u32 && IsWindowVisible(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
            let _ = SetForegroundWindow(w);
            return false.into();
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(pid as isize));
    }
}
#[cfg(not(windows))]
fn front(_: u32) {}

/// For the end of Yeet.
pub fn quit(h: &AppHandle) {
    let s = h.state::<App>().inner().clone();
    if let Some(m) = s.mirror.get() {
        m.end();
    }
    s.hands.stop();
}
