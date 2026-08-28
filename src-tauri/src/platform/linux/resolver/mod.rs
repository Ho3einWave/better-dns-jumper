//! Detecting and driving whatever manages DNS on this machine.
//!
//! Windows has one DNS configuration API. Linux has four common arrangements, and which
//! one is authoritative is a property of the running system, not of the distribution:
//!
//! | Backend | Detected by | Per-interface? |
//! |---|---|---|
//! | [`resolved`] | `/etc/resolv.conf` points at the `127.0.0.53` stub | yes |
//! | [`network_manager`] | NetworkManager is running and generated `/etc/resolv.conf` | yes |
//! | [`resolvconf`] | a real `resolvconf` binary (not systemd's shim) is installed | in name only |
//! | [`resolv_file`] | nothing else claimed the file | no |
//!
//! ## Why detection looks at `/etc/resolv.conf` rather than at running services
//!
//! systemd-resolved being active is not sufficient, and assuming otherwise produces a
//! change that appears to succeed and does nothing. A very common desktop setup runs
//! resolved *and* has NetworkManager write `/etc/resolv.conf` directly with the real
//! upstream servers — resolved is running but is not in the resolution path at all, so
//! `resolvectl dns` would update a resolver that glibc never consults.
//!
//! The file is the ground truth for where `getaddrinfo` actually sends queries, so that
//! is what detection reads.

pub mod network_manager;
pub mod resolv_file;
pub mod resolvconf;
pub mod resolved;

use std::collections::HashMap;
use std::net::IpAddr;
use std::process::Command;
use std::sync::OnceLock;

use log::{debug, info, warn};

use crate::error::{AppError, AppResult};

/// The interface a DNS change applies to. Linux tools address links by name; the index
/// is carried alongside because that is what the rest of the app and the frontend use.
#[derive(Debug, Clone)]
pub struct Link {
    pub index: u32,
    pub name: String,
}

/// How the active backend reports configured DNS servers.
///
/// The distinction is not cosmetic: a global backend cannot say which interface a server
/// belongs to, so the caller must decide where to display it rather than inventing a
/// per-interface answer.
pub enum DnsView {
    PerLink(HashMap<u32, Vec<IpAddr>>),
    Global(Vec<IpAddr>),
}

pub trait ResolverBackend: Send + Sync {
    /// Short name shown in the UI and in log lines.
    fn name(&self) -> &'static str;

    /// False when a change applies to the whole machine rather than one interface.
    fn per_interface(&self) -> bool;

    fn read(&self) -> AppResult<DnsView>;

    /// Points `link` at `servers`. The list is the complete desired set for both address
    /// families — Linux resolvers do not separate them the way Windows does.
    fn set(&self, link: &Link, servers: &[IpAddr]) -> AppResult<()>;

    /// Returns `link` to whatever the network configuration would give it normally.
    fn revert(&self, link: &Link) -> AppResult<()>;

    fn flush_cache(&self) -> AppResult<()>;

    /// Cleans up state that is not attached to any interface. Only the file backend
    /// needs this; see [`resolv_file`].
    fn stale_cleanup(&self) -> AppResult<()> {
        Ok(())
    }

    /// A caveat the UI should show before the user relies on this backend.
    fn warning(&self) -> Option<String> {
        None
    }
}

static BACKEND: OnceLock<Box<dyn ResolverBackend>> = OnceLock::new();

/// The resolver backend for this machine, detected once per process.
pub fn backend() -> &'static dyn ResolverBackend {
    &**BACKEND.get_or_init(|| {
        let detected = detect();
        info!(
            "DNS backend: {} ({} DNS)",
            detected.name(),
            if detected.per_interface() {
                "per-interface"
            } else {
                "system-wide"
            }
        );
        if let Some(warning) = detected.warning() {
            warn!("{}", warning);
        }
        detected
    })
}

fn detect() -> Box<dyn ResolverBackend> {
    if resolved::is_active() {
        return Box::new(resolved::Resolved);
    }
    if network_manager::is_active() {
        return Box::new(network_manager::NetworkManager);
    }
    if resolvconf::is_active() {
        return Box::new(resolvconf::Resolvconf);
    }
    Box::new(resolv_file::ResolvFile)
}

/// Reads the configured DNS servers, in whichever shape the backend can report them.
///
/// Never fails: this feeds interface enumeration, which the UI polls, and a transient
/// read error should show an empty list rather than break the whole interface list.
pub fn read_dns_servers() -> DnsView {
    match backend().read() {
        Ok(view) => view,
        Err(e) => {
            debug!(
                "Could not read DNS servers from {}: {}",
                backend().name(),
                e
            );
            DnsView::Global(Vec::new())
        }
    }
}

/// Runs a command and returns its stdout, turning a non-zero exit into an `AppError`
/// that carries whatever the tool printed on stderr.
///
/// Every Linux backend drives a system tool rather than a library. That is deliberate:
/// `resolvectl` and `nmcli` are the supported, stable interfaces to resolved and
/// NetworkManager, they handle polkit authorization on their own, and reimplementing
/// their D-Bus calls would add an async D-Bus stack to a code path that has to run from
/// a blocking exit handler.
pub(crate) fn run(program: &str, args: &[&str]) -> AppResult<String> {
    debug!("Running {} {}", program, args.join(" "));
    let output = Command::new(program).args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AppError::io_like(
                format!("Running {}", program),
                format!("{} is not installed on this system.", program),
            )
        } else {
            AppError::io(format!("Running {}", program), e)
        }
    })?;

    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(AppError::io_like(
        format!("{} {}", program, args.join(" ")),
        if stderr.is_empty() {
            format!("exited with {}", output.status)
        } else {
            stderr
        },
    ))
}

/// Parses one DNS server as the system tools print it.
///
/// `resolvectl` decorates servers with the port and the TLS name it would use —
/// `1.1.1.1:853#cloudflare-dns.com`, or `[2606:4700:4700::1111]:853` — none of which is
/// part of the address the rest of the app cares about.
pub(crate) fn parse_server(token: &str) -> Option<IpAddr> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    // Order matters. The `#tls-name` suffix can contain anything, and the `%scope`
    // suffix has to come off before any colon handling: `fe80::a:b:c%wlan0` would
    // otherwise be split at its last colon into `fe80::a:b`, which is itself a perfectly
    // valid — and completely wrong — IPv6 address.
    let token = token.split('#').next()?;
    let token = token.split('%').next()?;

    if let Ok(ip) = token.parse::<IpAddr>() {
        return Some(ip);
    }
    // `[v6]:port`
    if let Some(rest) = token.strip_prefix('[') {
        if let Some((inner, _)) = rest.split_once(']') {
            return inner.parse().ok();
        }
    }
    // `v4:port` — safe to split on the last colon only because a bare IPv6 literal was
    // already handled by the direct parse above.
    if let Some((host, _)) = token.rsplit_once(':') {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Some(ip);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_forms_system_tools_print() {
        let cases = [
            ("1.1.1.1", "1.1.1.1"),
            ("1.1.1.1:853#cloudflare-dns.com", "1.1.1.1"),
            ("2606:4700:4700::1111", "2606:4700:4700::1111"),
            ("[2606:4700:4700::1111]:853", "2606:4700:4700::1111"),
            (
                "fe80::e626:8bff:fe8b:5ad%wlp1s0",
                "fe80::e626:8bff:fe8b:5ad",
            ),
            ("192.168.1.1:5353", "192.168.1.1"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                parse_server(input),
                Some(expected.parse().unwrap()),
                "parsing {}",
                input
            );
        }
    }

    #[test]
    fn rejects_things_that_are_not_addresses() {
        for input in ["", "   ", "Global:", "not-an-address"] {
            assert_eq!(parse_server(input), None, "parsing {:?}", input);
        }
    }
}
