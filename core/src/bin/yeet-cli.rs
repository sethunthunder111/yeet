//! A headless Yeet for tests: JSON commands on stdin, JSON events on stdout.
//! yeet-cli <data dir> <out dir> <name> <desktop|phone> <port>

use std::{io::BufRead, sync::Arc};
use yeet_core::{command, proto::Role, Config, Engine, Event};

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
        let r = command::run(&e, &c, blob);
        println!("{}", match r { Ok(v) => serde_json::json!({"ok": v}), Err(x) => serde_json::json!({"err": x.to_string()}) });
    }
    e.shutdown();
}
