//! The Android side of the doorway: Kotlin calls `Core.run`, Rust calls `Core.onEvent`.

use jni::{
    objects::{GlobalRef, JByteArray, JClass, JObject, JString, JValue},
    sys::jstring,
    JNIEnv, JavaVM,
};
use serde_json::{json, Value};
use std::{
    io,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex},
};
use yeet_core::{command, Config, Engine, Event, Role};

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

fn emit(vm: &JavaVM, target: &GlobalRef, e: &Event, blob: &[u8]) {
    let Ok(mut env) = vm.attach_current_thread_as_daemon() else { return };
    // These threads never return to Java, so local references must be freed here.
    let r = env.with_local_frame(8, |env| -> jni::errors::Result<()> {
        let s = env.new_string(serde_json::to_string(e).unwrap_or_default())?;
        let b = if blob.is_empty() { JObject::null() } else { env.byte_array_from_slice(blob)?.into() };
        env.call_method(target, "onEvent", "(Ljava/lang/String;[B)V", &[JValue::Object(&s), JValue::Object(&b)])?;
        Ok(())
    });
    if r.is_err() {
        let _ = env.exception_clear();
    }
}

fn run(env: &mut JNIEnv, cmd: &JString, blob: &JByteArray, target: &JObject) -> io::Result<Value> {
    let s: String = env.get_string(cmd).map_err(io::Error::other)?.into();
    let c: Value = serde_json::from_str(&s)?;
    let mut g = ENGINE.lock().unwrap_or_else(|p| p.into_inner());
    if c["do"] == "start" {
        if g.is_some() {
            return Ok(json!("running"));
        }
        let vm = env.get_java_vm().map_err(io::Error::other)?;
        let t = env.new_global_ref(target).map_err(io::Error::other)?;
        let f = |k: &str| c[k].as_str().unwrap_or_default().to_string();
        let cfg = Config { data_dir: f("data").into(), out_dir: f("out").into(), name: f("name"), role: Role::Phone, port: 0 };
        *g = Some(Engine::start(cfg, Arc::new(move |e, b| emit(&vm, &t, &e, &b)))?);
        return Ok(json!("started"));
    }
    if c["do"] == "shutdown" {
        let e = g.take();
        drop(g);
        if let Some(e) = e {
            e.shutdown();
        }
        return Ok(Value::Null);
    }
    let bytes = if blob.is_null() { vec![] } else { env.convert_byte_array(blob).map_err(io::Error::other)? };
    let e = g.as_ref().ok_or_else(|| io::Error::other("not running"))?;
    command::run(e, &c, bytes)
}

#[no_mangle]
pub extern "system" fn Java_app_carry_sync_Core_run<'a>(
    mut env: JNIEnv<'a>,
    _c: JClass<'a>,
    cmd: JString<'a>,
    blob: JByteArray<'a>,
    target: JObject<'a>,
) -> jstring {
    let r = catch_unwind(AssertUnwindSafe(|| run(&mut env, &cmd, &blob, &target)));
    let v = match r {
        Ok(Ok(v)) => json!({ "ok": v }),
        Ok(Err(e)) => json!({ "err": e.to_string() }),
        Err(_) => json!({ "err": "internal error" }),
    };
    env.new_string(v.to_string()).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
