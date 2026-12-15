//! Windows backend: Win32 IP Helper, SetupAPI, and a WMI fallback.
//!
//! See `crate::platform` for the API this implements and for the shared logic that
//! deliberately does not live here.

pub mod adapters;
pub mod device;
pub mod dns_legacy;
pub mod dns_settings;
pub mod notify;

use std::net::IpAddr;

use log::{debug, error, warn};

use crate::error::{AppError, AppResult};
use crate::platform::types::Family;
use crate::platform::{configured_dns_snapshot, dns_restored, Capabilities, ProxySockets};

pub use adapters::{best_interface_index, list_interfaces};
pub use dns_settings::{set_interface_dns, supports_ipv6_dns};

// `DnsFlushResolverCache` is an undocumented dnsapi.dll export — it isn't part of the
// official Win32 metadata windows-rs generates from, so it can't be reached through the
// generated bindings the way the rest of the DNS surface is. This is the sole remaining
// hand-written `extern` block in the codebase.
#[link(name = "dnsapi")]
extern "system" {
    fn DnsFlushResolverCache() -> i32;
}

/// Flushes the system resolver cache.
pub fn flush_dns_cache() -> AppResult<()> {
    // Undocumented export: returns non-zero on success, and does not set last-error in
    // a documented way, so there is no code worth reporting back.
    let result = unsafe { DnsFlushResolverCache() };
    debug!("DnsFlushResolverCache returned {}", result);
    match result {
        1 => Ok(()),
        _ => Err(AppError::Internal(
            "Windows refused to flush the DNS resolver cache. Try running the app as administrator."
                .to_string(),
        )),
    }
}

/// Enables or disables a network adapter by interface index.
///
/// Goes through SetupAPI, the same mechanism Device Manager uses, which works back to
/// Windows 2000 and returns real Win32 error codes. The `Win32_NetworkAdapter.Enable()`
/// WMI call this replaced needed the WMI service running and a correctly initialized COM
/// apartment, and surfaced failures as opaque error strings.
///
/// Requires administrator rights; without them SetupAPI reports `ERROR_ACCESS_DENIED`,
/// which surfaces as a Win32 error with the system's own description.
pub fn set_interface_enabled(index: u32, enable: bool) -> AppResult<()> {
    let guid = dns_settings::interface_guid(index)?;
    device::set_adapter_enabled(guid, enable)
}

/// Nothing to do: Windows DNS is genuinely per-interface, so the shared per-interface
/// sweep in `crate::platform::clear_stale_doh_dns` finds everything on its own.
pub fn stale_cleanup() -> AppResult<()> {
    Ok(())
}

pub fn capabilities() -> Capabilities {
    let ipv6 = supports_ipv6_dns();
    Capabilities {
        os: "windows",
        dns_backend: if ipv6 {
            "Windows IP Helper".to_string()
        } else {
            "Windows WMI (legacy)".to_string()
        },
        per_interface: true,
        supports_ipv6_dns: ipv6,
        // The app ships a `requireAdministrator` manifest, so if it is running at all it
        // is elevated.
        privileged: true,
        warning: (!ipv6).then(|| {
            "This build of Windows predates IPv6 DNS configuration (10 build 18362), so \
             IPv6 queries cannot be redirected through the proxy."
                .to_string()
        }),
    }
}

/// Reverts one interface to its DHCP-provided DNS servers, escalating until it takes.
///
/// Returns whether the previously configured servers are actually gone.
///
/// Blocking on purpose: the exit handler has no async runtime, and leaving `127.0.0.2`
/// applied there is precisely the failure that strands a user with no working internet.
/// The async command wraps this in `spawn_blocking` so both paths share one
/// implementation — they diverged once before, and only the command got fixed.
///
/// Three mechanisms are tried in order, because they do not fail alike:
///
/// 1. `SetInterfaceDnsSettings` with a null `NameServer` — the documented spelling.
/// 2. The same call with an empty string. A null pointer appears to be ignored on some
///    systems even with `DNS_SETTING_NAMESERVER` set, so the call reports success while
///    the old servers stay exactly where they were.
/// 3. WMI's `SetDNSServerSearchOrder`, which this app used before the IP Helper
///    migration. IPv4-only, which is the family that matters — `127.0.0.2` is what
///    breaks name resolution when it is left behind.
pub fn restore_dhcp_dns_blocking(if_index: u32) -> bool {
    // Whatever is configured right now is what has to disappear. Snapshotting it works
    // for plain DNS too, where nothing points at the proxy and checking only for
    // 127.0.0.2 would report success without having changed anything at all.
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

    for family in [Family::V4, Family::V6] {
        if let Err(e) = dns_settings::set_interface_dns(if_index, family, &[]) {
            debug!(
                "Null-pointer clear failed for {:?} on interface {}: {}",
                family, if_index, e
            );
        }
    }
    if dns_restored(if_index, &applied) {
        return true;
    }

    warn!(
        "Interface {} unchanged after the null clear — retrying with an empty string",
        if_index
    );
    for family in [Family::V4, Family::V6] {
        if let Err(e) = dns_settings::clear_interface_dns_empty_string(if_index, family) {
            debug!(
                "Empty-string clear failed for {:?} on interface {}: {}",
                family, if_index, e
            );
        }
    }
    if dns_restored(if_index, &applied) {
        return true;
    }

    warn!(
        "Interface {} unchanged after both IP Helper forms — falling back to WMI",
        if_index
    );
    if let Err(e) = dns_legacy::set_interface_dns_wmi(if_index, Family::V4, &[]) {
        error!("WMI fallback failed on interface {}: {}", if_index, e);
    }
    dns_restored(if_index, &applied)
}

/// Binds the DNS proxy's listening sockets.
///
/// Windows needs no special handling: the app ships a `requireAdministrator` manifest,
/// so it is already elevated and port 53 is not privileged there in the way it is on
/// Unix. This exists to give the Linux backend — where the sockets have to come from a
/// helper process — something to be symmetrical with.
pub fn bind_proxy_sockets() -> AppResult<ProxySockets> {
    use std::net::{TcpListener, UdpSocket};

    use crate::platform::{PROXY_V4, PROXY_V6};

    let udp_v4 = UdpSocket::bind((PROXY_V4, 53)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            AppError::io_like(
                "Binding the DNS proxy to 127.0.0.2:53",
                "something else is already listening there.",
            )
        } else {
            AppError::io("Binding the DNS proxy to 127.0.0.2:53", e)
        }
    })?;

    // A DNS response larger than the UDP payload limit comes back truncated (TC=1), and
    // the client is then required to retry the same query over TCP. With no TCP listener
    // that retry hits a closed port and the lookup fails outright — which is how large
    // TXT/DNSKEY answers and some CDN responses were breaking.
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
            log::info!(
                "Not binding [::1]:53 — IPv6 DNS will not be redirected: {}",
                e
            );
        })
        .ok();

    let tcp_v6 = if udp_v6.is_some() {
        TcpListener::bind((PROXY_V6, 53))
            .map_err(|e| warn!("Bound UDP [::1]:53 but not TCP: {}", e))
            .ok()
    } else {
        None
    };

    Ok(ProxySockets {
        udp_v4,
        tcp_v4,
        udp_v6,
        tcp_v6,
    })
}
