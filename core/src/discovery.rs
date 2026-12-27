//! Finding paired devices on the local network.
//!
//! A tiny UDP question ("anyone paired with me here?") and a direct answer.
//! Answers prove nothing. They only say where to try a real, checked connection.

use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
};
use tokio::net::UdpSocket;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Beacon {
    pub yeet: u32,
    /// true: a question. false: an answer.
    pub ask: bool,
    pub id: String,
    /// The TCP port this device listens on.
    pub port: u16,
    /// This device has its pairing screen open.
    #[serde(default)]
    pub pairing: bool,
}

pub fn bind(port: u16) -> io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    UdpSocket::from_std(s.into())
}

/// Private IPv4 addresses of this device, most likely ones first.
pub fn local_ips() -> Vec<Ipv4Addr> {
    let mut v: Vec<(u8, Ipv4Addr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) if !a.is_link_local() => {
                let n = i.name.to_lowercase();
                let virt = ["virtual", "vethernet", "docker", "vmware", "wsl", "tun", "tap", "rmnet"];
                let rank = if virt.iter().any(|x| n.contains(x)) {
                    2
                } else if a.octets()[0] == 192 {
                    0
                } else {
                    1
                };
                Some((rank, a))
            }
            _ => None,
        })
        .collect();
    v.sort();
    v.dedup();
    v.into_iter().map(|x| x.1).collect()
}

pub fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut v = vec![SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port))];
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        if i.is_loopback() {
            continue;
        }
        if let if_addrs::IfAddr::V4(a) = i.addr {
            if let Some(b) = a.broadcast {
                v.push((b, port).into());
            }
        }
    }
    v.sort();
    v.dedup();
    v
}
