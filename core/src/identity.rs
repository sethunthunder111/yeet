//! Who this device is, and which devices it trusts.
//!
//! Every device has one self-signed certificate made on first run. Its BLAKE3
//! hash is the device id. Two devices trust each other only after pairing,
//! and from then on each side only talks to that exact certificate.

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path, path::PathBuf, sync::Mutex};

pub type DeviceId = String;

pub fn id_of(cert: &[u8]) -> DeviceId {
    blake3::hash(cert).to_hex().to_string()
}

pub struct Identity {
    pub id: DeviceId,
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> io::Result<Self> {
        let (cp, kp) = (dir.join("device.crt"), dir.join("device.key"));
        if let (Ok(cert), Ok(key)) = (fs::read(&cp), fs::read(&kp)) {
            if !cert.is_empty() && !key.is_empty() {
                return Ok(Self { id: id_of(&cert), cert: cert.into(), key });
            }
        }
        let made = rcgen::generate_simple_self_signed(vec!["device".to_string()]).map_err(io::Error::other)?;
        let cert = made.cert.der().to_vec();
        let key = made.signing_key.serialize_der();
        write_private(&kp, &key)?;
        write_private(&cp, &cert)?;
        Ok(Self { id: id_of(&cert), cert: cert.into(), key })
    }

    pub fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }
}

/// Write through a temp file so a crash never leaves half a file behind.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Peer {
    pub name: String,
    #[serde(default)]
    pub addrs: Vec<String>,
}

pub struct Peers {
    path: PathBuf,
    map: Mutex<BTreeMap<DeviceId, Peer>>,
}

impl Peers {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join("peers.json");
        let map = match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Self { path, map: Mutex::new(map) })
    }
    pub fn get(&self, id: &str) -> Option<Peer> {
        self.map.lock().unwrap().get(id).cloned()
    }
    pub fn trusted(&self, id: &str) -> bool {
        self.map.lock().unwrap().contains_key(id)
    }
    pub fn all(&self) -> Vec<(DeviceId, Peer)> {
        self.map.lock().unwrap().iter().map(|(a, b)| (a.clone(), b.clone())).collect()
    }
    fn save(&self, m: &BTreeMap<DeviceId, Peer>) -> io::Result<()> {
        write_private(&self.path, &serde_json::to_vec_pretty(m)?)
    }
    pub fn add(&self, id: &str, name: &str, addrs: Vec<String>) -> io::Result<()> {
        let mut m = self.map.lock().unwrap();
        m.insert(id.into(), Peer { name: name.into(), addrs });
        self.save(&m)
    }
    pub fn remove(&self, id: &str) -> bool {
        let mut m = self.map.lock().unwrap();
        let had = m.remove(id).is_some();
        if had {
            let _ = self.save(&m);
        }
        had
    }
    /// Remember where a trusted device was last seen, newest first.
    pub fn seen(&self, id: &str, name: Option<&str>, addr: Option<String>) {
        let mut m = self.map.lock().unwrap();
        let Some(p) = m.get_mut(id) else { return };
        let before = (p.name.clone(), p.addrs.clone());
        if let Some(n) = name {
            p.name = n.into();
        }
        if let Some(a) = addr {
            p.addrs.retain(|x| *x != a);
            p.addrs.insert(0, a);
            p.addrs.truncate(6);
        }
        if before != (p.name.clone(), p.addrs.clone()) {
            let _ = self.save(&m);
        }
    }
}
