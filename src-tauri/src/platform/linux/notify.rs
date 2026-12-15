//! Push notification of network changes, via a netlink route socket.
//!
//! The Linux counterpart to `NotifyIpInterfaceChange`. Subscribing to the kernel's
//! multicast route groups means plugging in a cable or switching Wi-Fi shows up
//! immediately instead of on the next poll tick, and the app stops doing syscalls
//! forever while sitting idle.
//!
//! Failure is not fatal: the frontend keeps a slow poll as a safety net, so the app
//! degrades to its previous behaviour rather than going blind to network changes.

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use tauri::{AppHandle, Emitter};

/// Event name the frontend listens on. Any change to the interface table — link up or
/// down, address change, adapter added or removed — produces one.
pub const NETWORK_CHANGED_EVENT: &str = "network-changed";

// Multicast group bitmask from <linux/rtnetlink.h>. These are the `RTMGRP_*` values, not
// the `RTNLGRP_*` ordinals — `bind()` takes the mask.
const RTMGRP_LINK: u32 = 0x1;
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
const RTMGRP_IPV4_ROUTE: u32 = 0x40;
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
const RTMGRP_IPV6_ROUTE: u32 = 0x400;

/// Netlink is chatty: bringing one interface up produces a burst of link, address, and
/// route messages. Coalescing them keeps the frontend from refetching five times for
/// what the user experiences as a single event.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// The live subscription. The watch thread owns the socket and closes it on the way
/// out, so all that is tracked here is the flag that tells it to stop.
struct Subscription {
    running: Arc<AtomicBool>,
}

static SUBSCRIPTION: Mutex<Option<Subscription>> = Mutex::new(None);

/// Subscribes to interface-change notifications. Idempotent.
pub fn register(app: AppHandle) {
    let Ok(mut guard) = SUBSCRIPTION.lock() else {
        warn!("Network notification state is poisoned; not registering");
        return;
    };
    if guard.is_some() {
        return;
    }

    let fd = match open_socket() {
        Ok(fd) => fd,
        Err(e) => {
            warn!(
                "Could not subscribe to netlink interface changes ({}); the UI will \
                 fall back to polling",
                e
            );
            return;
        }
    };

    let running = Arc::new(AtomicBool::new(true));
    *guard = Some(Subscription {
        running: running.clone(),
    });

    // A plain OS thread rather than a tokio task: this blocks in `recv` with a timeout,
    // which would occupy a runtime worker for the life of the process.
    std::thread::Builder::new()
        .name("netlink-watch".to_string())
        .spawn(move || watch(fd, running, app))
        .map(|_| info!("Subscribed to netlink interface change notifications"))
        .unwrap_or_else(|e| warn!("Could not start the netlink watch thread: {}", e));
}

/// Cancels the subscription. Called before shutdown so the thread is not left reading
/// from a socket in a process that is tearing down.
pub fn unregister() {
    let Ok(mut guard) = SUBSCRIPTION.lock() else {
        return;
    };
    if let Some(subscription) = guard.take() {
        // The thread notices on its next timeout and closes the socket itself, so this
        // does not close the descriptor out from under a blocked `recv`.
        subscription.running.store(false, Ordering::Relaxed);
        debug!("Unsubscribed from netlink interface change notifications");
    }
}

fn open_socket() -> std::io::Result<RawFd> {
    unsafe {
        let fd = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        );
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }

        // A read timeout is what makes the thread cancellable: without it `recv` blocks
        // forever on a quiet network and the thread could never notice `unregister`.
        // Short enough that the debounce below dominates the observed latency, long
        // enough that an idle machine is not woken up constantly.
        let timeout = libc::timeval {
            tv_sec: 0,
            tv_usec: 500_000,
        };
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &timeout as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );

        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = RTMGRP_LINK
            | RTMGRP_IPV4_IFADDR
            | RTMGRP_IPV4_ROUTE
            | RTMGRP_IPV6_IFADDR
            | RTMGRP_IPV6_ROUTE;

        if libc::bind(
            fd,
            &addr as *const _ as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        ) < 0
        {
            let error = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(error);
        }

        Ok(fd)
    }
}

fn watch(fd: RawFd, running: Arc<AtomicBool>, app: AppHandle) {
    let mut buf = [0u8; 8192];
    // Set once a message has arrived and cleared once the resulting event is emitted.
    let mut pending: Option<Instant> = None;

    while running.load(Ordering::Relaxed) {
        let received =
            unsafe { libc::recv(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };

        if received > 0 {
            pending.get_or_insert_with(Instant::now);
        } else if received < 0 {
            let error = std::io::Error::last_os_error();
            match error.kind() {
                // The read timeout firing is the normal quiet case, and the only reason
                // the loop gets a chance to check `running`.
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {}
                std::io::ErrorKind::Interrupted => continue,
                _ => {
                    warn!("Netlink watch stopping: {}", error);
                    break;
                }
            }
        }

        // Emit once the burst has settled, so one physical event produces one refresh.
        if pending.is_some_and(|first| first.elapsed() >= DEBOUNCE) {
            pending = None;
            debug!("Network interface change detected");
            if let Err(e) = app.emit(NETWORK_CHANGED_EVENT, ()) {
                warn!("Could not emit {}: {}", NETWORK_CHANGED_EVENT, e);
            }
        }
    }

    unsafe { libc::close(fd) };
    debug!("Netlink watch thread stopped");
}
