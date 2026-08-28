//! Reaching the privileged helper from the unprivileged GUI.
//!
//! Three cases, in order of preference:
//!
//! 1. **Already root.** The app was started with `sudo` or as a system service. Nothing
//!    is spawned and every operation runs in-process.
//! 2. **A helper is already listening.** Connect and use it.
//! 3. **Neither.** Launch the helper through `pkexec`, which shows the desktop's own
//!    authentication dialog — the closest thing Linux has to a UAC prompt — and wait for
//!    it to come up.
//!
//! The connection is held open for the lifetime of the app. That is what ties the
//! helper's lifetime to the GUI's: the helper exits when its client disconnects, so
//! quitting the app never leaves a root process behind.

use std::net::IpAddr;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use log::{debug, error, info, warn};

use super::ipc::{self, Request, Response};
use super::privileged_ops;
use crate::error::{AppError, AppResult};
use crate::platform::ProxySockets;

/// How long to wait for the helper after asking `pkexec` to start it. Generous because
/// the user has to read and answer an authentication prompt.
const HELPER_TIMEOUT: Duration = Duration::from_secs(90);

/// How often to retry the connection while waiting.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

static CONNECTION: OnceLock<Mutex<Option<UnixStream>>> = OnceLock::new();

fn connection() -> &'static Mutex<Option<UnixStream>> {
    CONNECTION.get_or_init(|| Mutex::new(None))
}

/// True when privileged operations can be performed right now without prompting.
pub fn available() -> bool {
    ipc::is_root() || connected()
}

fn connected() -> bool {
    connection()
        .lock()
        .map(|guard| guard.is_some())
        .unwrap_or(false)
}

pub fn set_dns(if_index: u32, if_name: &str, servers: &[IpAddr]) -> AppResult<()> {
    if ipc::is_root() {
        return privileged_ops::set_dns(if_index, if_name.to_string(), servers);
    }
    call(Request::SetDns {
        if_index,
        if_name: if_name.to_string(),
        servers: servers.iter().map(|ip| ip.to_string()).collect(),
    })
    .map(|_| ())
}

pub fn revert_dns(if_index: u32, if_name: &str) -> AppResult<()> {
    if ipc::is_root() {
        return privileged_ops::revert_dns(if_index, if_name.to_string());
    }
    call(Request::RevertDns {
        if_index,
        if_name: if_name.to_string(),
    })
    .map(|_| ())
}

pub fn stale_cleanup() -> AppResult<()> {
    if ipc::is_root() {
        return privileged_ops::stale_cleanup();
    }
    // Deliberately does not start the helper. This runs at startup on every launch, and
    // provoking an authentication prompt before the user has asked for anything would be
    // hostile. If a helper is already up — which it is on the exit path — use it.
    if !connected() {
        debug!("No helper connection; skipping the privileged stale-DNS sweep");
        return Ok(());
    }
    call(Request::StaleCleanup).map(|_| ())
}

pub fn flush_cache() -> AppResult<()> {
    if ipc::is_root() {
        return privileged_ops::flush_cache();
    }
    call(Request::FlushCache).map(|_| ())
}

pub fn set_link(if_index: u32, if_name: &str, up: bool) -> AppResult<()> {
    if ipc::is_root() {
        return privileged_ops::set_link(if_index, if_name.to_string(), up);
    }
    call(Request::SetLink {
        if_index,
        if_name: if_name.to_string(),
        up,
    })
    .map(|_| ())
}

/// Obtains the proxy's `:53` sockets, either by binding them directly or by receiving
/// them from the helper over `SCM_RIGHTS`.
pub fn open_proxy_sockets() -> AppResult<ProxySockets> {
    if ipc::is_root() {
        return privileged_ops::open_proxy_sockets();
    }

    let (response, fds) = call_with_fds(Request::OpenProxySockets)?;
    let Response::ProxySockets {
        udp_v4,
        tcp_v4,
        udp_v6,
        tcp_v6,
    } = response
    else {
        return Err(AppError::Proxy(
            "The helper did not return the DNS proxy sockets.".to_string(),
        ));
    };

    // The descriptors arrive in the order the flags are declared, and only for the
    // sockets that were actually bound. A mismatch means the helper and this build
    // disagree about the protocol, which is not recoverable.
    let expected = [udp_v4, tcp_v4, udp_v6, tcp_v6]
        .iter()
        .filter(|b| **b)
        .count();
    if fds.len() != expected {
        for fd in &fds {
            unsafe { libc::close(*fd) };
        }
        return Err(AppError::Proxy(format!(
            "The helper announced {} proxy sockets but sent {}.",
            expected,
            fds.len()
        )));
    }

    let mut next = fds.into_iter();
    let mut take = |present: bool| -> Option<RawFd> { present.then(|| next.next()).flatten() };

    let udp_v4_fd = take(udp_v4).ok_or_else(|| {
        AppError::Proxy("The helper could not bind 127.0.0.2:53 for the DNS proxy.".to_string())
    })?;
    let tcp_v4_fd = take(tcp_v4);
    let udp_v6_fd = take(udp_v6);
    let tcp_v6_fd = take(tcp_v6);

    // SAFETY: each descriptor was just received over SCM_RIGHTS and is owned by this
    // process; nothing else holds a copy.
    unsafe {
        Ok(ProxySockets {
            udp_v4: std::net::UdpSocket::from_raw_fd(udp_v4_fd),
            tcp_v4: tcp_v4_fd.map(|fd| std::net::TcpListener::from_raw_fd(fd)),
            udp_v6: udp_v6_fd.map(|fd| std::net::UdpSocket::from_raw_fd(fd)),
            tcp_v6: tcp_v6_fd.map(|fd| std::net::TcpListener::from_raw_fd(fd)),
        })
    }
}

/// Asks the helper to exit, then drops the connection.
///
/// The helper would exit on its own when the socket closes; this makes shutdown
/// deterministic rather than dependent on the order the OS tears things down in.
pub fn shutdown_helper() {
    if ipc::is_root() {
        return;
    }
    let Ok(mut guard) = connection().lock() else {
        return;
    };
    if let Some(stream) = guard.as_mut() {
        let mut line = serde_json::to_vec(&Request::Shutdown).unwrap_or_default();
        line.push(b'\n');
        let _ = ipc::send_message(stream.as_raw_fd(), &line, &[]);
    }
    *guard = None;
}

fn call(request: Request) -> AppResult<Response> {
    call_with_fds(request).map(|(response, _)| response)
}

fn call_with_fds(request: Request) -> AppResult<(Response, Vec<RawFd>)> {
    let mut guard = connection()
        .lock()
        .map_err(|_| AppError::Internal("The helper connection is poisoned.".to_string()))?;

    if guard.is_none() {
        *guard = Some(establish()?);
    }

    // One retry on a broken pipe: the helper can legitimately have gone away between
    // operations (killed, or timed out), and silently reconnecting is better than making
    // the user restart the app.
    match exchange(guard.as_mut().expect("just connected"), &request) {
        Ok(result) => Ok(result),
        Err(e) => {
            warn!("Helper request failed ({}); reconnecting once", e);
            *guard = None;
            let mut stream = establish()?;
            let result = exchange(&mut stream, &request)?;
            *guard = Some(stream);
            Ok(result)
        }
    }
}

fn exchange(stream: &mut UnixStream, request: &Request) -> AppResult<(Response, Vec<RawFd>)> {
    let mut line = serde_json::to_vec(request)
        .map_err(|e| AppError::Internal(format!("Could not encode a helper request: {}", e)))?;
    line.push(b'\n');

    ipc::send_message(stream.as_raw_fd(), &line, &[])
        .map_err(|e| AppError::io("Sending a request to the helper", e))?;

    let (payload, fds) = ipc::recv_message(stream.as_raw_fd())
        .map_err(|e| AppError::io("Reading the helper's reply", e))?;
    if payload.is_empty() {
        return Err(AppError::io_like(
            "Reading the helper's reply",
            "the helper closed the connection.",
        ));
    }

    let response: Response = serde_json::from_slice(payload.trim_ascii_end())
        .map_err(|e| AppError::Internal(format!("Could not decode the helper's reply: {}", e)))?;

    match response.into_result() {
        Ok(response) => Ok((response, fds)),
        // The helper reports failures as text because the underlying errors are already
        // user-facing strings from `resolvectl`, `nmcli`, or the kernel.
        Err(message) => Err(AppError::Internal(message)),
    }
}

/// Connects to a running helper, starting one through `pkexec` if there is none.
fn establish() -> AppResult<UnixStream> {
    if let Ok(stream) = UnixStream::connect(ipc::SOCKET_PATH) {
        debug!("Connected to an existing helper");
        return Ok(stream);
    }

    let helper = helper_binary()?;
    let uid = unsafe { libc::getuid() };
    info!("Starting the privileged helper: pkexec {}", helper);

    // `pkexec` shows the desktop's authentication dialog and runs the helper as root.
    // Spawned rather than waited on: the helper is a daemon and will not exit until the
    // app does.
    let mut child = Command::new("pkexec")
        .arg(&helper)
        .arg("--uid")
        .arg(uid.to_string())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::io_like(
                    "Starting the privileged helper",
                    "pkexec is not installed. Install polkit, or start the app with sudo.",
                )
            } else {
                AppError::io("Starting the privileged helper", e)
            }
        })?;

    let deadline = Instant::now() + HELPER_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(stream) = UnixStream::connect(ipc::SOCKET_PATH) {
            info!("Privileged helper is up");
            return Ok(stream);
        }
        // pkexec exits non-zero when the user dismisses the dialog or fails to
        // authenticate. Detecting that turns a 90-second wait into an immediate,
        // accurate message.
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => {
                return Err(AppError::Internal(
                    "Administrator access was not granted, so DNS settings cannot be \
                     changed. Try again and approve the prompt, or start the app with sudo."
                        .to_string(),
                ));
            }
            Ok(Some(_)) => {
                // Exited cleanly without creating the socket — a packaging problem.
                return Err(AppError::Internal(format!(
                    "The privileged helper exited without starting. Check that {} is installed correctly.",
                    helper
                )));
            }
            _ => {}
        }
        std::thread::sleep(POLL_INTERVAL);
    }

    let _ = child.kill();
    Err(AppError::Internal(
        "Timed out waiting for the privileged helper to start.".to_string(),
    ))
}

/// Locates the helper binary.
///
/// The packaged path is checked first, because it is the one the polkit policy names:
/// finding the helper anywhere else still works, but pkexec falls back to its generic
/// prompt instead of this app's wording. The sibling lookup after it is what makes a
/// development build and an AppImage work, where there is no installed copy.
fn helper_binary() -> AppResult<String> {
    const HELPER_NAME: &str = "better-dns-jumper-helper";
    const PACKAGED: &str = "/usr/bin/better-dns-jumper-helper";

    if Path::new(PACKAGED).exists() {
        return Ok(PACKAGED.to_string());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe.parent().map(|dir| dir.join(HELPER_NAME)) {
            if sibling.exists() {
                return Ok(sibling.to_string_lossy().into_owned());
            }
        }
    }

    error!(
        "Could not find {} at {} or next to the app",
        HELPER_NAME, PACKAGED
    );
    Err(AppError::Internal(format!(
        "The privileged helper ({}) is missing. Reinstall the application, or start it \
         with sudo to run without a helper.",
        HELPER_NAME
    )))
}
