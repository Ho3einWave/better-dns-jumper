//! The wire protocol between the unprivileged GUI and the privileged helper.
//!
//! Linux has no equivalent of Windows' `requireAdministrator` manifest, and running a
//! WebKit GUI as root is not an acceptable substitute — it breaks the session bus, the
//! user's theme and portal access, and hands every web page in the app a root-owned
//! process. So the GUI stays unprivileged and asks a small helper to do the three things
//! that genuinely need privilege:
//!
//! 1. configure DNS (systemd-resolved, NetworkManager, resolvconf, or `/etc/resolv.conf`)
//! 2. bring a link up or down
//! 3. bind the DNS proxy's `:53` sockets, which are below the privileged-port cutoff
//!
//! ## Why the sockets are passed rather than the proxy moved
//!
//! Point 3 is the awkward one. The alternatives were to put `CAP_NET_BIND_SERVICE` on
//! the GUI binary — which sets `AT_SECURE` and breaks library loading for AppImage and
//! GTK modules — or to move the whole DNS proxy into the helper, which would drag the
//! rules engine, the query log, and their IPC along with it.
//!
//! Instead the helper binds the listening sockets and passes the file descriptors back
//! over the control channel with `SCM_RIGHTS`. The proxy keeps running unprivileged in
//! the GUI, on sockets it could not have opened itself. This is the same technique
//! systemd uses for socket activation.
//!
//! ## Message framing
//!
//! One JSON object per `sendmsg`, newline-terminated, read with a single `recvmsg` into
//! a buffer large enough for any message this protocol defines. File descriptors ride
//! along as ancillary data on the response they belong to.

use std::io;
use std::mem;
use std::os::fd::RawFd;

use serde::{Deserialize, Serialize};

/// Where the helper listens. Under `/run` so it is cleared on reboot and never leaves a
/// stale socket behind on disk.
pub const SOCKET_DIR: &str = "/run/better-dns-jumper";
pub const SOCKET_PATH: &str = "/run/better-dns-jumper/helper.sock";

/// Large enough for any message this protocol defines, with room to spare. Messages are
/// a handful of addresses at most.
pub const MAX_MESSAGE: usize = 64 * 1024;

/// The most descriptors a single response can carry: UDP and TCP, for IPv4 and IPv6.
pub const MAX_FDS: usize = 4;

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    /// Liveness check, used to decide whether an existing socket has a helper behind it.
    Ping,
    /// Point an interface at `servers`. The list is the complete desired set.
    SetDns {
        if_index: u32,
        if_name: String,
        servers: Vec<String>,
    },
    /// Return an interface to its normal, network-supplied DNS.
    RevertDns {
        if_index: u32,
        if_name: String,
    },
    /// Undo anything a previous run left behind that is not attached to an interface.
    StaleCleanup,
    FlushCache,
    SetLink {
        if_index: u32,
        if_name: String,
        up: bool,
    },
    /// Bind the proxy's listening sockets and pass them back.
    OpenProxySockets,
    /// Ask the helper to exit. Sent on a clean shutdown so no root process outlives the app.
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Err(String),
    /// Accompanied by the descriptors themselves as ancillary data, in the order named
    /// here. A slot is `false` when that socket could not be bound — IPv6 is optional,
    /// and TCP is best-effort.
    ProxySockets {
        udp_v4: bool,
        tcp_v4: bool,
        udp_v6: bool,
        tcp_v6: bool,
    },
}

impl Response {
    /// Turns a helper reply into a `Result`, so callers can use `?`.
    pub fn into_result(self) -> Result<Self, String> {
        match self {
            Response::Err(message) => Err(message),
            other => Ok(other),
        }
    }
}

/// Sends one message, optionally carrying open file descriptors.
///
/// The descriptors are duplicated into the receiving process by the kernel; the sender
/// still owns its own copies and must close them.
pub fn send_message(sock: RawFd, data: &[u8], fds: &[RawFd]) -> io::Result<()> {
    unsafe {
        let mut iov = libc::iovec {
            iov_base: data.as_ptr() as *mut libc::c_void,
            iov_len: data.len(),
        };
        let mut control =
            vec![0u8; libc::CMSG_SPACE((MAX_FDS * mem::size_of::<RawFd>()) as u32) as usize];

        let mut msg: libc::msghdr = mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;

        if !fds.is_empty() {
            let payload = mem::size_of_val(fds);
            msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
            msg.msg_controllen = libc::CMSG_SPACE(payload as u32) as _;

            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(payload as u32) as _;
            std::ptr::copy_nonoverlapping(
                fds.as_ptr() as *const u8,
                libc::CMSG_DATA(cmsg),
                payload,
            );
        }

        // A short write cannot be retried meaningfully once ancillary data is attached,
        // so anything other than "all of it" is an error.
        let sent = libc::sendmsg(sock, &msg, libc::MSG_NOSIGNAL);
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        if (sent as usize) != data.len() {
            return Err(io::Error::other(format!(
                "sent {} of {} bytes",
                sent,
                data.len()
            )));
        }
        Ok(())
    }
}

/// Receives one message and any descriptors attached to it.
///
/// Returns an empty payload when the peer has closed the connection.
pub fn recv_message(sock: RawFd) -> io::Result<(Vec<u8>, Vec<RawFd>)> {
    unsafe {
        let mut buf = vec![0u8; MAX_MESSAGE];
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr() as *mut libc::c_void,
            iov_len: buf.len(),
        };
        let mut control =
            vec![0u8; libc::CMSG_SPACE((MAX_FDS * mem::size_of::<RawFd>()) as u32) as usize];

        let mut msg: libc::msghdr = mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = control.len() as _;

        let received = libc::recvmsg(sock, &mut msg, libc::MSG_CMSG_CLOEXEC);
        if received < 0 {
            return Err(io::Error::last_os_error());
        }

        let mut fds = Vec::new();
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let payload = (*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let count = payload / mem::size_of::<RawFd>();
                let data = libc::CMSG_DATA(cmsg) as *const RawFd;
                for i in 0..count {
                    fds.push(std::ptr::read_unaligned(data.add(i)));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }

        buf.truncate(received as usize);
        Ok((buf, fds))
    }
}

/// The uid on the other end of a connected unix socket, from `SO_PEERCRED`.
///
/// This is the helper's authorization check. It is kernel-supplied and cannot be forged
/// by the peer, unlike anything the peer might send in a message.
pub fn peer_uid(sock: RawFd) -> io::Result<u32> {
    unsafe {
        let mut creds: libc::ucred = mem::zeroed();
        let mut len = mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = libc::getsockopt(
            sock,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut creds as *mut _ as *mut libc::c_void,
            &mut len,
        );
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(creds.uid)
    }
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, FromRawFd};

    /// Creates a connected pair of unix sockets, standing in for the helper connection.
    fn socket_pair() -> (RawFd, RawFd) {
        let mut fds = [0 as RawFd; 2];
        let rc = unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                0,
                fds.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0, "socketpair failed: {}", io::Error::last_os_error());
        (fds[0], fds[1])
    }

    #[test]
    fn carries_a_message_with_no_descriptors() {
        let (a, b) = socket_pair();

        send_message(a, b"{\"Ping\":null}\n", &[]).expect("send");
        let (payload, fds) = recv_message(b).expect("recv");

        assert_eq!(payload, b"{\"Ping\":null}\n");
        assert!(fds.is_empty());

        unsafe {
            libc::close(a);
            libc::close(b);
        }
    }

    /// The load-bearing test for the whole Linux privilege design: a socket opened in one
    /// process has to arrive in another as a usable socket, not just a number.
    #[test]
    fn passes_a_working_socket_across_the_connection() {
        let (a, b) = socket_pair();

        // Bound to port 0 so the test needs no privileges — the mechanism is identical
        // for the port 53 sockets the helper actually passes.
        let original = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
        let expected = original.local_addr().expect("local_addr");

        send_message(a, b"ok\n", &[original.as_raw_fd()]).expect("send");
        let (payload, fds) = recv_message(b).expect("recv");

        assert_eq!(payload, b"ok\n");
        assert_eq!(fds.len(), 1, "exactly one descriptor should arrive");

        // The received descriptor is a distinct number in this process but refers to the
        // same open socket, which is what makes it usable.
        assert_ne!(fds[0], original.as_raw_fd());
        let received = unsafe { std::net::UdpSocket::from_raw_fd(fds[0]) };
        assert_eq!(received.local_addr().expect("local_addr"), expected);

        unsafe {
            libc::close(a);
            libc::close(b);
        }
    }

    #[test]
    fn passes_several_descriptors_in_order() {
        let (a, b) = socket_pair();

        let first = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
        let second = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
        let addresses = [
            first.local_addr().expect("local_addr"),
            second.local_addr().expect("local_addr"),
        ];

        send_message(a, b"two\n", &[first.as_raw_fd(), second.as_raw_fd()]).expect("send");
        let (_, fds) = recv_message(b).expect("recv");

        assert_eq!(fds.len(), 2);
        for (fd, expected) in fds.iter().zip(addresses) {
            let socket = unsafe { std::net::UdpSocket::from_raw_fd(*fd) };
            assert_eq!(socket.local_addr().expect("local_addr"), expected);
        }

        unsafe {
            libc::close(a);
            libc::close(b);
        }
    }

    #[test]
    fn reports_the_peer_uid() {
        let (a, b) = socket_pair();

        // Both ends belong to this process, so the credentials the kernel reports are
        // this process's own — which is exactly the check the helper performs.
        assert_eq!(peer_uid(a).expect("peer_uid"), unsafe { libc::getuid() });

        unsafe {
            libc::close(a);
            libc::close(b);
        }
    }
}
