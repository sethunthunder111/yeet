//! What the laptop is connected with. For the log, and to tell why something is slow.

#[cfg(windows)]
pub fn describe() -> String {
    use windows::Win32::{Foundation::HANDLE, NetworkManagement::WiFi::*};
    unsafe {
        let (mut h, mut v) = (HANDLE::default(), 0u32);
        if WlanOpenHandle(2, None, &mut v, &mut h) != 0 {
            return "no Wi-Fi service".into();
        }
        let mut out = "no Wi-Fi card".to_string();
        let mut l: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(h, None, &mut l) == 0 && !l.is_null() {
            let n = (*l).dwNumberOfItems as usize;
            for i in std::slice::from_raw_parts((*l).InterfaceInfo.as_ptr(), n) {
                if i.isState != wlan_interface_state_connected {
                    out = "not on Wi-Fi".into();
                    continue;
                }
                let ask = |op| {
                    let (mut size, mut p) = (0u32, std::ptr::null_mut());
                    let e = WlanQueryInterface(h, &i.InterfaceGuid, op, None, &mut size, &mut p, None);
                    if e == 0 && !p.is_null() { Ok((p, size as usize)) } else { Err(e) }
                };
                let ch = ask(wlan_intf_opcode_channel_number).map(|(p, _)| {
                    let c = *(p as *const u32);
                    WlanFreeMemory(p);
                    c
                });
                let band = match ch { Ok(1..=14) => "2.4 GHz", Ok(15..) => "5 GHz", _ => "unknown band" };
                out = format!("{band}, channel {}", ch.unwrap_or(0));
                // Newer Windows wants the location permission for this one. Then the channel has to do.
                match ask(wlan_intf_opcode_current_connection) {
                    Ok((p, size)) => {
                        if size >= size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                            let a = (*(p as *const WLAN_CONNECTION_ATTRIBUTES)).wlanAssociationAttributes;
                            out += &format!(", signal {}%, link {} up {} down Mbps", a.wlanSignalQuality, a.ulTxRate / 1000, a.ulRxRate / 1000);
                        }
                        WlanFreeMemory(p);
                    }
                    Err(e) => out += &format!(", signal not readable (code {e})"),
                }
                break;
            }
            WlanFreeMemory(l as _);
        }
        WlanCloseHandle(h, None);
        out
    }
}

#[cfg(not(windows))]
pub fn describe() -> String {
    "unknown".into()
}

/// How the way to the router holds up: ten small questions, how many got lost, how long the answers took.
#[cfg(windows)]
pub fn ping(ip: &str) -> String {
    use windows::Win32::NetworkManagement::IpHelper::*;
    let Ok(a) = ip.parse::<std::net::Ipv4Addr>() else { return "no address".into() };
    let to = u32::from_ne_bytes(a.octets());
    let mut ms: Vec<u32> = vec![];
    unsafe {
        let Ok(h) = IcmpCreateFile() else { return "can't ask".into() };
        for _ in 0..10 {
            let q = [1u8; 32];
            let mut b = [0u64; 32];
            let size = size_of_val(&b) as u32;
            if IcmpSendEcho(h, to, q.as_ptr() as _, 32, None, b.as_mut_ptr() as _, size, 800) > 0 {
                let r = &*(b.as_ptr() as *const ICMP_ECHO_REPLY);
                if r.Status == 0 {
                    ms.push(r.RoundTripTime);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = IcmpCloseHandle(h);
    }
    if ms.is_empty() {
        return "no answer to 10 pings".into();
    }
    format!("{} of 10 pings answered, {} ms on average, {} at worst", ms.len(), ms.iter().sum::<u32>() / ms.len() as u32, ms.iter().max().unwrap())
}
#[cfg(not(windows))]
pub fn ping(_: &str) -> String {
    "unknown".into()
}
