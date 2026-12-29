//! Whether the client's own end of a connection is still open.

use std::mem::ManuallyDrop;
use std::net::{SocketAddr, TcpStream};

/// The client's end of a connection. Its own address is not enough to tell it
/// by: connections to different servers may use the same local port, and the
/// tests of a file run at the same time.
#[derive(Debug, Clone, Copy)]
pub struct ClientSocket {
    client: SocketAddr,
    server: SocketAddr,
}

impl ClientSocket {
    /// The other end of `accepted`, the server's end.
    pub fn of(accepted: &TcpStream) -> Self {
        Self {
            client: accepted.peer_addr().expect("peer"),
            server: accepted.local_addr().expect("addr"),
        }
    }

    fn is(self, socket: &TcpStream) -> bool {
        let on_its_port = || socket.local_addr().is_ok_and(|a| a == self.client);
        on_its_port()
            && match socket.peer_addr() {
                Ok(peer) => peer == self.server,
                // An open socket may have no peer once the server has reset
                // the connection. It still counts, unless it was closed just
                // now; so would another one on this port in that state.
                Err(_) => on_its_port(),
            }
    }
}

/// Whether this process holds `wanted`.
#[cfg(unix)]
pub fn socket_open(wanted: ClientSocket) -> bool {
    use std::os::fd::FromRawFd;
    let fds: Vec<i32> = std::fs::read_dir("/dev/fd")
        .expect("/dev/fd")
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    fds.into_iter().any(|fd| {
        // Looked at in place: a duplicate would keep the socket open.
        // SAFETY: never dropped, so not closed here; only asked its addresses,
        // which fails if it was closed meanwhile or is no socket.
        wanted.is(&ManuallyDrop::new(unsafe { TcpStream::from_raw_fd(fd) }))
    })
}

/// Windows has no simple way to list a process's handles, but their values are
/// small multiples of four: every one below a limit no test comes near is
/// tried.
#[cfg(windows)]
pub fn socket_open(wanted: ClientSocket) -> bool {
    use std::os::windows::io::FromRawSocket;
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    (4..0x1_0000usize).step_by(4).any(|handle| {
        // Asking a pipe for its address waits for a read of it to end, and the
        // process that started this one may be reading its end of stdin. What
        // it passed on is inheritable; a socket of the standard library or of
        // tokio is not.
        let mut flags = 0;
        // SAFETY: only reads the flags, and fails if there is no such handle.
        let exists = unsafe { GetHandleInformation(handle as HANDLE, &mut flags) } != 0;
        exists
            && flags & HANDLE_FLAG_INHERIT == 0
            // SAFETY: as on Unix.
            && wanted.is(&ManuallyDrop::new(unsafe { TcpStream::from_raw_socket(handle as _) }))
    })
}
