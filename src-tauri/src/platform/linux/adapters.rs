//! Network interface enumeration from `/sys/class/net`, `getifaddrs`, and `/proc/net`.
//!
//! The Windows backend gets all of this from two IP Helper calls. Linux has no single
//! equivalent, so it is assembled from four sources:
//!
//! - **`/sys/class/net/<if>/`** — index, link flags, operational state, MAC, ARPHRD type
//! - **`getifaddrs(3)`** — the assigned IPv4/IPv6 addresses
//! - **`/proc/net/route`, `/proc/net/ipv6_route`** — default gateways
//! - **the resolver backend** — configured DNS servers (see `super::resolver`)
//!
//! Everything here is unprivileged: enumeration never needs the helper.

use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::Path;

use log::{debug, info, warn};

use crate::error::{AppError, AppResult};
use crate::platform::types::{
    is_usable, is_usable_adapter, NetworkInterface, IF_TYPE_ETHERNET, IF_TYPE_IEEE80211,
    IF_TYPE_OTHER, IF_TYPE_PPP, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
};

const SYS_CLASS_NET: &str = "/sys/class/net";

// Link flags from <linux/if.h>. `/sys/class/net/<if>/flags` holds these as hex.
//
// Only IFF_UP is read here. The kernel masks IFF_RUNNING out of the sysfs `flags`
// attribute, so it always reads as clear and is useless as a liveness signal — the
// `carrier` attribute is what actually answers that question.
const IFF_UP: u32 = 0x1;

/// Lists all network interfaces with their current addresses, gateways, DNS servers,
/// and administrative state.
pub fn list_interfaces() -> AppResult<Vec<NetworkInterface>> {
    let addresses = read_addresses();
    let routes = read_default_routes();
    let dns = super::resolver::read_dns_servers();

    let entries = fs::read_dir(SYS_CLASS_NET)
        .map_err(|e| AppError::io(format!("Listing {}", SYS_CLASS_NET), e))?;

    let mut interfaces = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        match read_interface(&name, &addresses, &routes) {
            Some(iface) => interfaces.push(iface),
            None => debug!("Skipping {}: no usable sysfs entry", name),
        }
    }

    // The DNS list is attached last because where it comes from depends on the resolver.
    // A per-link resolver (systemd-resolved) answers per interface; a global one has a
    // single list for the machine, which is reported only on the interface that owns the
    // default route. Repeating one global list on every adapter would make the UI look
    // like each of them had been configured separately.
    let default_route_index = routes
        .iter()
        .find(|(_, r)| r.is_default)
        .map(|(name, _)| name.clone())
        .and_then(|name| {
            interfaces
                .iter()
                .find(|i| i.name == name)
                .map(|i| i.interface_index)
        });

    for iface in &mut interfaces {
        iface.dns_servers = match &dns {
            super::resolver::DnsView::PerLink(map) => map
                .get(&iface.interface_index)
                .map(|servers| servers.iter().map(|ip| ip.to_string()).collect())
                .unwrap_or_default(),
            super::resolver::DnsView::Global(servers) => {
                if Some(iface.interface_index) == default_route_index {
                    servers.iter().map(|ip| ip.to_string()).collect()
                } else {
                    Vec::new()
                }
            }
        };
    }

    interfaces.sort_by_key(|i| i.interface_index);
    Ok(interfaces)
}

fn read_interface(
    name: &str,
    addresses: &HashMap<String, Vec<IpAddr>>,
    routes: &HashMap<String, DefaultRoute>,
) -> Option<NetworkInterface> {
    let dir = Path::new(SYS_CLASS_NET).join(name);

    // No index means this is not a real link — skip rather than defaulting to 0, which
    // is the frontend's "Auto" sentinel and would masquerade as a real interface.
    let interface_index: u32 = read_trimmed(dir.join("ifindex"))?.parse().ok()?;

    let flags = read_trimmed(dir.join("flags"))
        .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    let operstate = read_trimmed(dir.join("operstate")).unwrap_or_default();

    // `operstate` is the honest answer for anything with a real link, but virtual
    // interfaces — loopback, tun devices, some VPN links — never leave "unknown", and
    // treating that as down would hide them from the UI while they are carrying traffic.
    // `carrier` is what distinguishes the two: it reads 1 on a usable link and errors out
    // entirely on one that is administratively down.
    let is_up = match operstate.as_str() {
        "up" => true,
        "unknown" => read_trimmed(dir.join("carrier")).as_deref() == Some("1"),
        _ => false,
    };

    let mac = read_trimmed(dir.join("address"))
        .map(|m| m.to_uppercase())
        .filter(|m| !m.is_empty() && m != "00:00:00:00:00:00");

    let arphrd: u32 = read_trimmed(dir.join("type"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let is_wireless = dir.join("wireless").exists() || dir.join("phy80211").exists();

    Some(NetworkInterface {
        interface_index,
        // Linux has one index per link; Windows tracks the IPv6 stack separately.
        ipv6_interface_index: interface_index,
        name: name.to_string(),
        description: describe(&dir, name, is_wireless),
        mac_address: mac,
        if_type: iana_if_type(arphrd, is_wireless),
        is_up,
        // The Linux equivalent of "the user turned this adapter off" is the absence of
        // IFF_UP: the link exists but has been administratively brought down.
        is_admin_disabled: flags & IFF_UP == 0,
        ip_addresses: addresses
            .get(name)
            .map(|ips| ips.iter().map(|ip| ip.to_string()).collect())
            .unwrap_or_default(),
        gateways: routes
            .get(name)
            .map(|r| r.gateways.iter().map(|ip| ip.to_string()).collect())
            .unwrap_or_default(),
        dns_servers: Vec::new(), // filled in by list_interfaces()
    })
}

/// Builds the closest thing Linux offers to Windows' adapter description.
///
/// There is no vendor-supplied friendly name without a PCI/USB ID database, so this uses
/// the bound driver for physical devices and the kernel's own `DEVTYPE` for virtual ones
/// (`bridge`, `vlan`, `wireguard`, …), which is what the user would see in `ip -d link`.
fn describe(dir: &Path, name: &str, is_wireless: bool) -> String {
    let driver = fs::read_link(dir.join("device/driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));

    if let Some(driver) = driver {
        return if is_wireless {
            format!("{} wireless adapter", driver)
        } else {
            format!("{} network adapter", driver)
        };
    }

    let devtype = read_trimmed(dir.join("uevent")).and_then(|text| {
        text.lines()
            .find_map(|line| line.strip_prefix("DEVTYPE=").map(|s| s.to_string()))
    });
    match devtype {
        Some(kind) => format!("{} interface", kind),
        None if name == "lo" => "Loopback interface".to_string(),
        None => "Virtual interface".to_string(),
    }
}

/// Maps the kernel's `ARPHRD_*` hardware type onto the IANA ifType the rest of the app
/// (and the Windows backend) speaks.
///
/// Wireless is detected from sysfs rather than from `ARPHRD_IEEE80211`, because most
/// Wi-Fi drivers present themselves as `ARPHRD_ETHER` and would otherwise be
/// indistinguishable from a wired NIC.
fn iana_if_type(arphrd: u32, is_wireless: bool) -> u32 {
    // ARPHRD values from <linux/if_arp.h>.
    const ARPHRD_ETHER: u32 = 1;
    const ARPHRD_PPP: u32 = 512;
    const ARPHRD_TUNNEL: u32 = 768;
    const ARPHRD_TUNNEL6: u32 = 769;
    const ARPHRD_SIT: u32 = 776;
    const ARPHRD_IPGRE: u32 = 778;
    const ARPHRD_LOOPBACK: u32 = 772;
    const ARPHRD_IEEE80211: u32 = 801;
    const ARPHRD_NONE: u32 = 0xFFFE;

    if is_wireless {
        return IF_TYPE_IEEE80211;
    }
    match arphrd {
        ARPHRD_LOOPBACK => IF_TYPE_SOFTWARE_LOOPBACK,
        ARPHRD_ETHER => IF_TYPE_ETHERNET,
        ARPHRD_IEEE80211 => IF_TYPE_IEEE80211,
        ARPHRD_PPP => IF_TYPE_PPP,
        // ARPHRD_NONE covers tun/WireGuard, which are tunnels for our purposes: they
        // must never be auto-selected, exactly like Teredo and 6to4 on Windows.
        ARPHRD_TUNNEL | ARPHRD_TUNNEL6 | ARPHRD_SIT | ARPHRD_IPGRE | ARPHRD_NONE => IF_TYPE_TUNNEL,
        _ => IF_TYPE_OTHER,
    }
}

/// Picks the interface the kernel would route internet traffic over.
///
/// Probes IPv4 first, then IPv6, and validates the answer against the interface list.
/// Both traps the Windows implementation hit apply here too: probing IPv6 first can pick
/// a tunnel on a machine with no native IPv6, and a route can point at something that is
/// down or synthetic, so the answer is checked before it is trusted.
///
/// The destinations are only routing probes — a `connect()` on a UDP socket sends
/// nothing, it just asks the kernel to pick a source address. They are well-known public
/// resolver addresses purely because they are guaranteed to be off-link.
pub fn best_interface_index() -> AppResult<u32> {
    let candidates: [IpAddr; 2] = [
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)),
    ];

    // If enumeration fails we cannot validate, so accept the raw routing answer rather
    // than refusing to pick anything at all.
    let interfaces = list_interfaces().unwrap_or_default();

    let mut unvalidated: Option<u32> = None;
    for dest in candidates {
        if let Some(index) = best_interface_for(dest, &interfaces) {
            if interfaces.is_empty() || is_usable_adapter(&interfaces, index) {
                // Logged at info, not debug: release builds log at info, and "which
                // adapter did Auto pick" is the first question when DNS is applied to
                // the wrong one.
                let name = interfaces
                    .iter()
                    .find(|i| i.interface_index == index)
                    .map(|i| i.name.as_str())
                    .unwrap_or("unknown");
                info!(
                    "Auto-selected interface {} ({}) via {} routing probe",
                    index,
                    name,
                    if dest.is_ipv4() { "IPv4" } else { "IPv6" }
                );
                return Ok(index);
            }
            warn!(
                "Routing probe to {} chose interface {}, which is not a usable adapter — ignoring",
                dest, index
            );
            unvalidated.get_or_insert(index);
        }
    }

    // The probe fails on a machine with no route at all, which is also when
    // `/proc/net/route` still names the interface a default route was configured on.
    let routes = read_default_routes();
    if let Some(iface) = routes
        .iter()
        .filter(|(_, r)| r.is_default)
        .filter_map(|(name, _)| interfaces.iter().find(|i| &i.name == name))
        .find(|i| is_usable(i))
    {
        warn!(
            "Falling back to interface {} ({}) from the routing table",
            iface.interface_index, iface.name
        );
        return Ok(iface.interface_index);
    }

    // Next: the first interface that is up, real, and has a default gateway — which is
    // what "connected to a network" means.
    if let Some(iface) = interfaces
        .iter()
        .find(|i| is_usable(i) && !i.gateways.is_empty())
    {
        warn!(
            "Falling back to interface {} ({}) by gateway",
            iface.interface_index, iface.name
        );
        return Ok(iface.interface_index);
    }

    // Last resort: whatever the routing probe said, even though it looked synthetic.
    if let Some(index) = unvalidated {
        warn!(
            "Falling back to unvalidated routing result, interface {}",
            index
        );
        return Ok(index);
    }

    // No route to the internet at all — a disconnected machine, not a bug. The caller
    // turns this into an actionable message.
    Err(AppError::NoActiveInterface)
}

/// Asks the kernel which source address it would use to reach `dest`, then maps that
/// address back to an interface.
///
/// This is the portable equivalent of `GetBestInterfaceEx`: `connect()` on a UDP socket
/// performs a route lookup and binds a source address without emitting a packet.
fn best_interface_for(dest: IpAddr, interfaces: &[NetworkInterface]) -> Option<u32> {
    let bind: SocketAddr = if dest.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.connect(SocketAddr::new(dest, 53)).ok()?;
    let source = socket.local_addr().ok()?.ip();

    interfaces
        .iter()
        .find(|i| i.ip_addresses.iter().any(|a| a == &source.to_string()))
        .map(|i| i.interface_index)
}

/// Looks up an interface's kernel name, which is what the resolver and netlink helpers
/// address it by. Linux tools take names where Windows takes indices.
pub fn interface_name(if_index: u32) -> AppResult<String> {
    // `if_indextoname` is the direct answer and avoids a directory scan, but it needs a
    // 16-byte buffer the caller owns.
    let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
    let ptr = unsafe { libc::if_indextoname(if_index, buf.as_mut_ptr()) };
    if ptr.is_null() {
        return Err(AppError::InterfaceNotFound(if_index));
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    Ok(name)
}

/// Resolves a kernel interface name to its index.
///
/// Returns `None` for a name the kernel does not know, which is not an error: `nmcli`
/// reports virtual entries such as `p2p-dev-wlp1s0` that have no link of their own.
pub fn interface_name_to_index(name: &str) -> Option<u32> {
    let c_name = std::ffi::CString::new(name).ok()?;
    // `if_nametoindex` returns 0 for an unknown name, and 0 is also the frontend's
    // "Auto" sentinel — so it must never be passed through as a real index.
    match unsafe { libc::if_nametoindex(c_name.as_ptr()) } {
        0 => None,
        index => Some(index),
    }
}

/// Reads every assigned IPv4/IPv6 address, grouped by interface name.
fn read_addresses() -> HashMap<String, Vec<IpAddr>> {
    let mut map: HashMap<String, Vec<IpAddr>> = HashMap::new();

    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            warn!(
                "getifaddrs failed: {}; interface addresses will be missing",
                std::io::Error::last_os_error()
            );
            return map;
        }

        let mut cur = list;
        while !cur.is_null() {
            let entry = &*cur;
            cur = entry.ifa_next;

            if entry.ifa_name.is_null() || entry.ifa_addr.is_null() {
                continue;
            }
            let name = CStr::from_ptr(entry.ifa_name)
                .to_string_lossy()
                .into_owned();

            // `sa_family` is the only field guaranteed present before the cast; anything
            // that is not IP (AF_PACKET link-layer entries, most notably) is skipped.
            let ip = match (*entry.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let sin = entry.ifa_addr as *const libc::sockaddr_in;
                    Some(IpAddr::V4(Ipv4Addr::from(
                        (*sin).sin_addr.s_addr.to_ne_bytes(),
                    )))
                }
                libc::AF_INET6 => {
                    let sin6 = entry.ifa_addr as *const libc::sockaddr_in6;
                    Some(IpAddr::V6(Ipv6Addr::from((*sin6).sin6_addr.s6_addr)))
                }
                _ => None,
            };
            if let Some(ip) = ip {
                map.entry(name).or_default().push(ip);
            }
        }

        libc::freeifaddrs(list);
    }

    map
}

#[derive(Debug, Default, Clone)]
struct DefaultRoute {
    gateways: Vec<IpAddr>,
    is_default: bool,
}

/// Parses the kernel routing tables for per-interface default gateways.
fn read_default_routes() -> HashMap<String, DefaultRoute> {
    let mut map: HashMap<String, DefaultRoute> = HashMap::new();
    read_ipv4_routes(&mut map);
    read_ipv6_routes(&mut map);
    map
}

/// `/proc/net/route`, whose columns are:
/// `Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT`
///
/// Addresses are hex in *host* byte order, so parsing as `u32` and taking the native
/// bytes yields the octets in the right order on either endianness.
fn read_ipv4_routes(map: &mut HashMap<String, DefaultRoute>) {
    let Ok(text) = fs::read_to_string("/proc/net/route") else {
        return;
    };
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let (iface, destination, gateway) = (cols[0], cols[1], cols[2]);
        // A destination of 0.0.0.0 is the default route; anything else is a subnet route
        // and has no gateway worth showing.
        if destination != "00000000" {
            continue;
        }
        let Ok(raw) = u32::from_str_radix(gateway, 16) else {
            continue;
        };
        if raw == 0 {
            continue;
        }
        let entry = map.entry(iface.to_string()).or_default();
        entry
            .gateways
            .push(IpAddr::V4(Ipv4Addr::from(raw.to_ne_bytes())));
        entry.is_default = true;
    }
}

/// `/proc/net/ipv6_route`, whose columns are:
/// `dest destPrefixLen src srcPrefixLen nextHop metric refCnt use flags devName`
///
/// Unlike the IPv4 table these are plain big-endian hex strings.
fn read_ipv6_routes(map: &mut HashMap<String, DefaultRoute>) {
    let Ok(text) = fs::read_to_string("/proc/net/ipv6_route") else {
        return;
    };
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let (dest, prefix_len, next_hop, iface) = (cols[0], cols[1], cols[4], cols[9]);
        // ::/0 is the default route: an all-zero destination with a zero prefix length.
        if prefix_len != "00" || dest.bytes().any(|b| b != b'0') {
            continue;
        }
        let Some(gateway) = parse_hex_ipv6(next_hop) else {
            continue;
        };
        if gateway.is_unspecified() {
            continue;
        }
        let entry = map.entry(iface.to_string()).or_default();
        entry.gateways.push(IpAddr::V6(gateway));
        entry.is_default = true;
    }
}

fn parse_hex_ipv6(hex: &str) -> Option<Ipv6Addr> {
    if hex.len() != 32 {
        return None;
    }
    let mut octets = [0u8; 16];
    for (i, octet) in octets.iter_mut().enumerate() {
        *octet = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Ipv6Addr::from(octets))
}

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}
