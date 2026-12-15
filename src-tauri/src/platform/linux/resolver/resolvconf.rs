//! `resolvconf` / `openresolv`.
//!
//! Interfaces register their servers under a record name, conventionally
//! `<interface>.<program>`, and resolvconf merges every registered record into
//! `/etc/resolv.conf`. Registration is per-interface, but the result is one global
//! resolver list, so this backend reports itself as system-wide.
//!
//! systemd ships a `resolvconf` command that is a symlink to `resolvectl`. That is not
//! this — it is a compatibility shim in front of systemd-resolved, and treating it as an
//! independent backend would configure a resolver that may not be in the resolution path
//! at all. [`is_active`] rejects it explicitly.

use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use log::debug;

use super::{run, DnsView, Link, ResolverBackend};
use crate::error::{AppError, AppResult};

pub struct Resolvconf;

/// The record suffix registered with resolvconf. Distinctive so that a leftover record
/// is recognisably ours and can never be confused with the network stack's own.
const RECORD: &str = "betterdnsjumper";

pub fn is_active() -> bool {
    real_resolvconf().is_some()
}

/// Finds a `resolvconf` that is not systemd's `resolvectl` shim.
fn real_resolvconf() -> Option<PathBuf> {
    for candidate in [
        "/sbin/resolvconf",
        "/usr/sbin/resolvconf",
        "/usr/bin/resolvconf",
    ] {
        let path = Path::new(candidate);
        if !path.exists() {
            continue;
        }
        // `canonicalize` follows the symlink chain, which is what exposes the shim:
        // /usr/bin/resolvconf -> resolvectl.
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if resolved.file_name().is_some_and(|n| n == "resolvectl") {
            debug!("Ignoring {}: it is systemd's resolvectl shim", candidate);
            continue;
        }
        return Some(path.to_path_buf());
    }
    None
}

impl ResolverBackend for Resolvconf {
    fn name(&self) -> &'static str {
        "resolvconf"
    }

    fn per_interface(&self) -> bool {
        false
    }

    fn read(&self) -> AppResult<DnsView> {
        Ok(DnsView::Global(super::resolv_file::read_nameservers(
            "/etc/resolv.conf",
        )))
    }

    fn set(&self, link: &Link, servers: &[IpAddr]) -> AppResult<()> {
        let program = real_resolvconf().ok_or_else(|| {
            AppError::io_like("Applying DNS", "resolvconf is no longer installed.")
        })?;

        let record = format!("{}.{}", link.name, RECORD);
        let body: String = servers
            .iter()
            .map(|ip| format!("nameserver {}\n", ip))
            .collect();

        // resolvconf reads the record body from stdin, so this cannot go through the
        // shared `run` helper.
        let mut child = Command::new(&program)
            .args(["-a", &record])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| AppError::io("Running resolvconf -a", e))?;

        child
            .stdin
            .take()
            .ok_or_else(|| AppError::io_like("Running resolvconf -a", "stdin was not available"))?
            .write_all(body.as_bytes())
            .map_err(|e| AppError::io("Writing the resolvconf record", e))?;

        let output = child
            .wait_with_output()
            .map_err(|e| AppError::io("Waiting for resolvconf", e))?;
        if output.status.success() {
            return Ok(());
        }
        Err(AppError::io_like(
            format!("resolvconf -a {}", record),
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }

    fn revert(&self, link: &Link) -> AppResult<()> {
        let program = real_resolvconf().ok_or_else(|| {
            AppError::io_like("Restoring DNS", "resolvconf is no longer installed.")
        })?;
        let record = format!("{}.{}", link.name, RECORD);
        run(&program.to_string_lossy(), &["-d", &record]).map(|_| ())
    }

    fn flush_cache(&self) -> AppResult<()> {
        // resolvconf only writes the file; whether anything caches is up to whatever is
        // listed in it. `nscd` is the one cache common enough to be worth clearing.
        flush_nscd()
    }

    fn warning(&self) -> Option<String> {
        Some(
            "This system uses resolvconf, which keeps one DNS configuration for the \
             whole machine. Changes apply to every network connection, not just the \
             selected interface."
                .to_string(),
        )
    }
}

/// Clears the `nscd` host cache if `nscd` is installed and running.
///
/// Absence is the normal case on a modern desktop, and is not a failure.
pub(crate) fn flush_nscd() -> AppResult<()> {
    if !Path::new("/usr/sbin/nscd").exists() && !Path::new("/usr/bin/nscd").exists() {
        debug!("No resolver cache to flush on this system");
        return Ok(());
    }
    match run("nscd", &["-i", "hosts"]) {
        Ok(_) => Ok(()),
        // nscd exits non-zero when it is installed but not running, which is not
        // something the user needs to hear about.
        Err(e) => {
            debug!("nscd -i hosts did not succeed: {}", e);
            Ok(())
        }
    }
}
