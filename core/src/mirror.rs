//! Phone apps in windows of their own on the laptop, through scrcpy and Android's debugging link (adb).
//!
//! Both come with the app, unchanged. This part finds the phone, makes sure it's the paired one,
//! and starts and ends the windows. What goes over the paired link is only where to connect,
//! and the pairing code the person typed on the phone.

use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

/// Our own, so another copy of adb on this laptop isn't disturbed.
const ADB_PORT: u16 = 5038;
/// Where a phone listens in the older way, which also works on its own hotspot.
const OLD_PORT: u16 = 5555;
const PKG: &str = "app.carry.sync";
const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// What stands between the person and a window, so the screen can say what to do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Wireless debugging is off, and we may not switch it on.
    Debugging,
    /// The phone doesn't know this laptop yet.
    Pair,
    /// Plugged in, and the phone is asking whether to trust this laptop.
    Allow,
    /// The phone has no Wi-Fi, and nothing else was set up.
    Wifi,
    /// It should be there, but nothing gets through.
    Reach,
    /// The phone's app didn't answer. It may be an older one.
    Silent,
}
impl Need {
    pub fn key(self) -> &'static str {
        match self {
            Need::Debugging => "debugging",
            Need::Pair => "pair",
            Need::Allow => "allow",
            Need::Wifi => "wifi",
            Need::Reach => "reach",
            Need::Silent => "silent",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// The phone's sound comes out of the laptop.
    pub sound: bool,
    /// A cable or a direct hotspot, so the picture may take more room.
    pub roomy: bool,
}

/// `app`: one app on a screen of its own. None: the phone's own screen.
pub fn scrcpy_args(serial: &str, app: Option<&str>, title: &str, look: Look) -> Vec<String> {
    let mut a: Vec<String> = ["-s", serial, "--turn-screen-off", "--keep-active", "--no-clipboard-autosync", "--shortcut-mod=lalt"].map(Into::into).into();
    a.push(format!("--window-title={title}"));
    a.push(format!("--video-bit-rate={}", if look.roomy { "12M" } else { "4M" }));
    a.push(format!("--max-fps={}", if look.roomy { 60 } else { 30 }));
    if !look.sound {
        a.push("--no-audio".into());
    }
    if let Some(p) = app {
        // Phone shaped to begin with. Dragging the window's edge makes the app's screen follow.
        a.extend(["--new-display=480x960/200".into(), "--flex-display".into(), "--no-vd-system-decorations".into(), "--display-ime-policy=hide".into(), format!("--start-app={p}")]);
    }
    a
}

/// Package names end up on a command line that a phone reads too.
pub fn is_package(s: &str) -> bool {
    s.len() < 200 && s.contains('.') && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

struct Window {
    n: u64,
    /// Empty for the whole screen.
    app: String,
    name: String,
    pid: u32,
    child: Arc<Mutex<Child>>,
    sound: bool,
    ready: bool,
}

type Tell = Box<dyn Fn(Value) -> bool + Send + Sync>;
type Say = Box<dyn Fn(&str) + Send + Sync>;
/// Something changed on the screen. With text: tell the person.
type Changed = Box<dyn Fn(Option<String>) + Send + Sync>;

pub struct Mirror {
    dir: PathBuf,
    server: Mutex<Option<Child>>,
    /// The phone's last word on where its debugging listens.
    heard: Mutex<Option<Value>>,
    came: Condvar,
    looking: Mutex<()>,
    windows: Mutex<Vec<Window>>,
    count: AtomicU64,
    /// Goes up with every window opened, so an old "nobody needs it" is noticed.
    turn: AtomicU64,
    tell: Tell,
    say: Say,
    changed: Changed,
}

/// What to do with every program started here, so none outlives Yeet, even if Yeet crashes.
pub static ADOPT: std::sync::OnceLock<fn(&Child)> = std::sync::OnceLock::new();
fn adopt(c: Child) -> Child {
    if let Some(f) = ADOPT.get() {
        f(&c);
    }
    c
}

fn hidden(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // No console window.
    }
    c
}

/// Run to the end, but not for ever.
fn finish(c: &mut Command, input: Option<&str>, wait: Duration) -> io::Result<(bool, String)> {
    let mut p = hidden(c).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let (Some(t), Some(mut i)) = (input, p.stdin.take()) {
        let _ = i.write_all(t.as_bytes());
    }
    let read = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = vec![];
            let _ = r.map(|mut r| r.read_to_end(&mut s));
            String::from_utf8_lossy(&s).into_owned()
        })
    };
    let (o, e) = (read(p.stdout.take().map(|x| Box::new(x) as _)), read(p.stderr.take().map(|x| Box::new(x) as _)));
    let end = Instant::now() + wait;
    let ok = loop {
        if let Some(s) = p.try_wait()? {
            break s.success();
        }
        if Instant::now() > end {
            let _ = p.kill();
            let _ = p.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time"));
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    Ok((ok, format!("{}{}", o.join().unwrap_or_default(), e.join().unwrap_or_default()).trim().to_string()))
}

impl Mirror {
    /// `dir` holds scrcpy, its server and adb, as they were published.
    pub fn new(dir: PathBuf, tell: Tell, say: Say, changed: Changed) -> Arc<Self> {
        Arc::new(Self {
            dir,
            server: Default::default(),
            heard: Default::default(),
            came: Condvar::new(),
            looking: Default::default(),
            windows: Default::default(),
            count: AtomicU64::new(1),
            turn: AtomicU64::new(0),
            tell,
            say,
            changed,
        })
    }

    pub fn able(&self) -> bool {
        self.dir.join(format!("scrcpy{EXE}")).is_file() && self.dir.join(format!("adb{EXE}")).is_file()
    }

    fn command(&self, what: &str) -> Command {
        let mut c = Command::new(self.dir.join(format!("{what}{EXE}")));
        c.env("ANDROID_ADB_SERVER_PORT", ADB_PORT.to_string()).env("ADB", self.dir.join(format!("adb{EXE}"))).env("ADB_MDNS_AUTO_CONNECT", "0").env_remove("ANDROID_SERIAL").env_remove("ADB_SERVER_SOCKET");
        c
    }

    fn adb(&self, args: &[&str], input: Option<&str>, secs: u64) -> io::Result<String> {
        let (ok, out) = finish(self.command("adb").args(args), input, Duration::from_secs(secs))?;
        if ok { Ok(out) } else { Err(io::Error::other(out)) }
    }

    /// Our own child, not adb's usual leftover in the background: it would keep running after Yeet,
    /// and keep the installer from replacing its file.
    fn serve(&self) -> io::Result<()> {
        let mut s = self.server.lock().unwrap();
        if s.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
            return Ok(());
        }
        let up = || TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], ADB_PORT)), Duration::from_millis(300)).is_ok();
        if up() {
            // Left over from a crash.
            let _ = self.adb(&["kill-server"], None, 5);
            std::thread::sleep(Duration::from_millis(300));
        }
        let c = hidden(self.command("adb").args(["nodaemon", "server"])).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        *s = Some(adopt(c));
        for _ in 0..60 {
            if up() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(io::Error::other("adb didn't start"))
    }

    fn devices(&self) -> Vec<(String, String)> {
        let out = self.adb(&["devices"], None, 8).unwrap_or_default();
        out.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.trim().to_string(), b.trim().to_string())).collect()
    }

    /// Yeet leaves its id in a folder on the phone. Someone else's phone on the same laptop has another one.
    fn is_ours(&self, serial: &str, peer: &str) -> bool {
        let mark = format!("id-{}", &peer[..peer.len().min(16)]);
        self.adb(&["-s", serial, "shell", "ls", &format!("/sdcard/Android/media/{PKG}/cable")], None, 8).is_ok_and(|o| o.split_whitespace().any(|w| w == mark))
    }

    /// Something the phone's app said about debugging.
    pub fn hear(&self, m: &Value) {
        *self.heard.lock().unwrap() = Some(m.clone());
        self.came.notify_all();
    }

    fn ask(&self, wait: Duration) -> Option<Value> {
        *self.heard.lock().unwrap() = None;
        if !(self.tell)(json!({"k": "adb_want"})) {
            return None;
        }
        let g = self.heard.lock().unwrap();
        self.came.wait_timeout_while(g, wait, |h| h.is_none()).unwrap().0.clone()
    }

    /// Find the paired phone: on a cable, or at one of these addresses.
    pub fn reach(&self, peer: &str, at: &[IpAddr]) -> Result<String, Need> {
        let _one = self.looking.lock().unwrap();
        if let Err(e) = self.serve() {
            (self.say)(&format!("windows: {e}"));
            return Err(Need::Reach);
        }
        let mut asks = false;
        for (s, state) in self.devices() {
            let wired = !s.contains(':');
            // One that's reached over an address we no longer care about would be the slow way round.
            if !wired && !at.iter().any(|a| s.starts_with(&format!("{a}:"))) {
                let _ = self.adb(&["disconnect", &s], None, 5);
                continue;
            }
            match state.as_str() {
                "device" if self.is_ours(&s, peer) => {
                    (self.say)(&format!("windows: phone reached {}", if wired { "over the cable" } else { "over the network, still connected" }));
                    return Ok(s);
                }
                "unauthorized" if wired => asks = true,
                "offline" if !wired => {
                    let _ = self.adb(&["disconnect", &s], None, 5);
                }
                _ => {}
            }
        }
        // The older way, only there if the person set it up for the phone's own hotspot.
        for a in at {
            let t = SocketAddr::new(*a, OLD_PORT);
            if TcpStream::connect_timeout(&t, Duration::from_millis(400)).is_ok() {
                if let Ok(s) = self.connect(t, peer) {
                    return Ok(s);
                }
            }
        }
        let Some(m) = self.ask(Duration::from_secs(16)) else {
            return Err(if asks { Need::Allow } else { Need::Silent });
        };
        let Some(port) = m["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0) else {
            (self.say)(&format!("windows: phone says {}", m["why"].as_str().unwrap_or("nothing").chars().take(80).collect::<String>()));
            return Err(if asks { Need::Allow } else if m["why"] == "wifi" { Need::Wifi } else { Need::Debugging });
        };
        let mut open = false;
        // Right after pairing it turns us down for a moment.
        for turn in 0..6 {
            for a in at {
                let t = SocketAddr::new(*a, port);
                if let Err(e) = TcpStream::connect_timeout(&t, Duration::from_secs(2)) {
                    if turn == 5 {
                        (self.say)(&format!("windows: the phone's debugging port doesn't answer: {e}"));
                    }
                    continue;
                }
                open = true;
                if let Ok(s) = self.connect(t, peer) {
                    return Ok(s);
                }
            }
            std::thread::sleep(Duration::from_millis(900));
        }
        // It lets us knock, but not in.
        Err(if open { Need::Pair } else { Need::Reach })
    }

    fn connect(&self, to: SocketAddr, peer: &str) -> io::Result<String> {
        let s = to.to_string();
        // Says "failed to connect" with a zero exit code, so read the words.
        let said = self.adb(&["connect", &s], None, 10)?;
        if !said.contains("connected to") {
            (self.say)(&format!("windows: adb couldn't connect: {}", said.replace(&s, "the phone")));
            return Err(io::Error::other(said));
        }
        for _ in 0..20 {
            match self.devices().into_iter().find(|d| d.0 == s).map(|d| d.1).as_deref() {
                Some("device") => break,
                Some("offline" | "authorizing") => std::thread::sleep(Duration::from_millis(250)),
                _ => break,
            }
        }
        if self.is_ours(&s, peer) {
            (self.say)("windows: phone reached over the network");
            return Ok(s);
        }
        let _ = self.adb(&["disconnect", &s], None, 5);
        Err(io::Error::other("another phone"))
    }

    /// With the port and code from the phone's "Pair device with pairing code" box.
    pub fn pair(&self, at: &[IpAddr], port: u16, code: &str) -> Result<(), String> {
        let _one = self.looking.lock().unwrap();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err("The code has six digits".into());
        }
        self.serve().map_err(|e| e.to_string())?;
        let mut last = String::new();
        for a in at {
            // The code goes in the way a person would type it, so it's in no list of running programs.
            match self.adb(&["pair", &SocketAddr::new(*a, port).to_string()], Some(&format!("{code}\n")), 15) {
                Ok(o) if o.contains("Successfully paired") => {
                    (self.say)("windows: the phone knows this laptop now");
                    return Ok(());
                }
                Ok(o) => last = o,
                Err(e) => last = e.to_string(),
            }
        }
        (self.say)(&format!("windows: pairing failed: {}", last.replace(code, "(code)").lines().last().unwrap_or_default()));
        Err(if last.contains("password") || last.contains("code") { "That code was wrong or too old. Open the box on your phone again for a new one".into() } else { "The laptop couldn't reach the phone to pair. Are both on the same Wi-Fi?".into() })
    }

    /// Let Yeet on the phone switch wireless debugging on for a window and off again after. The person asks for this.
    pub fn let_switch(&self, serial: &str, on: bool) -> Result<(), String> {
        self.adb(&["-s", serial, "shell", "pm", if on { "grant" } else { "revoke" }, PKG, "android.permission.WRITE_SECURE_SETTINGS"], None, 10).map(|_| ()).map_err(|e| {
            (self.say)(&format!("windows: the phone refused the switch: {e}"));
            "Your phone didn't allow that".into()
        })
    }

    /// Android's wireless debugging won't run while the phone is a hotspot itself. The older kind does. It listens on
    /// every network the phone is on until it restarts, though still only for laptops the phone knows.
    pub fn old_way(&self, serial: &str, on: bool) -> Result<(), String> {
        let r = if on {
            self.adb(&["-s", serial, "shell", "settings", "put", "global", "adb_enabled", "1"], None, 8).and_then(|_| self.adb(&["-s", serial, "tcpip", &OLD_PORT.to_string()], None, 10))
        } else {
            self.adb(&["-s", serial, "usb"], None, 10)
        };
        (self.say)(&format!("windows: older kind of debugging {}: {}", if on { "on" } else { "off" }, match &r { Ok(_) => "done".into(), Err(e) => e.to_string() }));
        r.map(|_| ()).map_err(|_| "Your phone didn't allow that".into())
    }

    /// App (empty: the whole screen), its name, and whether its picture is there yet.
    pub fn open_ones(&self) -> Vec<(String, String, bool)> {
        self.windows.lock().unwrap().iter().map(|w| (w.app.clone(), w.name.clone(), w.ready)).collect()
    }
    /// The process of a window that's already there.
    pub fn pid(&self, app: &str) -> Option<u32> {
        self.windows.lock().unwrap().iter().find(|w| w.app == app).map(|w| w.pid)
    }

    pub fn open(self: &Arc<Self>, serial: &str, app: Option<&str>, name: &str, look: Look) -> Result<(), String> {
        if app.is_some_and(|a| !is_package(a)) {
            return Err("That isn't an app".into());
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        // A phone hands its sound to one listener. The first window has it for all of them.
        let sound = look.sound && !self.windows.lock().unwrap().iter().any(|w| w.sound);
        let args = scrcpy_args(serial, app, &name, Look { sound, ..look });
        let mut c = self.command("scrcpy");
        c.args(&args).current_dir(&self.dir).env("SCRCPY_ICON_DIR", &self.dir);
        let mut p = hidden(&mut c).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| {
            (self.say)(&format!("windows: scrcpy didn't start: {e}"));
            "The window couldn't start".to_string()
        }).map(adopt)?;
        let n = self.count.fetch_add(1, Relaxed);
        self.turn.fetch_add(1, Relaxed);
        let pipes: Vec<Box<dyn Read + Send>> = vec![Box::new(p.stdout.take().unwrap()), Box::new(p.stderr.take().unwrap())];
        let pid = p.id();
        let child = Arc::new(Mutex::new(p));
        self.windows.lock().unwrap().push(Window { n, app: app.unwrap_or_default().into(), name: name.clone(), pid, child: child.clone(), sound, ready: false });
        let what = if app.is_some() { "an app" } else { "the whole screen" };
        (self.say)(&format!("windows: opening {what}, {}", if look.roomy { "fast way" } else { "shared network" }));
        (self.changed)(None);

        // What it says goes to the log, without app names: those are the person's business.
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        for r in pipes {
            let (me, tail, app) = (self.clone(), tail.clone(), app.map(String::from));
            std::thread::spawn(move || {
                for l in BufReader::new(r).lines().map_while(Result::ok) {
                    let l = l.trim().to_string();
                    if l.contains("ideo decoding") || l.contains("ardware decoding") {
                        me.ready(n);
                    }
                    let mut t = tail.lock().unwrap();
                    if t.len() < 60 {
                        t.push(app.as_ref().map_or(l.clone(), |a| l.replace(a.as_str(), "(app)")));
                    }
                }
            });
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let began = Instant::now();
            let code = loop {
                match child.lock().unwrap().try_wait() {
                    Ok(Some(s)) => break s.code(),
                    Err(_) => break None,
                    Ok(None) => {}
                }
                // Some versions of its messages may change. A window that's still there after a while is there.
                if began.elapsed() > Duration::from_secs(8) {
                    me.ready(n);
                }
                std::thread::sleep(Duration::from_millis(200));
            };
            std::thread::sleep(Duration::from_millis(100));
            let was = {
                let mut w = me.windows.lock().unwrap();
                let i = w.iter().position(|w| w.n == n);
                i.map(|i| w.remove(i))
            };
            let bad: Vec<String> = tail.lock().unwrap().iter().filter(|l| l.contains("ERROR") || l.contains("WARN") || l.contains("xception")).take(6).cloned().collect();
            (me.say)(&format!("windows: {what} closed after {} s, code {code:?}{}{}", began.elapsed().as_secs(), if bad.is_empty() { "" } else { ": " }, bad.join(" | ")));
            // Taken off the list first when the person closed it from here.
            let why = match code {
                Some(0) | None => None,
                Some(2) => Some(format!("{name} closed because the connection to your phone was lost")),
                Some(_) if was.is_some() => Some(format!("{name} couldn't open. The log in Settings says why")),
                Some(_) => None,
            };
            (me.changed)(why);
            me.rest();
        });
        Ok(())
    }

    fn ready(&self, n: u64) {
        let new = self.windows.lock().unwrap().iter_mut().find(|w| w.n == n && !w.ready).map(|w| w.ready = true).is_some();
        if new {
            (self.changed)(None);
        }
    }

    /// Nobody needs debugging any more. Wait a little, people open the next app right after closing one.
    fn rest(self: &Arc<Self>) {
        let (me, turn) = (self.clone(), self.turn.load(Relaxed));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(20));
            if me.turn.load(Relaxed) != turn || !me.windows.lock().unwrap().is_empty() {
                return;
            }
            let Ok(_one) = me.looking.try_lock() else { return };
            for (s, _) in me.devices() {
                if s.contains(':') {
                    let _ = me.adb(&["disconnect", &s], None, 5);
                }
            }
            (me.tell)(json!({"k": "adb_done"}));
        });
    }

    pub fn close(&self, app: &str) {
        let c = {
            let mut w = self.windows.lock().unwrap();
            let i = w.iter().position(|w| w.app == app);
            i.map(|i| w.remove(i).child)
        };
        if let Some(c) = c {
            let _ = c.lock().unwrap().kill();
        }
        (self.changed)(None);
    }

    /// Yeet is going away: leave nothing running, and debugging off if we switched it on.
    pub fn end(&self) {
        let all: Vec<_> = self.windows.lock().unwrap().drain(..).collect();
        for w in &all {
            let _ = w.child.lock().unwrap().kill();
        }
        let s = self.server.lock().unwrap().take();
        if let Some(mut c) = s {
            (self.tell)(json!({"k": "adb_done"}));
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_package_names_reach_the_command_line() {
        assert!(is_package("com.whatsapp") && is_package("com.sec.android.app.camera_2"));
        for bad in ["", "whatsapp", "com.x;reboot", "com.x y", "+com.x", "?com.x", "com.x\n", "--x.y", ".x"] {
            assert!(!is_package(bad), "{bad:?}");
        }
    }

    #[test]
    fn an_app_gets_its_own_screen_and_the_phone_goes_dark() {
        let l = Look { sound: false, roomy: false };
        let a = scrcpy_args("1.2.3.4:5", Some("com.x"), "X", l);
        assert!(a.contains(&"--start-app=com.x".into()) && a.iter().any(|x| x.starts_with("--new-display=")));
        assert!(a.contains(&"--turn-screen-off".into()) && a.contains(&"--no-audio".into()));
        let b = scrcpy_args("1.2.3.4:5", None, "Phone", Look { sound: true, ..l });
        assert!(!b.iter().any(|x| x.contains("display=") || x == "--no-audio"));
    }
}
