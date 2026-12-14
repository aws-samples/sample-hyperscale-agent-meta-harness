//! Issues 1295 and 1322: listeners on `127.0.0.1` at a port this process may connect to, for the servers the `ham` tests start. A copy of
//! `reachable_listener`, `reachable_socket` and `reachable_tokio_listener` of `crates/agentd/tests/common/mod.rs` (that file needs the
//! worker's test helpers, so it is copied, not included): a ham session runs its tests inside the worker's Landlock domain, which closes a
//! few TCP ports to connect, while `bind` to port 0 can still hand one of them out, and a fake on such a port is never reached. Each port is
//! asked once with a `connect` before the socket listens: a refusal by the machine (`EACCES`, `EPERM`) keeps that socket bound, so the next
//! `bind` gets another port, and any other answer (`ECONNREFUSED`, as nothing listens yet) takes it. The error numbers are rustix's, so the
//! crate needs no `libc` of its own.
#![allow(dead_code, clippy::unwrap_used)]

/// How many ports [`reachable_listener`] tries before it gives up.
pub const REACHABLE_TRIES: usize = 1024;

/// A listening socket on `127.0.0.1` at a port the kernel handed out that this process may connect to. Panics after
/// [`REACHABLE_TRIES`] refused ports.
pub fn reachable_listener() -> std::net::TcpListener {
    use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, listen, socket_with};
    let refused_by_the_machine = [
        rustix::io::Errno::ACCESS.raw_os_error(),
        rustix::io::Errno::PERM.raw_os_error(),
    ];
    let mut refused = Vec::new();
    for _ in 0..REACHABLE_TRIES {
        let fd = socket_with(
            AddressFamily::INET,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        bind(&fd, &std::net::SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let socket = std::net::TcpListener::from(fd);
        let addr = socket.local_addr().unwrap();
        match std::net::TcpStream::connect(addr) {
            Err(e)
                if e.raw_os_error()
                    .is_some_and(|n| refused_by_the_machine.contains(&n)) =>
            {
                refused.push((addr.port(), socket));
            }
            _ => {
                listen(&socket, 1024).unwrap();
                return socket;
            }
        }
    }
    let ports: Vec<u16> = refused.iter().map(|(port, _)| *port).collect();
    panic!(
        "no port of 127.0.0.1 that bind handed out may be connected to from this process: {} refused ({ports:?})",
        ports.len()
    )
}

/// [`reachable_listener`] for a server of the tokio runtime the caller runs on.
pub fn reachable_tokio_listener() -> tokio::net::TcpListener {
    let listener = reachable_listener();
    listener.set_nonblocking(true).unwrap();
    tokio::net::TcpListener::from_std(listener).unwrap()
}
