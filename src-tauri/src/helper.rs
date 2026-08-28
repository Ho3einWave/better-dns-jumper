//! The privileged helper for the Linux build.
//!
//! Runs as root — normally started by the GUI through `pkexec` — and performs the three
//! things the unprivileged GUI cannot: configure DNS, bring links up and down, and bind
//! the DNS proxy's `:53` sockets so it can pass the descriptors back.
//!
//! ## Security model
//!
//! - It accepts connections only from the uid named in `--uid`, verified with
//!   `SO_PEERCRED`, which is kernel-supplied and cannot be forged by the peer.
//! - It serves one client at a time and exits when that client disconnects, so the root
//!   process cannot outlive the app that asked for it.
//! - It performs a fixed set of operations with no free-form arguments: nothing in the
//!   protocol names a command to run or a path to write.
//!
//! The operations themselves live in `platform::linux::privileged_ops`, shared with the
//! path the GUI takes when it is already running as root.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The Better DNS Jumper helper is only used on Linux.");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::net::IpAddr;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    use better_dns_jumper_lib::platform::linux::ipc::{
        self, Request, Response, SOCKET_DIR, SOCKET_PATH,
    };
    use better_dns_jumper_lib::platform::linux::privileged_ops;

    pub fn main() {
        // Log to stderr: the helper's output is captured by whatever launched it, and it
        // must not compete with the GUI for the application log file.
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
            .format_timestamp_millis()
            .init();

        let allowed_uid = match parse_uid() {
            Some(uid) => uid,
            None => {
                eprintln!("usage: better-dns-jumper-helper --uid <uid>");
                std::process::exit(2);
            }
        };

        if unsafe { libc::geteuid() } != 0 {
            eprintln!("The helper must run as root; it is normally started through pkexec.");
            std::process::exit(3);
        }

        let listener = match listen() {
            Ok(listener) => listener,
            Err(e) => {
                log::error!("Could not listen on {}: {}", SOCKET_PATH, e);
                std::process::exit(4);
            }
        };

        log::info!(
            "Helper ready on {}, serving uid {}",
            SOCKET_PATH,
            allowed_uid
        );

        // One client at a time, and exit when it goes away. The GUI holds its connection
        // open for its whole lifetime, so this ties the two processes together.
        match listener.accept() {
            Ok((stream, _)) => match ipc::peer_uid(stream.as_raw_fd()) {
                Ok(uid) if uid == allowed_uid || uid == 0 => serve(stream),
                Ok(uid) => log::error!("Refusing a connection from uid {}", uid),
                Err(e) => log::error!("Could not read peer credentials: {}", e),
            },
            Err(e) => log::error!("accept failed: {}", e),
        }

        let _ = std::fs::remove_file(SOCKET_PATH);
        log::info!("Helper exiting");
    }

    fn parse_uid() -> Option<u32> {
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--uid" {
                return args.next()?.parse().ok();
            }
        }
        // `pkexec` exports the calling user's uid, which is a usable fallback when the
        // argument is missing.
        std::env::var("PKEXEC_UID").ok()?.parse().ok()
    }

    fn listen() -> std::io::Result<UnixListener> {
        std::fs::create_dir_all(SOCKET_DIR)?;
        std::fs::set_permissions(SOCKET_DIR, std::fs::Permissions::from_mode(0o755))?;

        // A socket left over from a helper that was killed would make `bind` fail with
        // EADDRINUSE even though nothing is listening.
        let _ = std::fs::remove_file(SOCKET_PATH);

        let listener = UnixListener::bind(SOCKET_PATH)?;
        // World-connectable, because the uid check is what actually authorizes: file
        // permissions cannot express "the user who launched me" when that user's uid is
        // only known at runtime.
        std::fs::set_permissions(SOCKET_PATH, std::fs::Permissions::from_mode(0o666))?;
        Ok(listener)
    }

    fn serve(stream: UnixStream) {
        let fd = stream.as_raw_fd();
        loop {
            let (payload, _) = match ipc::recv_message(fd) {
                Ok(message) => message,
                Err(e) => {
                    log::debug!("Connection ended: {}", e);
                    return;
                }
            };
            if payload.is_empty() {
                log::debug!("Client disconnected");
                return;
            }

            let request: Request = match serde_json::from_slice(payload.trim_ascii_end()) {
                Ok(request) => request,
                Err(e) => {
                    log::warn!("Ignoring an unreadable request: {}", e);
                    reply(
                        fd,
                        &Response::Err(format!("Unreadable request: {}", e)),
                        &[],
                    );
                    continue;
                }
            };

            if matches!(request, Request::Shutdown) {
                log::info!("Shutdown requested");
                reply(fd, &Response::Ok, &[]);
                return;
            }

            let (response, sockets) = handle(request);
            // The descriptors have to outlive `sendmsg`, so the sockets they came from
            // are kept alive until after the reply is on the wire.
            let fds: Vec<RawFd> = sockets.iter().map(|s| s.as_raw()).collect();
            reply(fd, &response, &fds);
            drop(sockets);
        }
    }

    fn reply(fd: RawFd, response: &Response, fds: &[RawFd]) {
        let mut line = match serde_json::to_vec(response) {
            Ok(line) => line,
            Err(e) => {
                log::error!("Could not encode a reply: {}", e);
                return;
            }
        };
        line.push(b'\n');
        if let Err(e) = ipc::send_message(fd, &line, fds) {
            log::error!("Could not send a reply: {}", e);
        }
    }

    /// Anything holding an open descriptor that must stay alive until the reply is sent.
    enum Held {
        Udp(std::net::UdpSocket),
        Tcp(std::net::TcpListener),
    }

    impl Held {
        fn as_raw(&self) -> RawFd {
            match self {
                Held::Udp(s) => s.as_raw_fd(),
                Held::Tcp(s) => s.as_raw_fd(),
            }
        }
    }

    fn handle(request: Request) -> (Response, Vec<Held>) {
        let result = match request {
            Request::Ping => Ok((Response::Ok, Vec::new())),

            Request::SetDns {
                if_index,
                if_name,
                servers,
            } => parse_servers(&servers)
                .and_then(|servers| privileged_ops::set_dns(if_index, if_name, &servers))
                .map(|_| (Response::Ok, Vec::new())),

            Request::RevertDns { if_index, if_name } => {
                privileged_ops::revert_dns(if_index, if_name).map(|_| (Response::Ok, Vec::new()))
            }

            Request::StaleCleanup => {
                privileged_ops::stale_cleanup().map(|_| (Response::Ok, Vec::new()))
            }

            Request::FlushCache => {
                privileged_ops::flush_cache().map(|_| (Response::Ok, Vec::new()))
            }

            Request::SetLink {
                if_index,
                if_name,
                up,
            } => {
                privileged_ops::set_link(if_index, if_name, up).map(|_| (Response::Ok, Vec::new()))
            }

            Request::OpenProxySockets => privileged_ops::open_proxy_sockets().map(|sockets| {
                let response = Response::ProxySockets {
                    udp_v4: true,
                    tcp_v4: sockets.tcp_v4.is_some(),
                    udp_v6: sockets.udp_v6.is_some(),
                    tcp_v6: sockets.tcp_v6.is_some(),
                };
                // Order must match the field order the response declares.
                let mut held = vec![Held::Udp(sockets.udp_v4)];
                held.extend(sockets.tcp_v4.map(Held::Tcp));
                held.extend(sockets.udp_v6.map(Held::Udp));
                held.extend(sockets.tcp_v6.map(Held::Tcp));
                (response, held)
            }),

            // Handled by the caller so the loop can return instead of replying twice.
            Request::Shutdown => Ok((Response::Ok, Vec::new())),
        };

        match result {
            Ok(pair) => pair,
            Err(e) => {
                log::warn!("Request failed: {}", e);
                (Response::Err(e.to_string()), Vec::new())
            }
        }
    }

    fn parse_servers(servers: &[String]) -> better_dns_jumper_lib::error::AppResult<Vec<IpAddr>> {
        servers
            .iter()
            .map(|s| {
                s.parse::<IpAddr>().map_err(|_| {
                    better_dns_jumper_lib::error::AppError::invalid(format!(
                        "\"{}\" is not a valid IP address.",
                        s
                    ))
                })
            })
            .collect()
    }
}
