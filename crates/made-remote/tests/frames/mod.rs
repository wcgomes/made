//! Reads the supervisor's frames from a connection whose reads have a time
//! limit.
use made_remote::protocol::WireEnvelope;
use std::{
    io::{self, ErrorKind, Read},
    time::{Duration, Instant},
};

/// Like the program's own reader, for a stream with a read timeout: the
/// timeout ends the wait for a frame, never a frame that has begun. Its bytes
/// would be lost, and everything after them unreadable.
pub fn read_envelope(stream: &mut impl Read) -> io::Result<WireEnvelope> {
    made_remote::supervisor::read_envelope(&mut Begun {
        stream,
        limit: None,
    })
}

struct Begun<'a, R> {
    stream: &'a mut R,
    /// Set with the first bytes of the frame.
    limit: Option<Instant>,
}

impl<R: Read> Read for Begun<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.stream.read(buffer) {
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                        && self.limit.is_some_and(|limit| Instant::now() < limit) => {}
                Ok(read) => {
                    self.limit
                        .get_or_insert_with(|| Instant::now() + Duration::from_secs(30));
                    return Ok(read);
                }
                error => return error,
            }
        }
    }
}
