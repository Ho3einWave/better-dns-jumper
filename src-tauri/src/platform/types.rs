//! Platform-neutral types shared by the Windows and Linux backends.
//!
//! [`NetworkInterface`] crosses the IPC boundary to the frontend, so its field names are
//! part of the app's public shape — both backends fill the same struct rather than each
//! inventing its own and forcing the UI to branch on the OS.

use serde::Serialize;

/// One network interface, as both backends report it.
///
/// Windows fills this from `GetAdaptersAddresses` + `GetIfTable2`; Linux from
/// `/sys/class/net`, `getifaddrs`, and `/proc/net/route`.
#[derive(Debug, Clone, Serialize)]
pub struct NetworkInterface {
    pub interface_index: u32,
    /// Windows keeps a separate index for the IPv6 stack. Linux has one index per link,
    /// so the Linux backend sets this to the same value as `interface_index`.
    pub ipv6_interface_index: u32,
    pub name: String,
    pub description: String,
    pub mac_address: Option<String>,
    /// IANA ifType (RFC 1213). Windows reports this natively; the Linux backend maps
    /// `ARPHRD_*` onto it so [`is_usable`] and the frontend can stay platform-neutral.
    pub if_type: u32,
    pub is_up: bool,
    pub is_admin_disabled: bool,
    pub ip_addresses: Vec<String>,
    pub gateways: Vec<String>,
    pub dns_servers: Vec<String>,
}

/// The address family a DNS setting applies to.
///
/// Windows configures the two families through separate calls, which is why this exists
/// at all. Linux resolvers take one mixed list, so the Linux backend reads the current
/// list, swaps out the entries of the requested family, and writes the union back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    V4,
    V6,
}

impl Family {
    pub fn of(ip: &std::net::IpAddr) -> Self {
        if ip.is_ipv4() {
            Family::V4
        } else {
            Family::V6
        }
    }
}

// IANA ifType values for the adapter kinds that must never be auto-selected.
pub const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
pub const IF_TYPE_TUNNEL: u32 = 131;

// IANA ifType values the Linux backend maps onto; also useful to the frontend.
pub const IF_TYPE_OTHER: u32 = 1;
pub const IF_TYPE_ETHERNET: u32 = 6;
pub const IF_TYPE_PPP: u32 = 23;
pub const IF_TYPE_IEEE80211: u32 = 71;

/// True if this adapter is a plausible target for "Auto" — up, not turned off by the
/// user, and neither loopback nor a tunnel.
///
/// Tunnels are excluded because a machine with no native IPv6 still carries Teredo /
/// 6to4 / ISATAP pseudo-adapters (and on Linux, WireGuard / OpenVPN links), and a
/// routing probe will happily answer with one of those instead of the Wi-Fi adapter the
/// user actually browses through.
pub fn is_usable(iface: &NetworkInterface) -> bool {
    iface.is_up
        && !iface.is_admin_disabled
        && iface.if_type != IF_TYPE_SOFTWARE_LOOPBACK
        && iface.if_type != IF_TYPE_TUNNEL
}

pub fn is_usable_adapter(interfaces: &[NetworkInterface], index: u32) -> bool {
    interfaces
        .iter()
        .any(|i| i.interface_index == index && is_usable(i))
}
