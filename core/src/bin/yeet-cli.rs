//! A headless Yeet for tests: JSON commands on stdin, JSON events on stdout.
//! yeet-cli <data dir> <out dir> <name> <desktop|phone> <port>

use std::{
    io::{self, BufRead},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, OnceLock,
    },
};
use yeet_core::{cable::{Long, Shelf}, command, mirror::{Look, Mirror}, proto::Role, Config, Engine, Event};

/// Stands in for Windows' own access to a phone: reaches the folder with adb, as another user than the app.
struct Adb(String);
static CUT: AtomicBool = AtomicBool::new(false);
static SHORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Adb {
    fn run(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        if CUT.load(Relaxed) {
            return Err(io::Error::other("unplugged"));
        }
        let o = std::process::Command::new("adb").args(args).output()?;
        if o.status.success() { Ok(o.stdout) } else { Err(io::Error::other(String::from_utf8_lossy(&o.stderr).into_owned())) }
    }
}
impl Shelf for Adb {
    fn put(&self, name: &str, data: &[u8]) -> io::Result<()> {
        let t = std::env::temp_dir().join(name);
        std::fs::write(&t, data)?;
        let r = self.run(&["push", t.to_str().unwrap(), &format!("{}/{name}", self.0)]);
        let _ = std::fs::remove_file(&t);
        println!("{}", serde_json::json!({"e": "pack", "put": true, "ok": r.is_ok()}));
        r.map(|_| ())
    }
    fn begin(&self, name: &str, _: u64) -> Option<io::Result<Box<dyn Long>>> {
        if SHORT.load(Relaxed) {
            return None;
        }
        println!("{}", serde_json::json!({"e": "pack", "put": true, "long": true, "ok": true}));
        let c = std::process::Command::new("adb").args(["exec-in", &format!("cat > {}/{name}", self.0)]).stdin(std::process::Stdio::piped()).spawn();
        Some(c.map(|c| Box::new(Push(c)) as Box<dyn Long>))
    }
    fn get(&self, name: &str) -> io::Result<Vec<u8>> {
        let r = self.run(&["exec-out", "cat", &format!("{}/{name}", self.0)]);
        println!("{}", serde_json::json!({"e": "pack", "put": false, "ok": r.is_ok()}));
        r
    }
}

struct Push(std::process::Child);
impl Long for Push {
    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if CUT.load(Relaxed) {
            return Err(io::Error::other("unplugged"));
        }
        io::Write::write_all(self.0.stdin.as_mut().unwrap(), data)
    }
    fn end(mut self: Box<Self>) -> io::Result<()> {
        drop(self.0.stdin.take());
        self.0.wait().map(|_| ())
    }
}
impl Drop for Push {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cfg = Config {
        data_dir: a[1].clone().into(),
        out_dir: a[2].clone().into(),
        name: a[3].clone(),
        role: if a[4] == "phone" { Role::Phone } else { Role::Desktop },
        port: a[5].parse().unwrap(),
    };
    let mirror: Arc<OnceLock<Arc<Mirror>>> = Default::default();
    let listen = mirror.clone();
    let itself: Arc<OnceLock<Arc<Engine>>> = Default::default();
    let me = itself.clone();
    let e = Arc::new(Engine::start(cfg, Arc::new(move |e: Event, blob: Vec<u8>| {
        // What the laptop's window does with a picture: say it's here. The pictures go into a file to look at later.
        if let Event::Live { id, body } = &e {
            if body["k"] == "pic" {
                if let Some(e) = me.get() {
                    e.send_live(id, serde_json::json!({"k": "seen", "n": body["n"]}), vec![]);
                }
                if let Some(p) = std::env::var_os("YEET_PICTURES") {
                    use std::io::Write;
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(p).and_then(|mut f| f.write_all(&blob));
                }
            }
        }
        if let (Event::App { body, .. }, Some(m)) = (&e, listen.get()) {
            if body["k"] == "adb" {
                m.hear(body);
            }
        }
        let mut j = serde_json::to_value(&e).unwrap();
        if !blob.is_empty() {
            j["blob_len"] = blob.len().into();
            j["blob_hash"] = blake3::hash(&blob).to_hex().to_string().into();
        }
        println!("{j}");
    }))
    .expect("start"));
    let _ = itself.set(e.clone());
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        if l.trim() == "quit" {
            break;
        }
        let Ok(mut c) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
        let blob = c["blob_path"].as_str().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
        c.as_object_mut().map(|o| o.remove("blob_path"));
        match c["do"].as_str() {
            Some("cable_adb") => {
                CUT.store(false, Relaxed);
                SHORT.store(c["short"] == true, Relaxed);
                e.set_cable(c["id"].as_str().unwrap(), Arc::new(Adb(c["dir"].as_str().unwrap().into())));
                continue;
            }
            Some("cable_cut") => {
                CUT.store(true, Relaxed);
                continue;
            }
            // The laptop's side of app windows, with the real tools: the same code the Windows app runs.
            Some("mirror") => {
                let m = mirror.get_or_init(|| {
                    let out = |j: serde_json::Value| println!("{j}");
                    let e = e.clone();
                    Mirror::new(
                        std::env::var_os("YEET_SCRCPY").expect("YEET_SCRCPY").into(),
                        Box::new(move |b| e.send_app(None, b, vec![])),
                        Box::new(move |l| out(serde_json::json!({"e": "said", "text": l}))),
                        Box::new(move |w| out(serde_json::json!({"e": "windows", "why": w}))),
                    )
                }).clone();
                let e = e.clone();
                std::thread::spawn(move || {
                    let (id, s) = (c["id"].as_str().unwrap_or_default(), |k: &str| c[k].as_str().unwrap_or_default().to_string());
                    let at: Vec<_> = e.address(id).into_iter().collect();
                    let r = match s("act").as_str() {
                        "reach" => m.reach(id, &at).map_err(|n| n.key().to_string()),
                        "pair" => m.pair(&at, c["port"].as_u64().unwrap() as u16, &s("code")).map(|_| "paired".into()),
                        "open" => m.reach(id, &at).map_err(|n| n.key().to_string()).and_then(|p| {
                            m.open(&p, c["app"].as_str(), &s("name"), Look { sound: c["sound"] == true, roomy: true }).map(|_| p)
                        }),
                        "close" => Ok({ m.close(&s("app")); "closed".into() }),
                        "switch" => m.reach(id, &at).map_err(|n| n.key().to_string()).and_then(|p| m.let_switch(&p, c["on"] == true)).map(|_| "ok".into()),
                        "old" => m.reach(id, &at).map_err(|n| n.key().to_string()).and_then(|p| m.old_way(&p, c["on"] == true)).map(|_| "ok".into()),
                        "end" => Ok({ m.end(); "ended".into() }),
                        _ => Err("?".into()),
                    };
                    println!("{}", serde_json::json!({"e": "mirror", "act": s("act"), "ok": r.is_ok(), "said": r.unwrap_or_else(|x| x), "open": m.open_ones()}));
                });
                continue;
            }
            _ => {}
        }
        let r = command::run(&e, &c, blob);
        println!("{}", match r { Ok(v) => serde_json::json!({"ok": v}), Err(x) => serde_json::json!({"err": x.to_string()}) });
    }
    if let Some(m) = mirror.get() {
        m.end();
    }
    // Its threads may still hold on to the engine for a moment. The system cleans up after a test tool.
    if let Some(e) = Arc::into_inner(e) {
        e.shutdown();
    }
    std::process::exit(0);
}
