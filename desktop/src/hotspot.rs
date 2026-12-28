//! The laptop's own hotspot, on only while files move. The laptop stays on its network.
//!
//! Two ways to make one. Android joins next to its normal Wi-Fi only what announces itself as
//! Wi-Fi Direct, and silently passes over anything else. `Way::Direct` makes such a group. It can't choose the
//! band. `Way::Mobile` is Windows' Mobile Hotspot, which can.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    Direct,
    Mobile,
}
impl Way {
    pub fn name(self) -> &'static str {
        match self {
            Way::Direct => "Wi-Fi Direct group",
            Way::Mobile => "Windows hotspot",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Way::Direct => "direct",
            Way::Mobile => "mobile",
        }
    }
}

/// Name and password for the phone. Made fresh each time, sent over the encrypted link.
pub struct Spot {
    pub ssid: String,
    pub pass: String,
    /// 5 GHz, or whatever the card can do.
    pub five: bool,
    /// Why it isn't 5 GHz.
    pub note: Option<String>,
    #[cfg(windows)]
    held: imp::Held,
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
    use std::sync::{Arc, Mutex};
    use windows::{
        core::HSTRING,
        Devices::WiFiDirect::*,
        Foundation::TypedEventHandler,
        Security::Credentials::PasswordCredential,
        Networking::{Connectivity::{NetworkConnectivityLevel, NetworkInformation}, NetworkOperators::*},
    };

    fn manager() -> Result<NetworkOperatorTetheringManager, String> {
        let p = NetworkInformation::GetInternetConnectionProfile().map_err(|_| "the laptop has no internet connection to keep".to_string())?;
        NetworkOperatorTetheringManager::CreateFromConnectionProfile(&p).map_err(|e| format!("this laptop can't make a hotspot ({})", e.message()))
    }

    /// What has to be put back or let go of afterwards.
    pub enum Held {
        /// The owner's own hotspot name, password and band.
        Mobile(Option<(String, String, TetheringWiFiBand)>),
        /// The group lives as long as these.
        Direct { publisher: WiFiDirectAdvertisementPublisher, _listener: WiFiDirectConnectionListener, _joined: Arc<Mutex<Vec<WiFiDirectDevice>>> },
    }

    pub fn start(way: Way, log: impl Fn(String) + Send + Sync + 'static) -> Result<Spot, String> {
        match way {
            Way::Mobile => mobile(),
            Way::Direct => direct(Arc::new(log)),
        }
    }

    fn direct(log: Arc<dyn Fn(String) + Send + Sync>) -> Result<Spot, String> {
        let w = |e: windows::core::Error| format!("Windows refused: {} ({:#x})", e.message(), e.code().0);
        if manager().and_then(|m| m.TetheringOperationalState().map_err(w)).is_ok_and(|s| s != TetheringOperationalState::Off) {
            return Err("the laptop's hotspot is already in use".into());
        }
        let (ssid, pass) = (format!("DIRECT-yt-Yeet-{}", word(4)), word(16));
        let p = WiFiDirectAdvertisementPublisher::new().map_err(w)?;
        let a = p.Advertisement().map_err(w)?;
        a.SetIsAutonomousGroupOwnerEnabled(true).map_err(w)?;
        a.SetListenStateDiscoverability(WiFiDirectAdvertisementListenStateDiscoverability::Normal).map_err(w)?;
        let l = a.LegacySettings().map_err(w)?;
        l.SetIsEnabled(true).map_err(w)?;
        l.SetSsid(&HSTRING::from(&ssid)).map_err(w)?;
        let c = PasswordCredential::new().map_err(w)?;
        c.SetPassword(&HSTRING::from(&pass)).map_err(w)?;
        l.SetPassphrase(&c).map_err(w)?;

        // Whoever knows the fresh password gets in. That's all it takes: files only go to the paired phone, whatever joins.
        let joined = Arc::new(Mutex::new(vec![]));
        let listener = WiFiDirectConnectionListener::new().map_err(w)?;
        let (j, lg) = (joined.clone(), log.clone());
        listener
            .ConnectionRequested(&TypedEventHandler::new(move |_, e: windows::core::Ref<WiFiDirectConnectionRequestedEventArgs>| {
                let id = e.ok()?.GetConnectionRequest()?.DeviceInformation()?.Id()?;
                lg("the group got a request to join".into());
                let (j, lg) = (j.clone(), lg.clone());
                std::thread::spawn(move || match WiFiDirectDevice::FromIdAsync(&id).and_then(|a| a.get()) {
                    Ok(d) => {
                        lg("the group let it in".into());
                        j.lock().unwrap().push(d);
                    }
                    Err(e) => lg(format!("the group couldn't let it in: {} ({:#x})", e.message(), e.code().0)),
                });
                Ok(())
            }))
            .map_err(w)?;

        let (tx, rx) = std::sync::mpsc::channel();
        let lg = log.clone();
        p.StatusChanged(&TypedEventHandler::new(move |_, e: windows::core::Ref<WiFiDirectAdvertisementPublisherStatusChangedEventArgs>| {
            let e = e.ok()?;
            let (s, why) = (e.Status()?, e.Error()?);
            lg(format!("the group is {}", match s {
                WiFiDirectAdvertisementPublisherStatus::Started => "up".to_string(),
                WiFiDirectAdvertisementPublisherStatus::Stopped => "off".into(),
                WiFiDirectAdvertisementPublisherStatus::Aborted => format!("gone (code {})", why.0),
                _ => "being made".into(),
            }));
            let _ = tx.send((s, why));
            Ok(())
        }))
        .map_err(w)?;
        p.Start().map_err(w)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
                Ok((WiFiDirectAdvertisementPublisherStatus::Started, _)) => break,
                Ok((WiFiDirectAdvertisementPublisherStatus::Aborted, why)) => {
                    return Err(match why {
                        WiFiDirectError::RadioNotAvailable => "the laptop's Wi-Fi is off or can't do Wi-Fi Direct".into(),
                        WiFiDirectError::ResourceInUse => "another use of the Wi-Fi card is in the way".into(),
                        x => format!("Windows gave up on the Wi-Fi Direct group (code {})", x.0),
                    })
                }
                Ok(_) => {}
                Err(_) => {
                    let _ = p.Stop();
                    return Err("Windows didn't start the Wi-Fi Direct group in time".into());
                }
            }
        }
        Ok(Spot { ssid, pass, five: false, note: None, held: Held::Direct { publisher: p, _listener: listener, _joined: joined } })
    }

    fn mobile() -> Result<Spot, String> {
        let m = manager()?;
        let w = |e: windows::core::Error| format!("Windows refused: {}", e.message());
        if m.TetheringOperationalState().map_err(w)? != TetheringOperationalState::Off {
            // It's his own hotspot. Leave it alone.
            return Err("the laptop's hotspot is already in use".into());
        }
        let c = m.GetCurrentAccessPointConfiguration().map_err(w)?;
        let before = (|| Ok::<_, windows::core::Error>((c.Ssid()?.to_string(), c.Passphrase()?.to_string(), c.Band()?)))().ok();
        let five = c.IsBandSupported(TetheringWiFiBand::FiveGigahertz).unwrap_or(false);
        let mut s = Spot { ssid: format!("DIRECT-yt-Yeet-{}", word(4)), pass: word(16), five, note: None, held: Held::Mobile(before) };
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
        let before = match &s.held {
            Held::Direct { publisher, .. } => {
                let _ = publisher.Stop();
                return;
            }
            Held::Mobile(b) => b,
        };
        let Ok(m) = manager() else { return };
        let _ = m.StopTetheringAsync().and_then(|a| a.get());
        if let (Some((n, p, b)), Ok(c)) = (before, m.GetCurrentAccessPointConfiguration()) {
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
    pub fn start(way: Way, _: impl Fn(String) + Send + Sync + 'static) -> Result<Spot, String> {
        let _ = way;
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
