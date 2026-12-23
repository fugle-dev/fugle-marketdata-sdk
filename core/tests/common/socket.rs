//! Whether the client's own end of a connection is still open.

use std::net::SocketAddr;
#[cfg(not(unix))]
use std::net::TcpListener;

/// Whether this process holds a socket bound to `addr`: the client's end of
/// a connection, as the server's end is bound to the server's port.
#[cfg(unix)]
pub fn socket_open(addr: SocketAddr) -> bool {
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;
    let fds: Vec<i32> = std::fs::read_dir("/dev/fd")
        .expect("/dev/fd")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    fds.into_iter().any(|fd| {
        // Looked at in place: a duplicate would keep the socket open.
        // SAFETY: never dropped, so not closed here; only asked its address,
        // which fails if it was closed meanwhile or is no socket.
        let socket = ManuallyDrop::new(unsafe { std::net::TcpStream::from_raw_fd(fd) });
        socket.local_addr().is_ok_and(|a| a == addr)
    })
}

/// Windows cannot list a process's sockets this way; the address can be
/// bound again only once the socket is gone.
#[cfg(not(unix))]
pub fn socket_open(addr: SocketAddr) -> bool {
    TcpListener::bind(addr).is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse)
}
