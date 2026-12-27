//! The laptop's own 5 GHz hotspot, on only while big files move. The laptop stays on its network.

/// Name and password for the phone. Made fresh each time, sent over the encrypted link.
pub struct Spot {
    pub ssid: String,
    pub pass: String,
    #[cfg(windows)]
    before: Option<(String, String, windows::Networking::NetworkOperators::TetheringWiFiBand)>,
}

fn word(n: usize) -> String {
    let mut h = blake3::Hasher::new();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    h.update(&t.to_le_bytes());
    // The standard library seeds this from the system's random source.
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..4 {
        h.update(&std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes());
    }
    h.finalize().to_hex()[..n].to_string()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::{
        core::HSTRING,
        Networking::{Connectivity::{NetworkConnectivityLevel, NetworkInformation}, NetworkOperators::*},
    };

    fn manager() -> Result<NetworkOperatorTetheringManager, String> {
        let p = NetworkInformation::GetInternetConnectionProfile().map_err(|_| "the laptop has no internet connection to keep".to_string())?;
        NetworkOperatorTetheringManager::CreateFromConnectionProfile(&p).map_err(|e| format!("this laptop can't make a hotspot ({})", e.message()))
    }

    pub fn start() -> Result<Spot, String> {
        let m = manager()?;
        let w = |e: windows::core::Error| format!("Windows refused: {}", e.message());
        if m.TetheringOperationalState().map_err(w)? != TetheringOperationalState::Off {
            // It's his own hotspot. Leave it alone.
            return Err("the laptop's hotspot is already in use".into());
        }
        let c = m.GetCurrentAccessPointConfiguration().map_err(w)?;
        let before = (|| Ok::<_, windows::core::Error>((c.Ssid()?.to_string(), c.Passphrase()?.to_string(), c.Band()?)))().ok();
        if !c.IsBandSupported(TetheringWiFiBand::FiveGigahertz).unwrap_or(false) {
            return Err("5 GHz isn't possible right now".into());
        }
        let s = Spot { ssid: format!("DIRECT-yt-Yeet-{}", word(4)), pass: word(16), before };
        c.SetSsid(&HSTRING::from(&s.ssid)).map_err(w)?;
        c.SetPassphrase(&HSTRING::from(&s.pass)).map_err(w)?;
        c.SetBand(TetheringWiFiBand::FiveGigahertz).map_err(w)?;
        m.ConfigureAccessPointAsync(&c).and_then(|a| a.get()).map_err(w)?;
        let r = m.StartTetheringAsync().and_then(|a| a.get()).map_err(w);
        match r.and_then(|r| r.Status().map_err(w)) {
            Ok(TetheringOperationStatus::Success) => Ok(s),
            Ok(x) => {
                stop(&s);
                Err(format!("Windows couldn't start the hotspot (code {})", x.0))
            }
            Err(e) => {
                stop(&s);
                Err(e)
            }
        }
    }

    pub fn online() -> bool {
        NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.GetNetworkConnectivityLevel()).is_ok_and(|l| l == NetworkConnectivityLevel::InternetAccess)
    }

    pub fn tidy() {
        let Ok(m) = manager() else { return };
        let ours = m.GetCurrentAccessPointConfiguration().and_then(|c| c.Ssid()).is_ok_and(|n| n.to_string().starts_with("DIRECT-yt-Yeet-"));
        if ours {
            let _ = m.StopTetheringAsync().and_then(|a| a.get());
        }
    }

    /// Off again, with the owner's own hotspot name and password back in place.
    pub fn stop(s: &Spot) {
        let Ok(m) = manager() else { return };
        let _ = m.StopTetheringAsync().and_then(|a| a.get());
        if let (Some((n, p, b)), Ok(c)) = (&s.before, m.GetCurrentAccessPointConfiguration()) {
            let _ = c.SetSsid(&HSTRING::from(n));
            let _ = c.SetPassphrase(&HSTRING::from(p));
            let _ = c.SetBand(*b);
            let _ = m.ConfigureAccessPointAsync(&c).and_then(|a| a.get());
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn start() -> Result<Spot, String> {
        let _ = Spot { ssid: word(4), pass: word(16) };
        Err("only on Windows".into())
    }
    pub fn stop(_: &Spot) {}
    pub fn online() -> bool {
        true
    }
    pub fn tidy() {}
}

pub use imp::{online, start, stop, tidy};
