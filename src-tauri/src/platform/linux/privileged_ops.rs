//! The operations that actually need root, in one place.
//!
//! Both callers run exactly this code: the helper process dispatches into it, and the
//! GUI calls it directly when it is already running as root. Keeping one implementation
//! is deliberate — the Windows backend once had two copies of its DNS-restore logic and
//! only one of them got fixed, which is how a proxy address survived application exit.

use std::net::{IpAddr, TcpListener, UdpSocket};

use log::{debug, info, warn};

use super::resolver::{self, Link};
use crate::error::{AppError, AppResult};
use crate::platform::{ProxySockets, PROXY_V4, PROXY_V6};

/// Points an interface at `servers`, through whichever resolver manages this machine.
pub fn set_dns(if_index: u32, if_name: String, servers: &[IpAddr]) -> AppResult<()> {
    let link = Link {
        index: if_index,
        name: if_name,
    };
    resolver::backend().set(&link, servers)
}

/// Returns an interface to its normal, network-supplied DNS.
pub fn revert_dns(if_index: u32, if_name: String) -> AppResult<()> {
    let link = Link {
        index: if_index,
        name: if_name,
    };
    resolver::backend().revert(&link)
}

pub fn stale_cleanup() -> AppResult<()> {
    resolver::backend().stale_cleanup()
}

pub fn flush_cache() -> AppResult<()> {
    resolver::backend().flush_cache()
}

/// Brings a link administratively up or down — the Linux equivalent of enabling or
/// disabling an adapter in Device Manager.
///
/// Uses the `SIOCSIFFLAGS` ioctl rather than shelling out to `ip`, so it does not depend
/// on iproute2 being installed and returns a real `errno` instead of parsed output.
pub fn set_link(_if_index: u32, if_name: String, up: bool) -> AppResult<()> {
    // The kernel's `struct ifreq`: a 16-byte name followed by a union the ioctl
    // interprets according to which request it is. For SIOCGIFFLAGS/SIOCSIFFLAGS the
    // union's first two bytes are the flags as a `short`.
    #[repr(C)]
    struct IfReq {
        name: [libc::c_char; libc::IF_NAMESIZE],
        data: [u8; 24],
    }

    if if_name.len() >= libc::IF_NAMESIZE {
        return Err(AppError::invalid(format!(
            "\"{}\" is not a valid interface name.",
            if_name
        )));
    }

    unsafe {
        // Any socket will do; the ioctl is answered by the network stack, not by this
        // socket's protocol.
        let sock = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if sock < 0 {
            return Err(AppError::io("Opening a control socket", last_error()));
        }

        let mut req = IfReq {
            name: [0; libc::IF_NAMESIZE],
            data: [0; 24],
        };
        for (slot, byte) in req.name.iter_mut().zip(if_name.as_bytes()) {
            *slot = *byte as libc::c_char;
        }

        // Read the current flags first: writing them back wholesale with only IFF_UP
        // changed is what keeps the rest of the link's configuration intact.
        if libc::ioctl(sock, libc::SIOCGIFFLAGS, &mut req) < 0 {
            let error = last_error();
            libc::close(sock);
            return Err(AppError::io(
                format!("Reading the flags of {}", if_name),
                error,
            ));
        }

        let mut flags = i16::from_ne_bytes([req.data[0], req.data[1]]);
        const IFF_UP: i16 = 0x1;
        if up {
            flags |= IFF_UP;
        } else {
            flags &= !IFF_UP;
        }
        req.data[..2].copy_from_slice(&flags.to_ne_bytes());

        let rc = libc::ioctl(sock, libc::SIOCSIFFLAGS, &req);
        let error = last_error();
        libc::close(sock);

        if rc < 0 {
            return Err(AppError::io(
                format!("Bringing {} {}", if_name, if up { "up" } else { "down" }),
                error,
            ));
        }
    }

    info!("Brought {} {}", if_name, if up { "up" } else { "down" });
    Ok(())
}

fn last_error() -> std::io::Error {
    std::io::Error::last_os_error()
}

/// Binds the DNS proxy's listening sockets.
///
/// Port 53 is below the privileged-port cutoff, so this is the one part of running the
/// proxy that the unprivileged GUI cannot do for itself. IPv4 UDP is required — without
/// it there is no proxy at all. Everything else is best-effort and its absence is
/// degraded, not fatal:
///
/// - **TCP**: a response larger than the UDP payload limit comes back truncated and the
///   client must retry over TCP. With no listener that retry hits a closed port, which
///   is how large TXT and DNSKEY answers fail.
/// - **IPv6**: only matters on a dual-stack machine, and the caller declines to redirect
///   IPv6 DNS when the socket is missing rather than pointing it at a dead port.
pub fn open_proxy_sockets() -> AppResult<ProxySockets> {
    let udp_v4 = UdpSocket::bind((PROXY_V4, 53)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            AppError::io_like(
                "Binding the DNS proxy to 127.0.0.2:53",
                "permission denied. Port 53 is privileged and needs the helper.",
            )
        } else if e.kind() == std::io::ErrorKind::AddrInUse {
            AppError::io_like(
                "Binding the DNS proxy to 127.0.0.2:53",
                "something else is already listening there. A local resolver such as \
                 dnsmasq or Pi-hole bound to all addresses will do this.",
            )
        } else {
            AppError::io("Binding the DNS proxy to 127.0.0.2:53", e)
        }
    })?;

    let tcp_v4 = TcpListener::bind((PROXY_V4, 53))
        .map_err(|e| {
            warn!(
                "Could not bind TCP 127.0.0.2:53 — truncated responses will fail to retry: {}",
                e
            );
        })
        .ok();

    let udp_v6 = UdpSocket::bind((PROXY_V6, 53))
        .map_err(|e| {
            info!(
                "Not binding [::1]:53 — IPv6 DNS will not be redirected: {}",
                e
            );
        })
        .ok();

    // Both IPv6 sockets or neither: redirecting IPv6 DNS to a UDP-only listener has the
    // same truncation problem as IPv4, and there is no benefit to half of it.
    let tcp_v6 = if udp_v6.is_some() {
        TcpListener::bind((PROXY_V6, 53))
            .map_err(|e| {
                warn!("Bound UDP [::1]:53 but not TCP: {}", e);
            })
            .ok()
    } else {
        None
    };

    debug!(
        "Bound proxy sockets: udp4=yes tcp4={} udp6={} tcp6={}",
        tcp_v4.is_some(),
        udp_v6.is_some(),
        tcp_v6.is_some()
    );

    Ok(ProxySockets {
        udp_v4,
        tcp_v4,
        udp_v6,
        tcp_v6,
    })
}
