//! Linux backend: sysfs and netlink for interfaces, a detected resolver for DNS, and a
//! privileged helper for the operations that need root.
//!
//! See `crate::platform` for the API this implements and for the shared logic that
//! deliberately does not live here.

pub mod adapters;
pub mod ipc;
pub mod notify;
pub mod privilege;
pub mod privileged_ops;
pub mod resolver;

use std::net::IpAddr;

use log::{debug, error, warn};

use crate::error::AppResult;
use crate::platform::types::Family;
use crate::platform::{configured_dns_snapshot, dns_restored, Capabilities, ProxySockets};

pub use adapters::{best_interface_index, list_interfaces};

/// Every Linux resolver accepts IPv6 name servers, so unlike the Windows WMI fallback
/// there is no version of this platform where the IPv6 leak cannot be closed.
pub fn supports_ipv6_dns() -> bool {
    true
}

/// Sets the name servers for one address family on an interface.
///
/// Windows configures the two families independently; no Linux resolver does. The
/// current list is read back, the entries belonging to `family` are replaced, and the
/// union is written — which preserves the per-family semantics the callers were written
/// against without them having to know the difference.
///
/// An empty `servers` slice removes that family. If nothing is left afterwards the
/// interface is reverted outright, matching what an empty list means on Windows.
pub fn set_interface_dns(if_index: u32, family: Family, servers: &[IpAddr]) -> AppResult<()> {
    let name = adapters::interface_name(if_index)?;

    let current = crate::platform::interface_dns_servers(if_index).unwrap_or_else(|e| {
        // Not fatal: a resolver that cannot report the current list can still be given a
        // new one, and treating "unknown" as "empty" writes exactly what was asked for.
        debug!(
            "Could not read the current DNS servers on interface {}: {}",
            if_index, e
        );
        Vec::new()
    });

    let mut next: Vec<IpAddr> = current
        .into_iter()
        .filter(|ip| Family::of(ip) != family)
        .filter(|ip| !crate::platform::is_default_ipv6_anycast(ip))
        .collect();
    next.extend(servers.iter().copied());

    if next.is_empty() {
        privilege::revert_dns(if_index, &name)
    } else {
        privilege::set_dns(if_index, &name, &next)
    }
}

/// Brings a link administratively up or down.
pub fn set_interface_enabled(if_index: u32, enable: bool) -> AppResult<()> {
    let name = adapters::interface_name(if_index)?;
    privilege::set_link(if_index, &name, enable)
}

pub fn flush_dns_cache() -> AppResult<()> {
    privilege::flush_cache()
}

/// Undoes anything a previous run left behind that no interface points at.
///
/// Only the `/etc/resolv.conf` backend can be in that state — see its module
/// documentation — but the call is cheap and unconditional so the sweep does not depend
/// on which resolver was detected.
pub fn stale_cleanup() -> AppResult<()> {
    privilege::stale_cleanup()
}

/// Obtains the proxy's privileged `:53` sockets, directly or from the helper.
pub fn bind_proxy_sockets() -> AppResult<ProxySockets> {
    privilege::open_proxy_sockets()
}

/// Reverts one interface to its network-supplied DNS servers, escalating until it takes.
///
/// Returns whether the previously configured servers are actually gone.
///
/// Blocking on purpose: the exit handler has no async runtime, and leaving `127.0.0.2`
/// applied there is precisely the failure that strands a user with no working internet.
/// The async command wraps this in `spawn_blocking` so both paths share one
/// implementation.
///
/// Two mechanisms, because they fail differently:
///
/// 1. The resolver's own revert — `resolvectl revert`, `nmcli device reapply`,
///    `resolvconf -d`, or restoring the saved `/etc/resolv.conf`.
/// 2. The backend's stale cleanup, which ignores interfaces entirely. This is what
///    catches a global `/etc/resolv.conf` that the per-interface revert could not reach
///    because the link it was applied through is already gone.
pub fn restore_dhcp_dns_blocking(if_index: u32) -> bool {
    let applied: Vec<IpAddr> = match configured_dns_snapshot(if_index) {
        Ok(servers) => servers,
        Err(e) => {
            error!("Cannot restore interface {}: {}", if_index, e);
            return false;
        }
    };

    if applied.is_empty() {
        debug!(
            "Interface {} has no configured DNS servers; nothing to restore",
            if_index
        );
        return true;
    }
    debug!(
        "Restoring interface {}, currently set to {:?}",
        if_index, applied
    );

    let name = match adapters::interface_name(if_index) {
        Ok(name) => name,
        Err(e) => {
            // The link disappeared. Its DNS went with it, so there is nothing left to
            // restore — but a global backend may still have our servers in place, so the
            // stale cleanup below is still worth running.
            warn!(
                "Interface {} is gone ({}); trying the global cleanup",
                if_index, e
            );
            String::new()
        }
    };

    if !name.is_empty() {
        if let Err(e) = privilege::revert_dns(if_index, &name) {
            debug!("Reverting interface {} failed: {}", if_index, e);
        }
        if dns_restored(if_index, &applied) {
            return true;
        }
        warn!(
            "Interface {} unchanged after the resolver revert — trying the global cleanup",
            if_index
        );
    }

    if let Err(e) = privilege::stale_cleanup() {
        error!("Global DNS cleanup failed: {}", e);
    }
    dns_restored(if_index, &applied)
}

pub fn capabilities() -> Capabilities {
    let backend = resolver::backend();
    Capabilities {
        os: "linux",
        dns_backend: backend.name().to_string(),
        per_interface: backend.per_interface(),
        supports_ipv6_dns: true,
        privileged: privilege::available(),
        warning: backend.warning(),
    }
}
