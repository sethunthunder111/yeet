//! A headless Yeet for tests: JSON commands on stdin, JSON events on stdout.
//! yeet-cli <data dir> <out dir> <name> <desktop|phone> <port>

use std::{
    io::{self, BufRead},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc,
    },
};
use yeet_core::{cable::{Long, Shelf}, command, proto::Role, Config, Engine, Event};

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
    let e = Engine::start(cfg, Arc::new(|e: Event, blob: Vec<u8>| {
        let mut j = serde_json::to_value(&e).unwrap();
        if !blob.is_empty() {
            j["blob_len"] = blob.len().into();
            j["blob_hash"] = blake3::hash(&blob).to_hex().to_string().into();
        }
        println!("{j}");
    }))
    .expect("start");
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
            _ => {}
        }
        let r = command::run(&e, &c, blob);
        println!("{}", match r { Ok(v) => serde_json::json!({"ok": v}), Err(x) => serde_json::json!({"err": x.to_string()}) });
    }
    e.shutdown();
}
