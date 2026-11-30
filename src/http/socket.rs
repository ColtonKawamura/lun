//! TCP listener creation that matches what the previous listener did:
//! `SO_REUSEADDR` set (so a restarted server can rebind while old connections
//! sit in TIME_WAIT), a 1024-entry backlog, and the same "try each resolved
//! address, report the last error" rule. std's bind does not set
//! `SO_REUSEADDR` on macOS, which would make restarts fail with EADDRINUSE.
//!
//! The socket calls come from libSystem (`extern "C"`), which every macOS
//! program already links. macOS (aarch64/x86_64) is the only target.

use std::io;
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::os::fd::FromRawFd;

// macOS values (sys/socket.h, sys/fcntl.h).
const AF_INET: u8 = 2;
const AF_INET6: u8 = 30;
const SOCK_STREAM: i32 = 1;
const SOL_SOCKET: i32 = 0xffff;
const SO_REUSEADDR: i32 = 0x0004;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const BACKLOG: i32 = 1024;

#[repr(C)]
struct SockAddrIn {
    sin_len: u8,
    sin_family: u8,
    sin_port: u16,
    sin_addr: u32,
    sin_zero: [u8; 8],
}

#[repr(C)]
struct SockAddrIn6 {
    sin6_len: u8,
    sin6_family: u8,
    sin6_port: u16,
    sin6_flowinfo: u32,
    sin6_addr: [u8; 16],
    sin6_scope_id: u32,
}

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn setsockopt(fd: i32, level: i32, name: i32, val: *const i32, len: u32) -> i32;
    #[link_name = "bind"]
    fn c_bind(fd: i32, addr: *const u8, len: u32) -> i32;
    fn listen(fd: i32, backlog: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
    fn close(fd: i32) -> i32;
}

/// Bind a listening socket on `addr` (`host:port`, anything `ToSocketAddrs`
/// accepts). Errors are the OS errors, displayed the same way std's are.
pub fn bind(addr: &str) -> io::Result<TcpListener> {
    let mut last = None;
    for sa in addr.to_socket_addrs()? {
        match bind_one(sa) {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "could not resolve to any address")))
}

fn bind_one(sa: SocketAddr) -> io::Result<TcpListener> {
    let domain = if sa.is_ipv4() { AF_INET as i32 } else { AF_INET6 as i32 };
    // SAFETY: plain libc calls with integer arguments; the result is checked.
    let fd = unsafe { socket(domain, SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // From here on, every error path must close `fd`.
    let fail = |e: io::Error| -> io::Error {
        // SAFETY: `fd` is a descriptor we created and do not hand out on error.
        unsafe { close(fd) };
        e
    };
    // SAFETY: `fd` is a valid socket; FD_CLOEXEC is what std sets on its sockets.
    if unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } < 0 {
        return Err(fail(io::Error::last_os_error()));
    }
    let one: i32 = 1;
    // SAFETY: `one` outlives the call and the length matches its size.
    if unsafe { setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, std::mem::size_of::<i32>() as u32) } < 0 {
        return Err(fail(io::Error::last_os_error()));
    }
    let rc = match sa {
        SocketAddr::V4(v4) => {
            let raw = SockAddrIn {
                sin_len: std::mem::size_of::<SockAddrIn>() as u8,
                sin_family: AF_INET,
                sin_port: v4.port().to_be(),
                sin_addr: u32::from_ne_bytes(v4.ip().octets()),
                sin_zero: [0; 8],
            };
            // SAFETY: `raw` is a complete sockaddr_in with the length we pass.
            unsafe {
                c_bind(
                    fd,
                    &raw as *const SockAddrIn as *const u8,
                    std::mem::size_of::<SockAddrIn>() as u32,
                )
            }
        }
        SocketAddr::V6(v6) => {
            let raw = SockAddrIn6 {
                sin6_len: std::mem::size_of::<SockAddrIn6>() as u8,
                sin6_family: AF_INET6,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                sin6_addr: v6.ip().octets(),
                sin6_scope_id: v6.scope_id(),
            };
            // SAFETY: `raw` is a complete sockaddr_in6 with the length we pass.
            unsafe {
                c_bind(
                    fd,
                    &raw as *const SockAddrIn6 as *const u8,
                    std::mem::size_of::<SockAddrIn6>() as u32,
                )
            }
        }
    };
    if rc < 0 {
        return Err(fail(io::Error::last_os_error()));
    }
    // SAFETY: `fd` is a bound socket we own.
    if unsafe { listen(fd, BACKLOG) } < 0 {
        return Err(fail(io::Error::last_os_error()));
    }
    // SAFETY: `fd` is an open listening socket that nothing else owns; the
    // returned TcpListener takes ownership and closes it on drop.
    Ok(unsafe { TcpListener::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_ephemeral_port_and_rebinds_after_close() {
        let l = bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 0);
        drop(l);
        // SO_REUSEADDR: the same port is bindable again right away.
        let again = bind(&format!("127.0.0.1:{port}")).unwrap();
        assert_eq!(again.local_addr().unwrap().port(), port);
    }

    #[test]
    fn reports_address_in_use_like_std() {
        let l = bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let err = bind(&addr.to_string()).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(48), "{err}");
        assert!(err.to_string().contains("Address already in use"), "{err}");
    }
}
