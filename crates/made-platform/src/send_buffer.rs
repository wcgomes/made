//! Bounds what the system keeps of a connection until the other side reads.

/// Let at most about `bytes` written to `stream` wait in the system.
///
/// Linux lets the buffer of a TCP connection grow to several megabytes, also
/// between two processes of one computer. Whatever is written later waits
/// behind it. Elsewhere it stays small, and nothing here does anything.
pub fn limit_send_buffer(stream: &std::net::TcpStream, bytes: usize) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        // The system doubles the value, for its own bookkeeping.
        let size = libc::c_int::try_from(bytes / 2).unwrap_or(libc::c_int::MAX);
        // SAFETY: the descriptor is open while `stream` lives, and the value
        // and its length describe `size`, which outlives the call.
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                std::ptr::from_ref(&size).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (stream, bytes);
}
