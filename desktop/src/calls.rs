//! Calls: the helper that plays their sound here over Bluetooth, and setting it up.
//! Seeing, answering and ending a call goes over Yeet's own link and needs none of this.

use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::Mutex,
};

#[derive(Default)]
pub struct Hands {
    /// The program, and the way to talk to it. The number tells an old one's last words from the new one's.
    held: Mutex<Option<(u64, Child, ChildStdin)>>,
    count: std::sync::atomic::AtomicU64,
}

fn program() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name(if cfg!(windows) { "YeetCalls.exe" } else { "YeetCalls" });
    p.is_file().then_some(p)
}
fn part(name: &str) -> Option<PathBuf> {
    program().map(|p| p.with_file_name("calls").join(name)).filter(|p| p.is_file())
}

fn helper(args: &[&str]) -> Option<Command> {
    let mut c = Command::new(program()?);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    Some(c)
}

/// Run it for one job. Its last line says how that went.
fn once(args: &[&str]) -> Result<Value, String> {
    let o = helper(args).ok_or("this copy of Yeet came without it")?.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    let v: Value = String::from_utf8_lossy(&o.stdout).lines().last().and_then(|l| serde_json::from_str(l).ok()).unwrap_or_default();
    if v["e"] == "failed" || !o.status.success() { Err(v["text"].as_str().unwrap_or("it ended without a word").into()) } else { Ok(v) }
}

/// Windows 11 brought the part that moves a call's sound.
pub fn possible() -> bool {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
        let b: Option<String> = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").and_then(|k| k.get_value("CurrentBuildNumber")).ok();
        b.and_then(|b| b.parse::<u32>().ok()).is_some_and(|b| b >= 22000) && program().is_some()
    }
    #[cfg(not(windows))]
    false
}

/// Give the helper the name Windows wants. `ask`: a person is there to answer the administrator question.
pub fn install(ask: bool, log: &dyn Fn(&str)) -> Result<(), String> {
    let (Some(package), Some(cer), Some(dir)) = (part("YeetCalls.msix"), part("YeetCalls.cer"), program().and_then(|p| p.parent().map(Path::to_path_buf))) else {
        return Err("This copy of Yeet came without the part for call sound".into());
    };
    let add = || once(&["add", &package.to_string_lossy(), &dir.to_string_lossy()]);
    let first = match add() {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    log(&format!("calls: package not taken yet: {first}"));
    if !ask {
        return Err("Switch call sound off and on again to finish updating it".into());
    }
    // The certificate is only good for this one package: its key was thrown away when the package was made.
    if !elevated("certutil.exe", &format!("-f -addstore TrustedPeople \"{}\"", cer.display())) {
        return Err("Windows needs an administrator's yes for this".into());
    }
    add().map(|_| ()).map_err(|e| {
        log(&format!("calls: package refused: {e}"));
        "Windows refused the part for call sound. The log says why".into()
    })
}

pub fn uninstall(log: &dyn Fn(&str)) {
    if let Err(e) = once(&["remove"]) {
        log(&format!("calls: couldn't remove the package: {e}"));
    }
}

/// Runs a program of Windows as administrator and waits for it. True if it went well.
#[cfg(windows)]
fn elevated(what: &str, args: &str) -> bool {
    use windows::{
        core::{HSTRING, PCWSTR},
        Win32::{
            Foundation::CloseHandle,
            System::Threading::{GetExitCodeProcess, WaitForSingleObject},
            UI::{Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW}, WindowsAndMessaging::SW_HIDE},
        },
    };
    // The full path: a program of the same name lying around must not be the one that gets the rights.
    let root = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let (verb, file, args) = (HSTRING::from("runas"), HSTRING::from(format!(r"{root}\System32\{what}")), HSTRING::from(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut i).is_err() || i.hProcess.is_invalid() {
            return false;
        }
        WaitForSingleObject(i.hProcess, 60_000);
        let mut code = 1;
        let _ = GetExitCodeProcess(i.hProcess, &mut code);
        let _ = CloseHandle(i.hProcess);
        code == 0
    }
}
#[cfg(not(windows))]
fn elevated(_: &str, _: &str) -> bool {
    false
}

impl Hands {
    /// Ask for the hands-free role. What becomes of it comes through `on`, a line at a time.
    pub fn start(&self, name: &str, pick: &str, on: impl Fn(Value) + Send + 'static) -> Result<(), String> {
        self.stop();
        let mut c = helper(&["run", name, pick]).ok_or("This copy of Yeet came without the part for call sound")?
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        crate::adopt(&c);
        let (o, i) = (c.stdout.take().unwrap(), c.stdin.take().unwrap());
        let n = self.count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.held.lock().unwrap() = Some((n, c, i));
        std::thread::spawn(move || {
            for l in BufReader::new(o).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&l) {
                    on(v);
                }
            }
            on(json!({"e": "over"}));
        });
        Ok(())
    }
    pub fn say(&self, m: Value) -> bool {
        self.held.lock().unwrap().as_mut().is_some_and(|h| writeln!(h.2, "{m}").and_then(|_| h.2.flush()).is_ok())
    }
    pub fn stop(&self) {
        if let Some((_, mut c, i)) = self.held.lock().unwrap().take() {
            // It gives the role back when nobody talks to it any more.
            drop(i);
            for _ in 0..30 {
                if !matches!(c.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
