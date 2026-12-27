//! The laptop's own 5 GHz hotspot, on only while big files move. The laptop stays on its network.

/// Name and password for the phone. Made fresh each time, sent over the encrypted link.
pub struct Spot {
    pub ssid: String,
    pub pass: String,
    /// 5 GHz, or whatever the card can do.
    pub five: bool,
    /// Why it isn't 5 GHz.
    pub note: Option<String>,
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
        let five = c.IsBandSupported(TetheringWiFiBand::FiveGigahertz).unwrap_or(false);
        let mut s = Spot { ssid: format!("DIRECT-yt-Yeet-{}", word(4)), pass: word(16), five, note: None, before };
        if five {
            match go(&m, &s) {
                Ok(()) => return Ok(s),
                Err(e) => s.note = Some(format!("5 GHz didn't start: {e}")),
            }
        } else {
            s.note = Some("this laptop can't make a 5 GHz one while its own Wi-Fi is as it is now".into());
        }
        // Skipping the router helps on any band. If it turns out slower, the files go back.
        s.five = false;
        go(&m, &s).map(|()| ()).map_err(|e| {
            stop(&s);
            format!("{e}. {}", s.note.clone().unwrap_or_default())
        })?;
        Ok(s)
    }

    fn go(m: &NetworkOperatorTetheringManager, s: &Spot) -> Result<(), String> {
        let w = |e: windows::core::Error| format!("Windows refused: {}", e.message());
        let c = m.GetCurrentAccessPointConfiguration().map_err(w)?;
        c.SetSsid(&HSTRING::from(&s.ssid)).map_err(w)?;
        c.SetPassphrase(&HSTRING::from(&s.pass)).map_err(w)?;
        c.SetBand(if s.five { TetheringWiFiBand::FiveGigahertz } else { TetheringWiFiBand::Auto }).map_err(w)?;
        m.ConfigureAccessPointAsync(&c).and_then(|a| a.get()).map_err(w)?;
        let r = m.StartTetheringAsync().and_then(|a| a.get()).map_err(w)?;
        match r.Status().map_err(w)? {
            TetheringOperationStatus::Success => Ok(()),
            x => Err(match x {
                TetheringOperationStatus::WiFiDeviceOff => "the laptop's Wi-Fi is off".into(),
                TetheringOperationStatus::OperationInProgress => "Windows is still busy with the last one".into(),
                TetheringOperationStatus::RadioRestriction => "another use of the Wi-Fi card is in the way".into(),
                TetheringOperationStatus::BandInterference => "the band is in use by something else".into(),
                x => format!("Windows said no (code {})", x.0),
            }),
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
        let _ = Spot { ssid: word(4), pass: word(16), five: false, note: None };
        Err("only on Windows".into())
    }
    pub fn stop(_: &Spot) {}
    pub fn online() -> bool {
        true
    }
    pub fn tidy() {}
}

pub use imp::{online, start, stop, tidy};
