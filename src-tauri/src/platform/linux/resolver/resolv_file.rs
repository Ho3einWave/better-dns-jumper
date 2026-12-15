//! Direct `/etc/resolv.conf` management — the last resort.
//!
//! Reached only when nothing else claims the file: no systemd-resolved stub, no
//! NetworkManager, no real resolvconf. That is a static or minimally-configured system,
//! where editing the file is exactly how DNS is meant to be configured.
//!
//! ## The stale-file problem
//!
//! Every other backend is per-link, so a leftover proxy pointer is found by walking the
//! interfaces. This one is not attached to any interface at all. If the app is killed
//! while `127.0.0.2` is written into the file, and the machine then boots with no
//! default route, the per-interface sweep has nothing to look at and the file keeps
//! pointing at a proxy that is not running — leaving the machine with no name resolution
//! and no obvious cause.
//!
//! [`ResolvFile::stale_cleanup`] exists for that case: it restores from the backup
//! whenever the file still carries this app's marker, regardless of interface state.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use log::{debug, info, warn};

use super::{parse_server, DnsView, Link, ResolverBackend};
use crate::error::{AppError, AppResult};

pub struct ResolvFile;

const RESOLV_CONF: &str = "/etc/resolv.conf";
const BACKUP_DIR: &str = "/var/lib/better-dns-jumper";
const BACKUP_NAME: &str = "resolv.conf.orig";

/// Written as the first line of any file this app generates, so a leftover file is
/// identifiable without guessing from its contents.
const MARKER: &str = "# Managed by Better DNS Jumper — the original is saved at";

fn backup_path() -> PathBuf {
    Path::new(BACKUP_DIR).join(BACKUP_NAME)
}

/// Reads the `nameserver` lines out of a resolv.conf-format file.
pub(crate) fn read_nameservers(path: impl AsRef<Path>) -> Vec<IpAddr> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("nameserver"))
        .filter_map(parse_server)
        .collect()
}

/// True when the live file was written by this app.
fn is_ours() -> bool {
    std::fs::read_to_string(RESOLV_CONF)
        .map(|text| text.starts_with(MARKER))
        .unwrap_or(false)
}

impl ResolverBackend for ResolvFile {
    fn name(&self) -> &'static str {
        "/etc/resolv.conf"
    }

    fn per_interface(&self) -> bool {
        false
    }

    fn read(&self) -> AppResult<DnsView> {
        Ok(DnsView::Global(read_nameservers(RESOLV_CONF)))
    }

    fn set(&self, _link: &Link, servers: &[IpAddr]) -> AppResult<()> {
        // Back up whatever is there now, but only the first time: a second `set` while
        // already active would otherwise overwrite the real backup with our own file and
        // make the original unrecoverable.
        let backup = backup_path();
        if !is_ours() {
            std::fs::create_dir_all(BACKUP_DIR)
                .map_err(|e| AppError::io(format!("Creating {}", BACKUP_DIR), e))?;
            // `copy` follows a symlink and reads the target's contents, which is what
            // should be preserved.
            std::fs::copy(RESOLV_CONF, &backup).map_err(|e| {
                AppError::io(
                    format!("Backing up {} to {}", RESOLV_CONF, backup.display()),
                    e,
                )
            })?;
            info!("Saved the original {} to {}", RESOLV_CONF, backup.display());
        }

        let mut body = format!("{} {}\n", MARKER, backup.display());
        for ip in servers {
            body.push_str(&format!("nameserver {}\n", ip));
        }
        write_resolv_conf(&body)
    }

    fn revert(&self, _link: &Link) -> AppResult<()> {
        let backup = backup_path();
        if !backup.exists() {
            // Nothing was ever backed up, so there is nothing to put back. Reporting
            // success is right: the caller's goal is "our servers are not applied", and
            // if we never wrote the file, they are not.
            debug!("No {} backup to restore", RESOLV_CONF);
            return Ok(());
        }

        let original = std::fs::read_to_string(&backup)
            .map_err(|e| AppError::io(format!("Reading {}", backup.display()), e))?;
        write_resolv_conf(&original)?;
        // Remove the backup only once it is safely back in place, so a failure part-way
        // through leaves the user something to recover from.
        if let Err(e) = std::fs::remove_file(&backup) {
            warn!("Could not remove {}: {}", backup.display(), e);
        }
        info!("Restored the original {}", RESOLV_CONF);
        Ok(())
    }

    fn flush_cache(&self) -> AppResult<()> {
        super::resolvconf::flush_nscd()
    }

    fn stale_cleanup(&self) -> AppResult<()> {
        if !is_ours() {
            return Ok(());
        }
        warn!(
            "{} was left behind by a previous run; restoring the original",
            RESOLV_CONF
        );
        self.revert(&Link {
            index: 0,
            name: String::new(),
        })
    }

    fn warning(&self) -> Option<String> {
        Some(
            "No network manager was detected, so DNS is configured by editing \
             /etc/resolv.conf directly. Changes apply to the whole machine, not just the \
             selected interface."
                .to_string(),
        )
    }
}

/// Replaces `/etc/resolv.conf` atomically.
///
/// Written to a temporary file in the same directory and renamed, so a reader never sees
/// a half-written resolver list — a truncated file during the write window would break
/// name resolution for every process on the machine.
///
/// The rename also replaces a symlink rather than writing through it. That is
/// deliberate: this backend is only chosen when nothing else manages the file, so a
/// symlink here points at something stale, and the original target is preserved in the
/// backup either way.
fn write_resolv_conf(body: &str) -> AppResult<()> {
    let temp = Path::new("/etc/.better-dns-jumper.resolv.conf.tmp");

    std::fs::write(temp, body).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            AppError::io_like(
                "Writing /etc/resolv.conf",
                "permission denied. This needs to run as root.",
            )
        } else {
            AppError::io("Writing the new /etc/resolv.conf", e)
        }
    })?;

    // resolv.conf is world-readable by convention and many resolvers depend on it.
    if let Err(e) = set_mode(temp, 0o644) {
        warn!("Could not set permissions on the new resolv.conf: {}", e);
    }

    std::fs::rename(temp, RESOLV_CONF).map_err(|e| {
        let _ = std::fs::remove_file(temp);
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            AppError::io_like(
                "Replacing /etc/resolv.conf",
                "permission denied. If the file is marked immutable, clear it with \
                 `chattr -i /etc/resolv.conf` and try again.",
            )
        } else {
            AppError::io("Replacing /etc/resolv.conf", e)
        }
    })
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_only_nameserver_lines() {
        let mut file = tempfile();
        writeln!(file.as_file_mut(), "# a comment").unwrap();
        writeln!(file.as_file_mut(), "search example.com").unwrap();
        writeln!(file.as_file_mut(), "nameserver 1.1.1.1").unwrap();
        writeln!(file.as_file_mut(), "nameserver 2606:4700:4700::1111").unwrap();
        writeln!(file.as_file_mut(), "options edns0").unwrap();

        assert_eq!(
            read_nameservers(file.path()),
            vec![
                "1.1.1.1".parse::<IpAddr>().unwrap(),
                "2606:4700:4700::1111".parse().unwrap()
            ]
        );
    }

    #[test]
    fn reads_scoped_link_local_servers() {
        // NetworkManager writes the router's link-local address with its scope; the
        // scope is not part of the address the app compares against.
        let mut file = tempfile();
        writeln!(
            file.as_file_mut(),
            "nameserver fe80::e626:8bff:fe8b:5ad%wlp1s0"
        )
        .unwrap();

        assert_eq!(
            read_nameservers(file.path()),
            vec!["fe80::e626:8bff:fe8b:5ad".parse::<IpAddr>().unwrap()]
        );
    }

    #[test]
    fn a_missing_file_reads_as_empty() {
        assert!(read_nameservers("/nonexistent/resolv.conf").is_empty());
    }

    fn tempfile() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().expect("could not create a temporary file")
    }
}
