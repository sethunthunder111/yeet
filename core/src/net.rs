//! The system's view of a connection. Tells a lossy link from a slow or a crowded one.

use crate::tls::Stream;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn tcp(s: &Stream) -> Option<String> {
    use std::os::fd::AsRawFd;
    let fd = s.get_ref().0.as_raw_fd();
    // struct tcp_info: eight bytes, then 32-bit numbers. Only grows at the end.
    let mut b = [0u32; 64];
    let mut n = size_of_val(&b) as libc::socklen_t;
    let r = unsafe { libc::getsockopt(fd, libc::IPPROTO_TCP, libc::TCP_INFO, b.as_mut_ptr().cast(), &mut n) };
    if r != 0 || n < 140 {
        return None;
    }
    let at = |byte: usize| b[byte / 4];
    Some(format!("answers take {} ms (varies {}), {} of {} packets resent, window {}", at(68) / 1000, at(72) / 1000, at(100), at(136), at(80)))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn tcp(_: &Stream) -> Option<String> {
    None
}
