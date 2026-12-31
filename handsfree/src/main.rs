//! Makes this laptop the phone's hands-free set over Bluetooth, so a call's sound comes out here.
//! Windows carries the sound by itself. This only asks for the role, and for a call to be moved.
//!
//! It's a program of its own because Windows wants a package with a name behind it, and the rest of Yeet has none.
//!
//!     YeetCalls run <the phone's Bluetooth name> [the one to use, if several]   lines of JSON both ways
//!     YeetCalls add <package> <folder of this program>
//!     YeetCalls remove
//!     YeetCalls look
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    let r = match a.as_slice() {
        ["run", name, rest @ ..] => win::run(name, rest.first().copied().unwrap_or_default()),
        ["add", package, dir] => win::add(package, dir),
        ["remove"] => win::remove(),
        ["look"] => win::look(),
        // Windows starts it by itself when a call comes in. Yeet starts its own copy when it wants one.
        _ => Ok(()),
    };
    if let Err(e) = r {
        win::out(serde_json::json!({"e": "failed", "why": e.0, "text": e.1}));
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod win {
    use serde_json::{json, Value};
    use std::{
        collections::HashMap,
        io::{BufRead, Write},
        sync::{mpsc, Arc, Mutex},
        time::Duration,
    };
    use windows::{
        core::{Error, GUID, HSTRING, PWSTR},
        ApplicationModel::Calls::*,
        Devices::Enumeration::{DeviceAccessStatus, DeviceInformation},
        Foundation::{EventHandler, TypedEventHandler, Uri},
        Management::Deployment::{AddPackageOptions, PackageManager},
        Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus},
        Win32::Storage::Packaging::Appx::GetCurrentPackageFullName,
    };

    /// What went wrong, for the program, and the details for the log.
    pub struct Bad(pub &'static str, pub String);
    impl From<Error> for Bad {
        fn from(e: Error) -> Self {
            Bad("windows", format!("{} ({:#x})", e.message(), e.code().0))
        }
    }
    type Done<T = ()> = Result<T, Bad>;

    pub fn out(j: Value) {
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "{j}");
        let _ = o.flush();
    }
    fn log(t: impl std::fmt::Display) {
        out(json!({"e": "log", "text": t.to_string()}));
    }

    fn identity() -> Option<String> {
        let mut n = 256u32;
        let mut b = [0u16; 256];
        let r = unsafe { GetCurrentPackageFullName(&mut n, Some(PWSTR(b.as_mut_ptr()))) };
        (r.0 == 0).then(|| String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]))
    }

    pub fn add(package: &str, dir: &str) -> Done {
        let o = AddPackageOptions::new()?;
        o.SetExternalLocationUri(&Uri::CreateUri(&HSTRING::from(dir))?)?;
        o.SetForceUpdateFromAnyVersion(true)?;
        let r = PackageManager::new()?.AddPackageByUriAsync(&Uri::CreateUri(&HSTRING::from(package))?, &o)?.get();
        match r {
            Ok(r) if r.ExtendedErrorCode()?.is_ok() => Ok(out(json!({"e": "added"}))),
            Ok(r) => Err(Bad("package", format!("{} ({:#x})", r.ErrorText()?, r.ExtendedErrorCode()?.0))),
            Err(e) => Err(Bad("package", format!("{} ({:#x})", e.message(), e.code().0))),
        }
    }

    pub fn remove() -> Done {
        let m = PackageManager::new()?;
        for p in m.FindPackagesByUserSecurityIdNamePublisher(&HSTRING::new(), &HSTRING::from("Yeet.Calls"), &HSTRING::from("CN=Yeet calls"))? {
            m.RemovePackageAsync(&p.Id()?.FullName()?)?.get()?;
        }
        Ok(out(json!({"e": "removed"})))
    }

    fn may() -> String {
        AppCapability::Create(&HSTRING::from("phoneCall")).and_then(|c| c.CheckAccess()).map_or_else(
            |e| e.message(),
            |s| match s {
                AppCapabilityAccessStatus::Allowed => "allowed",
                AppCapabilityAccessStatus::DeniedByUser => "denied by user",
                AppCapabilityAccessStatus::DeniedBySystem => "denied by system",
                AppCapabilityAccessStatus::NotDeclaredByApp => "not declared",
                _ => "not asked yet",
            }.into(),
        )
    }

    fn phones() -> Done<Vec<(String, String)>> {
        let all = DeviceInformation::FindAllAsyncAqsFilter(&PhoneLineTransportDevice::GetDeviceSelectorForPhoneLineTransport(PhoneLineTransport::Bluetooth)?)?.get()?;
        let mut v = vec![];
        for d in all {
            v.push((d.Id()?.to_string(), d.Name()?.to_string()));
        }
        Ok(v)
    }

    /// Everything that can be known without a phone, for the log and for tests.
    pub fn look() -> Done {
        let store = PhoneCallManager::RequestStoreAsync().and_then(|s| s.get()).map(|_| "opens".to_string()).unwrap_or_else(|e| format!("{} ({:#x})", e.message(), e.code().0));
        out(json!({"e": "look", "identity": identity(), "calls": may(), "store": store, "phones": phones().map_or_else(|b| b.1, |p| p.len().to_string())}));
        Ok(())
    }

    struct Role {
        device: PhoneLineTransportDevice,
        lines: Arc<Mutex<HashMap<GUID, PhoneLine>>>,
        _watcher: PhoneLineWatcher,
    }
    impl Drop for Role {
        fn drop(&mut self) {
            if self.device.IsRegistered().unwrap_or(false) {
                let _ = self.device.UnregisterApp();
            }
        }
    }

    fn take_role(name: &str, pick: &str, poke: mpsc::Sender<Value>) -> Done<Role> {
        let Some(who) = identity() else { return Err(Bad("identity", "Windows runs this without its package".into())) };
        log(format!("runs as {who}, calls {}", may()));
        let all = phones()?;
        let same = |a: &str, b: &str| !b.is_empty() && a.trim().eq_ignore_ascii_case(b.trim());
        let one = match all.as_slice() {
            [] => return Err(Bad("unpaired", "no phone is paired over Bluetooth with calls switched on".into())),
            [one] => one,
            // The calls of the wrong phone would be worse than none.
            many => match many.iter().find(|p| same(&p.1, pick)).or_else(|| many.iter().find(|p| same(&p.1, name))) {
                Some(p) => p,
                None => {
                    out(json!({"e": "which", "names": many.iter().map(|p| &p.1).collect::<Vec<_>>()}));
                    return Err(Bad("which", format!("{} phones are paired", many.len())));
                }
            },
        };
        let device = PhoneLineTransportDevice::FromId(&HSTRING::from(&one.0))?;
        // Registering fails unless this was asked first.
        let a = device.RequestAccessAsync()?.get()?;
        if a != DeviceAccessStatus::Allowed {
            return Err(Bad(if a == DeviceAccessStatus::DeniedByUser { "privacy" } else { "taken" }, format!("access: {}", a.0)));
        }
        if !device.IsRegistered()? {
            device.RegisterApp().map_err(|e| Bad("taken", format!("{} ({:#x})", e.message(), e.code().0)))?;
        }
        // It can say nothing and still have refused.
        if !device.IsRegistered()? {
            return Err(Bad(if may() == "allowed" { "taken" } else { "privacy" }, format!("not registered, calls {}", may())));
        }

        let lines: Arc<Mutex<HashMap<GUID, PhoneLine>>> = Default::default();
        let w = PhoneCallManager::RequestStoreAsync()?.get()?.RequestLineWatcher()?;
        let (l2, mine, p2) = (lines.clone(), device.DeviceId()?, poke.clone());
        w.LineAdded(&TypedEventHandler::new(move |_, e: windows::core::Ref<PhoneLineWatcherEventArgs>| {
            let Some(e) = e.as_ref() else { return Ok(()) };
            let id = e.LineId()?;
            let (l3, mine, p3) = (l2.clone(), mine.clone(), p2.clone());
            // Waiting inside Windows' own call back could block it.
            std::thread::spawn(move || {
                let Ok(line) = PhoneLine::FromIdAsync(id).and_then(|x| x.get()) else { return };
                if line.TransportDeviceId().is_ok_and(|t| t.to_string().eq_ignore_ascii_case(&mine.to_string())) {
                    l3.lock().unwrap().insert(id, line);
                    let _ = p3.send(json!({"do": "line"}));
                }
            });
            Ok(())
        }))?;
        let (l2, p2) = (lines.clone(), poke.clone());
        w.LineRemoved(&TypedEventHandler::new(move |_, e: windows::core::Ref<PhoneLineWatcherEventArgs>| {
            if let Some(e) = e.as_ref() {
                l2.lock().unwrap().remove(&e.LineId()?);
                let _ = p2.send(json!({"do": "line"}));
            }
            Ok(())
        }))?;
        let p2 = Mutex::new(poke);
        PhoneCallManager::CallStateChanged(&EventHandler::new(move |_, _| {
            let _ = p2.lock().unwrap().send(json!({"do": "look"}));
            Ok(())
        }))?;
        w.Start()?;
        Ok(Role { device, lines, _watcher: w })
    }

    impl Role {
        fn talking(&self) -> Vec<PhoneCall> {
            let lines: Vec<PhoneLine> = self.lines.lock().unwrap().values().cloned().collect();
            let mut v = vec![];
            for l in lines {
                match l.GetAllActivePhoneCallsAsync().and_then(|x| x.get()).and_then(|r| r.AllActivePhoneCalls()) {
                    Ok(c) => v.extend(c),
                    Err(e) => log(format!("can't read the calls: {} ({:#x})", e.message(), e.code().0)),
                }
            }
            v
        }
        /// Move the sound of a running call. True once it's where it should be.
        fn sound(&self, here: bool) -> Option<bool> {
            let want = if here { PhoneCallAudioDevice::LocalDevice } else { PhoneCallAudioDevice::RemoteDevice };
            let mut any = None;
            for c in self.talking() {
                if c.Status().is_ok_and(|s| s != PhoneCallStatus::Talking) {
                    continue;
                }
                if c.AudioDevice().is_ok_and(|a| a == want) {
                    any = Some(true);
                    continue;
                }
                let r = c.ChangeAudioDeviceAsync(want).and_then(|x| x.get());
                log(format!("moving the sound {}: {}", if here { "here" } else { "to the phone" }, r.as_ref().map_or_else(|e| e.message(), |s| format!("answer {}", s.0))));
                any = Some(r.is_ok_and(|s| s == PhoneCallOperationStatus::Succeeded));
            }
            any
        }
    }

    pub fn run(name: &str, pick: &str) -> Done {
        let (tx, rx) = mpsc::channel::<Value>();
        let role = take_role(name, pick, tx.clone())?;
        out(json!({"e": "ready"}));
        let _ = tx.send(json!({"do": "again"}));
        std::thread::spawn(move || {
            for l in std::io::stdin().lock().lines().map_while(Result::ok) {
                if let Ok(j) = serde_json::from_str(&l) {
                    let _ = tx.send(j);
                }
            }
            // Yeet is gone, so give the role back.
            let _ = tx.send(json!({"do": "quit"}));
        });
        let up = |r: &Role| !r.lines.lock().unwrap().is_empty();
        let mut was = None;
        loop {
            let linked = up(&role);
            if was != Some(linked) {
                was = Some(linked);
                out(json!({"e": if linked { "linked" } else { "unlinked" }}));
            }
            let m = rx.recv_timeout(Duration::from_secs(if linked { 60 } else { 20 })).unwrap_or(json!({"do": "again"}));
            match m["do"].as_str().unwrap_or_default() {
                "quit" => return Ok(()),
                "sound" => {
                    let here = m["here"] == true;
                    // Right after answering, Windows needs a moment before it knows of the call.
                    let mut ok = None;
                    for _ in 0..12 {
                        ok = role.sound(here);
                        if ok == Some(true) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    out(json!({"e": "sound", "here": here, "ok": ok == Some(true), "call": ok.is_some()}));
                }
                "again" if !linked => {
                    let r = role.device.ConnectAsync().and_then(|x| x.get());
                    if !matches!(r, Ok(true)) {
                        log(format!("the phone doesn't connect yet: {}", r.map_or_else(|e| e.message(), |_| "no answer".into())));
                    }
                }
                _ => {}
            }
        }
    }
}
