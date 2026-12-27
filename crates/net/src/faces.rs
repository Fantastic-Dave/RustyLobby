//! Network interfaces: Wi-Fi, cable, a VPN.

use crate::err;
use std::{io, net::IpAddr};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interface {
    /// What the setting keeps, such as `wg0` or `Ethernet`.
    pub name: String,
    pub ips: Vec<IpAddr>,
    /// Android's own number for the network. 0 elsewhere.
    pub handle: u64,
}

/// Those that have an address now. The loopback one is left out.
#[cfg(not(target_os = "android"))]
pub fn interfaces() -> Vec<Interface> {
    let mut out: Vec<Interface> = vec![];
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        if i.is_loopback() { continue }
        match out.iter_mut().find(|o| o.name == i.name) { Some(o) => o.ips.push(i.ip()), None => out.push(Interface { name: i.name.clone(), ips: vec![i.ip()], handle: 0 }) }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(target_os = "android")]
static ANDROID: std::sync::Mutex<Vec<Interface>> = std::sync::Mutex::new(vec![]);
/// Only Java can list networks on Android, and tells us each time they change.
#[cfg(target_os = "android")]
pub fn set_android(l: Vec<Interface>, proxy: String) { *ANDROID.lock().unwrap() = l; *crate::system::ANDROID.lock().unwrap() = proxy }
#[cfg(target_os = "android")]
pub fn interfaces() -> Vec<Interface> { ANDROID.lock().unwrap().clone() }

pub fn find(name: &str) -> io::Result<Interface> {
    // A VPN that's down has no interface, or one without an address.
    interfaces().into_iter().find(|i| i.name == name && !i.ips.is_empty()).ok_or_else(|| err(format!("{name} isn't connected, and nothing is sent any other way")))
}

/// Ties a socket to the interface before it connects.
pub fn bind(s: &socket2::Socket, f: &Interface, six: bool) -> io::Result<()> {
    #[cfg(target_os = "android")]
    {
        let _ = six;
        use std::os::fd::AsRawFd;
        // SAFETY: the socket is open for the length of the call.
        if unsafe { android_setsocknetwork(f.handle, s.as_raw_fd()) } != 0 { return Err(err(format!("{} can't be used: {}", f.name, io::Error::last_os_error()))) }
        return Ok(());
    }
    #[cfg(not(target_os = "android"))]
    {
        // The strict way on Linux: the kernel then refuses every other interface, whatever the routes say.
        #[cfg(target_os = "linux")]
        s.bind_device(Some(f.name.as_bytes())).map_err(|e| err(format!("{} can't be used: {e}", f.name)))?;
        // Windows sends from the interface that owns the address and drops it otherwise.
        let link = |i: &IpAddr| matches!(i, IpAddr::V6(v) if (v.segments()[0] & 0xffc0) == 0xfe80);
        let ip = f.ips.iter().find(|i| i.is_ipv6() == six && !link(i)).ok_or_else(|| err(format!("{} has no {} address", f.name, if six { "IPv6" } else { "IPv4" })))?;
        s.bind(&std::net::SocketAddr::new(*ip, 0).into())
    }
}

#[cfg(target_os = "android")]
#[link(name = "android")]
extern "C" {
    fn android_setsocknetwork(network: u64, fd: libc::c_int) -> libc::c_int;
    fn android_getaddrinfofornetwork(network: u64, node: *const libc::c_char, service: *const libc::c_char, hints: *const libc::addrinfo, res: *mut *mut libc::addrinfo) -> libc::c_int;
}

#[cfg(target_os = "android")]
pub fn android_look_up(net: u64, host: &str) -> io::Result<Vec<IpAddr>> {
    let h = std::ffi::CString::new(host).map_err(|_| err("that isn't a server name"))?;
    let mut out = vec![];
    // SAFETY: `hints` is zeroed as documented, and the list is walked and freed before returning.
    unsafe {
        let mut hints: libc::addrinfo = std::mem::zeroed();
        hints.ai_socktype = libc::SOCK_STREAM;
        let mut res = std::ptr::null_mut();
        if android_getaddrinfofornetwork(net, h.as_ptr(), std::ptr::null(), &hints, &mut res) != 0 { return Err(err(format!("{host} wasn't found"))) }
        let mut p = res;
        while !p.is_null() {
            let a = (*p).ai_addr;
            if !a.is_null() {
                match (*a).sa_family as libc::c_int {
                    libc::AF_INET => out.push(IpAddr::from(u32::from_be((*(a as *const libc::sockaddr_in)).sin_addr.s_addr).to_be_bytes())),
                    libc::AF_INET6 => out.push(IpAddr::from((*(a as *const libc::sockaddr_in6)).sin6_addr.s6_addr)),
                    _ => {}
                }
            }
            p = (*p).ai_next;
        }
        libc::freeaddrinfo(res);
    }
    Ok(out)
}
