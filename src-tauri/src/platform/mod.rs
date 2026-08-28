//! OS-specific network and DNS configuration, behind one API.
//!
//! The app needs four things from the operating system: enumerate network interfaces,
//! find the one that routes to the internet, point an interface's DNS at somewhere else,
//! and put it back. Windows and Linux answer all four completely differently, so each
//! gets a backend module and everything above this line stays platform-neutral.
//!
//! What lives here rather than in a backend is the logic that was learned the hard way
//! and must not diverge again: verifying that a restore actually took effect, and
//! sweeping every interface for a stale proxy pointer. Those two were duplicated once
//! before, only one copy got fixed, and `127.0.0.2` survived application exit as a
//! result.
//!
//! ## What each backend provides
//!
//! | | Windows | Linux |
//! |---|---|---|
//! | enumerate | `GetAdaptersAddresses` + `GetIfTable2` | `/sys/class/net`, `getifaddrs`, `/proc/net/route` |
//! | best route | `GetBestInterfaceEx` | UDP `connect()` source-address probe |
//! | set DNS | `SetInterfaceDnsSettings`, WMI fallback | systemd-resolved, resolvconf, or `/etc/resolv.conf` |
//! | link up/down | SetupAPI `DIF_PROPERTYCHANGE` | netlink `IFF_UP` |
//! | change events | `NotifyIpInterfaceChange` | netlink `RTMGRP_LINK` |
//!
//! ## The per-interface mismatch
//!
//! Windows DNS is per-interface. Linux DNS usually is not: only systemd-resolved offers
//! a genuine per-link API, and on a `resolvconf` or bare `/etc/resolv.conf` system there
//! is one global resolver list for the whole machine. The Linux backend reports that
//! honestly through [`Capabilities::per_interface`] rather than pretending otherwise,
//! and the UI warns when a change will apply system-wide.

pub mod types;

pub use types::{Family, NetworkInterface};

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
use windows as backend;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
use linux as backend;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use log::{debug, error, info};
use serde::Serialize;

use crate::error::{AppError, AppResult};

// Operations that are pure passthrough to the active backend.
pub use backend::notify;
pub use backend::{
    best_interface_index, bind_proxy_sockets, flush_dns_cache, list_interfaces,
    restore_dhcp_dns_blocking, set_interface_dns, set_interface_enabled, supports_ipv6_dns,
};

/// Loopback addresses the local DoH/DoT/DoQ/DoH3 proxy binds to.
///
/// `127.0.0.2` rather than `127.0.0.1` so the proxy never collides with another local
/// resolver. It is free on both platforms: Linux puts all of `127.0.0.0/8` on `lo`, and
/// systemd-resolved's own stub sits on `127.0.0.53`.
pub const PROXY_V4: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
pub const PROXY_V6: Ipv6Addr = Ipv6Addr::LOCALHOST; // ::1

/// The proxy's listening sockets, already bound to the privileged port 53.
///
/// Handed over as std sockets rather than being bound where they are used, because
/// obtaining them is the one part of running the proxy that differs by platform. Windows
/// binds them directly — the app is elevated. Linux cannot: the GUI is unprivileged, so
/// the sockets are opened by the helper and passed back over a unix socket.
///
/// Only `udp_v4` is required. The rest are best-effort, and the proxy reports reduced
/// capability rather than failing when they are missing.
pub struct ProxySockets {
    pub udp_v4: std::net::UdpSocket,
    pub tcp_v4: Option<std::net::TcpListener>,
    pub udp_v6: Option<std::net::UdpSocket>,
    pub tcp_v6: Option<std::net::TcpListener>,
}

impl ProxySockets {
    /// True when IPv6 DNS can safely be pointed at the proxy.
    ///
    /// Requires both sockets. A UDP-only IPv6 listener has the same truncation problem
    /// as IPv4 — a large answer comes back with TC=1 and the client retries over TCP,
    /// which would hit a closed port — and redirecting IPv6 DNS to that is worse than
    /// leaving it alone.
    pub fn ipv6_ready(&self) -> bool {
        self.udp_v6.is_some() && self.tcp_v6.is_some()
    }
}

/// What the running system can actually do, reported to the UI so it can explain the
/// difference rather than silently behaving unlike the Windows build.
#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    /// `"windows"` or `"linux"`.
    pub os: &'static str,
    /// Human-readable name of the DNS mechanism in use, e.g. `"systemd-resolved"`.
    pub dns_backend: String,
    /// False when a DNS change applies to the whole machine instead of one interface.
    pub per_interface: bool,
    /// Whether IPv6 name servers can be configured at all.
    pub supports_ipv6_dns: bool,
    /// Whether privileged operations are available right now (Windows: elevated;
    /// Linux: running as root, or the helper is reachable).
    pub privileged: bool,
    /// Set when the backend wants the UI to show a caveat.
    pub warning: Option<String>,
}

pub fn capabilities() -> Capabilities {
    backend::capabilities()
}

/// True if this address is one of the proxy's own loopback addresses.
pub fn is_proxy_addr(ip: &IpAddr) -> bool {
    *ip == IpAddr::V4(PROXY_V4) || *ip == IpAddr::V6(PROXY_V6)
}

/// Windows' default site-local IPv6 DNS anycast addresses.
///
/// These are present on most Windows systems even when the user has never configured
/// IPv6 DNS, so they must not be counted as "real" configured servers — otherwise every
/// activation would think IPv6 DNS needs redirecting, and the UI would list them as
/// though the user had set them. Linux never sets them; the check is simply always
/// false there, which costs nothing and keeps the callers platform-neutral.
pub fn is_default_ipv6_anycast(ip: &IpAddr) -> bool {
    const DEFAULTS: [Ipv6Addr; 3] = [
        Ipv6Addr::new(0xfec0, 0, 0, 0xffff, 0, 0, 0, 1),
        Ipv6Addr::new(0xfec0, 0, 0, 0xffff, 0, 0, 0, 2),
        Ipv6Addr::new(0xfec0, 0, 0, 0xffff, 0, 0, 0, 3),
    ];
    matches!(ip, IpAddr::V6(v6) if DEFAULTS.contains(v6))
}

/// Maps the frontend's `0` = "Auto" sentinel to the real best-interface index.
pub fn resolve_interface_index(idx: u32) -> AppResult<u32> {
    if idx == 0 {
        best_interface_index()
    } else {
        Ok(idx)
    }
}

/// Reads the DNS servers currently configured on one interface, both address families.
pub fn interface_dns_servers(if_index: u32) -> AppResult<Vec<IpAddr>> {
    let iface = list_interfaces()?
        .into_iter()
        .find(|i| i.interface_index == if_index)
        .ok_or(AppError::InterfaceNotFound(if_index))?;

    Ok(iface
        .dns_servers
        .iter()
        .filter_map(|s| s.parse::<IpAddr>().ok())
        .collect())
}

/// True if the interface has real (user- or DHCP-configured, non-anycast-default) IPv6
/// DNS servers that would bypass an IPv4-only proxy.
pub fn has_real_ipv6_dns(if_index: u32) -> bool {
    match interface_dns_servers(if_index) {
        Ok(servers) => servers
            .iter()
            .any(|ip| ip.is_ipv6() && !is_default_ipv6_anycast(ip) && !is_proxy_addr(ip)),
        Err(e) => {
            error!(
                "Failed to read DNS servers on interface {}: {}",
                if_index, e
            );
            false
        }
    }
}

/// True if the interface still points at the proxy loopback on either family.
pub fn interface_uses_proxy_dns(if_index: u32) -> bool {
    match interface_dns_servers(if_index) {
        Ok(servers) => servers.iter().any(is_proxy_addr),
        Err(e) => {
            error!(
                "Failed to verify DNS state on interface {}: {}",
                if_index, e
            );
            false
        }
    }
}

/// True once none of `applied` are still configured on the interface.
///
/// Polls rather than reading once: neither platform reflects a DNS write immediately.
/// On Windows `GetAdaptersAddresses` can still report the old servers straight after a
/// successful `SetInterfaceDnsSettings`; on Linux systemd-resolved applies the change
/// asynchronously and `resolvectl` can race it. A single read taken right afterwards
/// therefore makes a good restore look like a failure.
///
/// Kept short — this runs during application exit.
pub(crate) fn dns_restored(if_index: u32, applied: &[IpAddr]) -> bool {
    const ATTEMPTS: usize = 4;
    const DELAY: std::time::Duration = std::time::Duration::from_millis(150);

    for attempt in 1..=ATTEMPTS {
        match interface_dns_servers(if_index) {
            Ok(current) => {
                let leftover: Vec<&IpAddr> =
                    applied.iter().filter(|ip| current.contains(ip)).collect();
                if leftover.is_empty() {
                    debug!(
                        "Interface {} restored to {:?} after {} read(s)",
                        if_index, current, attempt
                    );
                    return true;
                }
                debug!(
                    "Interface {} still shows {:?} on read {}/{}",
                    if_index, leftover, attempt, ATTEMPTS
                );
            }
            Err(e) => debug!(
                "Could not read DNS servers on interface {}: {}",
                if_index, e
            ),
        }
        if attempt < ATTEMPTS {
            std::thread::sleep(DELAY);
        }
    }
    false
}

/// Snapshots what is configured on an interface right now, minus the noise that must not
/// count as a "real" setting.
///
/// Used as the before-picture for [`dns_restored`]. Snapshotting the actual servers is
/// what makes the check work for plain DNS too: looking only for `127.0.0.2` would
/// report success on an interface that had never been pointed at the proxy, so turning
/// plain DNS off appeared to succeed while changing nothing.
pub(crate) fn configured_dns_snapshot(if_index: u32) -> AppResult<Vec<IpAddr>> {
    Ok(interface_dns_servers(if_index)?
        .into_iter()
        .filter(|ip| !is_default_ipv6_anycast(ip))
        .collect())
}

/// Scans every interface for a stale proxy DNS entry — left over from a previous run
/// that did not shut down cleanly, or from this run on the way out — and reverts it.
///
/// Runs both at startup and from the exit handler, so it is the last line of defence
/// against leaving `127.0.0.2` on an interface with nothing listening on it.
pub fn clear_stale_doh_dns() {
    // Backends get a chance to clean up state that is not attached to any interface.
    // The Linux `/etc/resolv.conf` backend needs this: its DNS is global, so if the
    // machine has no default route on startup there is no interface to find it through,
    // and the file would keep pointing at a proxy that is not running.
    if let Err(e) = backend::stale_cleanup() {
        error!("Backend stale-DNS cleanup failed: {}", e);
    }

    let interfaces = match list_interfaces() {
        Ok(interfaces) => interfaces,
        Err(e) => {
            error!("clear_stale_doh_dns: failed to list interfaces: {}", e);
            return;
        }
    };

    let stale: Vec<&NetworkInterface> = interfaces
        .iter()
        .filter(|i| {
            i.dns_servers
                .iter()
                .filter_map(|s| s.parse::<IpAddr>().ok())
                .any(|ip| is_proxy_addr(&ip))
        })
        .collect();

    if stale.is_empty() {
        debug!("No interface is pointing at the proxy; nothing to clean up");
        return;
    }

    for iface in stale {
        info!(
            "Clearing stale proxy DNS on interface {} ({})",
            iface.interface_index, iface.name
        );
        if restore_dhcp_dns_blocking(iface.interface_index) {
            info!(
                "Interface {} ({}) restored to automatic",
                iface.interface_index, iface.name
            );
        } else {
            error!(
                "Could not clear proxy DNS from interface {} ({}) — name resolution on it is likely broken",
                iface.interface_index, iface.name
            );
        }
    }
}
