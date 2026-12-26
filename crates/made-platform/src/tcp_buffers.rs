//! Bounds what the system keeps of a connection until the other side reads.

/// Let at most about `bytes` wait in the system on each side of `stream`.
///
/// The system lets the buffers of a TCP connection grow to several megabytes,
/// also between two processes of one computer. Whatever is written later waits
/// behind it. No server runs on Windows, and nothing here does anything there.
pub fn limit_tcp_buffers(stream: &std::net::TcpStream, bytes: usize) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        // Linux doubles the value, for its own bookkeeping.
        let size = libc::c_int::try_from(bytes / 2).unwrap_or(libc::c_int::MAX);
        for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
            // SAFETY: the descriptor is open while `stream` lives, and the
            // value and its length describe `size`, which outlives the call.
            unsafe {
                libc::setsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    std::ptr::from_ref(&size).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (stream, bytes);
}
