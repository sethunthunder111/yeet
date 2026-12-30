//! Pairing with a six digit code.
//!
//! SPAKE2 turns the short code into a strong key without ever sending the
//! code. Both certificate ids are mixed in, so someone sitting in the middle
//! (who has to show a different certificate) ends up with a different key.
//! A wrong guess costs a try, and a code only gets a few tries. That holds for
//! both sides: whoever gets a proof first can test one guess against it.

use crate::{
    identity::DeviceId,
    proto::{self, hex, unhex, Msg},
    tls::Stream,
};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::{io, time::Duration};

const STEP: Duration = Duration::from_secs(10);

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why.to_string())
}

fn proof(key: &[u8], who: &str, joiner: &str, host: &str) -> blake3::Hash {
    let k = blake3::derive_key("yeet 2026 pairing proof", key);
    let mut h = blake3::Hasher::new_keyed(&k);
    for s in [who, joiner, host] {
        h.update(&(s.len() as u32).to_be_bytes());
        h.update(s.as_bytes());
    }
    h.finalize()
}

/// Hash comparison in blake3 is constant time.
fn same(h: blake3::Hash, hex: &str) -> bool {
    blake3::Hash::from_hex(hex).is_ok_and(|x| x == h)
}

async fn get(s: &mut Stream) -> io::Result<Msg> {
    let f = tokio::time::timeout(STEP, proto::read(s, true)).await??;
    match f.msg {
        Msg::PairNo { why } => Err(bad(&why)),
        m => Ok(m),
    }
}

async fn put(s: &mut Stream, m: Msg) -> io::Result<()> {
    tokio::time::timeout(STEP, proto::write(s, &m.into())).await?
}

fn tidy(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    if n.trim().is_empty() { "Device".into() } else { n.trim().into() }
}

/// The device that scanned or typed the code. Returns the other one's name.
/// `may_check` is called before our proof goes out, since that proof lets the
/// other side test one guess at the code.
pub async fn join(s: &mut Stream, code: &str, may_check: impl FnOnce() -> bool, me: &DeviceId, host: &DeviceId, name: &str) -> io::Result<String> {
    let (st, out) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code.as_bytes()),
        &Identity::new(me.as_bytes()),
        &Identity::new(host.as_bytes()),
    );
    put(s, Msg::PairA { name: name.into(), pake: hex(&out) }).await?;
    let Msg::PairB { pake } = get(s).await? else { return Err(bad("unexpected answer")) };
    let key = st.finish(&unhex(&pake).ok_or_else(|| bad("bad answer"))?).map_err(|_| bad("bad answer"))?;
    if !may_check() {
        return Err(bad("too many tries. Check the code and type it again"));
    }
    put(s, Msg::PairProofA { proof: proof(&key, "joiner", me, host).to_hex().to_string() }).await?;
    match get(s).await? {
        Msg::PairProofB { proof: p, name } if same(proof(&key, "host", me, host), &p) => Ok(tidy(&name)),
        _ => Err(bad("wrong code")),
    }
}

/// The device showing the code. `take_try` is called before anything is
/// answered and says whether the code still has tries left.
pub async fn host(
    s: &mut Stream,
    take_try: impl FnOnce() -> Option<String>,
    me: &DeviceId,
    joiner: &DeviceId,
    name: &str,
    accept: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<String> {
    let Msg::PairA { name: their, pake } = get(s).await? else { return Err(bad("unexpected message")) };
    let Some(code) = take_try() else {
        let _ = put(s, Msg::PairNo { why: "that code has expired".into() }).await;
        return Err(bad("that code has expired"));
    };
    let (st, out) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &Identity::new(joiner.as_bytes()),
        &Identity::new(me.as_bytes()),
    );
    let key = st.finish(&unhex(&pake).ok_or_else(|| bad("bad message"))?).map_err(|_| bad("bad message"))?;
    put(s, Msg::PairB { pake: hex(&out) }).await?;
    let Msg::PairProofA { proof: p } = get(s).await? else { return Err(bad("unexpected message")) };
    if !same(proof(&key, "joiner", joiner, me), &p) {
        let _ = put(s, Msg::PairNo { why: "wrong code".into() }).await;
        return Err(bad("wrong code"));
    }
    let their = tidy(&their);
    accept(&their)?;
    put(s, Msg::PairProofB { proof: proof(&key, "host", joiner, me).to_hex().to_string(), name: name.into() }).await?;
    Ok(their)
}
