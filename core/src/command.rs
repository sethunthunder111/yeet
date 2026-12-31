//! One JSON doorway into the engine, used by Android and by the test tool.

use crate::{engine::Engine, transfer::Source};
use serde_json::{json, Value};
use std::io;

pub fn run(e: &Engine, cmd: &Value, blob: Vec<u8>) -> io::Result<Value> {
    let s = |k: &str| cmd[k].as_str().unwrap_or_default().to_string();
    match cmd["do"].as_str().unwrap_or_default() {
        "status" => {
            let p: Vec<_> = e.peers().into_iter().map(|(id, name, on)| json!({"id": id, "name": name, "online": on})).collect();
            Ok(json!({"id": e.id(), "port": e.port(), "peers": p}))
        }
        "open_pairing" => Ok({ e.open_pairing(); Value::Null }),
        "close_pairing" => Ok({ e.close_pairing(); Value::Null }),
        "join_uri" => e.join_uri(&s("uri")).map(|_| Value::Null),
        "join_code" => {
            let h = cmd["hints"].as_array().into_iter().flatten().filter_map(|x| x.as_str()?.parse().ok()).collect();
            e.join_code(&s("code"), h).map(|_| Value::Null)
        }
        "unpair" => Ok({ e.unpair(&s("id")); Value::Null }),
        "nudge" => Ok({ e.nudge(); Value::Null }),
        "name" => Ok({ e.set_name(&s("name")); Value::Null }),
        "app" => Ok(json!(e.send_app(cmd["to"].as_str(), cmd["body"].clone(), blob))),
        "next" => Ok({ e.send_next(&s("id")); Value::Null }),
        "fast" => {
            match cmd["addr"].as_str() {
                Some(a) => e.set_fast(&s("id"), Some(a.parse().map_err(io::Error::other)?)),
                None if cmd["on"] == true => e.set_fast(&s("id"), None),
                None => e.clear_fast(&s("id")),
            }
            Ok(Value::Null)
        }
        "cable" => {
            let f = crate::cable::Folder::open(s("dir").into())?;
            e.set_cable(&s("id"), std::sync::Arc::new(f));
            Ok(Value::Null)
        }
        "live_open" => Ok({ e.open_live(&s("id")); Value::Null }),
        "live_close" => Ok({ e.close_live(&s("id")); Value::Null }),
        "live" => Ok(json!(e.send_live(&s("id"), cmd["body"].clone(), blob))),
        "stop" => Ok({ e.stop_transfer(&s("id")); Value::Null }),
        "send" => {
            let mut v = Vec::new();
            for f in cmd["files"].as_array().into_iter().flatten() {
                #[cfg(unix)]
                if let Some(fd) = f["fd"].as_i64() {
                    use std::os::fd::FromRawFd;
                    // SAFETY: the caller detached this descriptor and hands it over for good.
                    let file = unsafe { std::fs::File::from_raw_fd(fd as i32) };
                    v.push(Source::Open { file, name: f["name"].as_str().unwrap_or("file").into() });
                    continue;
                }
                if let Some(p) = f["path"].as_str() {
                    v.push(Source::Path(p.into()));
                }
            }
            let to = match cmd["to"].as_str() {
                Some(t) => t.to_string(),
                None => {
                    let mut p = e.peers();
                    p.sort_by_key(|x| !x.2);
                    p.first().map(|x| x.0.clone()).ok_or_else(|| io::Error::other("no paired device"))?
                }
            };
            Ok(json!(e.send_files(&to, v, cmd["tag"].as_str().unwrap_or("files"))))
        }
        x => Err(io::Error::other(format!("unknown command {x}"))),
    }
}
