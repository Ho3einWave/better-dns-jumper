//! systemd-resolved, driven through `resolvectl`.
//!
//! This is the only Linux resolver with a true per-interface DNS API, so it is the one
//! backend whose behaviour matches the Windows build exactly: `resolvectl dns <link>`
//! corresponds to `SetInterfaceDnsSettings`, and `resolvectl revert <link>` to reverting
//! an interface to its DHCP-supplied servers.
//!
//! Changes are runtime-only and are undone when the link reactivates. That is a
//! difference from Windows worth knowing but not worth fighting: a stale pointer at a
//! proxy that is no longer running disappears by itself on reconnect.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;

use log::debug;

use super::{parse_server, run, DnsView, Link, ResolverBackend};
use crate::error::AppResult;

pub struct Resolved;

/// True when systemd-resolved is what `getaddrinfo` actually reaches.
///
/// Deliberately not "is systemd-resolved running": a machine can run resolved while
/// NetworkManager writes the real upstream servers straight into `/etc/resolv.conf`, in
/// which case resolved is idle and configuring it changes nothing observable. Its stub
/// listener address appearing in the file is the proof that queries go through it.
pub fn is_active() -> bool {
    if !has_resolvectl() {
        return false;
    }
    // Reading follows the symlink, so this covers both the symlinked stub-resolv.conf
    // and a copy of it.
    match std::fs::read_to_string("/etc/resolv.conf") {
        Ok(text) => text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("nameserver "))
            .filter_map(parse_server)
            .any(|ip| ip == IpAddr::from([127, 0, 0, 53])),
        Err(e) => {
            debug!("Could not read /etc/resolv.conf: {}", e);
            false
        }
    }
}

fn has_resolvectl() -> bool {
    [
        "/usr/bin/resolvectl",
        "/bin/resolvectl",
        "/usr/sbin/resolvectl",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

impl ResolverBackend for Resolved {
    fn name(&self) -> &'static str {
        "systemd-resolved"
    }

    fn per_interface(&self) -> bool {
        true
    }

    fn read(&self) -> AppResult<DnsView> {
        Ok(DnsView::PerLink(parse_link_dns(&run(
            "resolvectl",
            &["dns"],
        )?)))
    }

    fn set(&self, link: &Link, servers: &[IpAddr]) -> AppResult<()> {
        let mut args = vec!["dns", link.name.as_str()];
        let rendered: Vec<String> = servers.iter().map(|ip| ip.to_string()).collect();
        args.extend(rendered.iter().map(|s| s.as_str()));
        run("resolvectl", &args).map(|_| ())
    }

    fn revert(&self, link: &Link) -> AppResult<()> {
        run("resolvectl", &["revert", link.name.as_str()]).map(|_| ())
    }

    fn flush_cache(&self) -> AppResult<()> {
        run("resolvectl", &["flush-caches"]).map(|_| ())
    }
}

/// Parses `resolvectl dns`, which lists every link in one shot:
///
/// ```text
/// Global: 192.168.1.1
/// Link 2 (wlp1s0): 1.1.1.1 1.0.0.1
/// Link 4 (docker0):
/// ```
///
/// One invocation for the whole table matters — this feeds interface enumeration, which
/// the UI polls every few seconds.
fn parse_link_dns(output: &str) -> HashMap<u32, Vec<IpAddr>> {
    let mut map = HashMap::new();

    for line in output.lines() {
        let Some(rest) = line.trim().strip_prefix("Link ") else {
            continue;
        };
        let Some((index, rest)) = rest.split_once(' ') else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        // Split on `):` rather than `): ` — a link with no DNS of its own is printed as
        // `Link 4 (docker0):` with nothing, not even a space, after the colon.
        let Some((_, servers)) = rest.split_once("):") else {
            continue;
        };

        map.insert(
            index,
            servers
                .split_whitespace()
                .filter_map(parse_server)
                .collect(),
        );
    }

    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_link_table() {
        let output = "\
Global: 192.168.1.1
Link 4 (docker0):
Link 2 (wlp1s0): 1.1.1.1 1.0.0.1
Link 45 (throne-tun): 172.19.0.2
";
        let map = parse_link_dns(output);

        assert_eq!(
            map.get(&2),
            Some(&vec![
                "1.1.1.1".parse().unwrap(),
                "1.0.0.1".parse().unwrap()
            ])
        );
        assert_eq!(map.get(&45), Some(&vec!["172.19.0.2".parse().unwrap()]));
        // A link with no DNS is present but empty, which is different from absent.
        assert_eq!(map.get(&4), Some(&Vec::new()));
        // The Global line is not a link and must not become one.
        assert_eq!(map.len(), 3);
    }

    #[test]
    fn a_link_with_no_dns_is_present_but_empty() {
        // systemd prints `Link 4 (docker0):` with nothing after the colon. That link
        // must still appear, so callers can tell "configured with nothing" apart from
        // "not reported at all".
        let map = parse_link_dns("Link 4 (docker0):\n");
        assert_eq!(map.get(&4), Some(&Vec::new()));
    }
}
